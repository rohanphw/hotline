//! Type-in "Reply" on message banners.
//!
//! GPUI posts banners with plain buttons only, so message banners that may be
//! answered are posted here instead, with one fixed category holding a
//! `UNTextInputNotificationAction` that requires the Mac to be unlocked.
//! Everything else (calls, links, redacted or read-only banners) still goes
//! through GPUI.
//!
//! Responses: GPUI's notification-center delegate stays installed behind a
//! small proxy. The proxy keeps only responses to Hotline's text action and
//! forwards every other response (banner clicks, GPUI buttons) and the
//! foreground presentation question to GPUI's delegate unchanged.
//!
//! A typed reply goes to the account, chat, topic and message the banner
//! named, and only if that still holds when it arrives: same signed-in user,
//! unlocked, banners not redacted, the chat writable and the message still in
//! that chat and topic. Anything refused or failed is reported with a banner
//! that never repeats the typed text. Nothing is logged about contents.

use std::{
    collections::VecDeque,
    fmt,
    sync::{Arc, Mutex},
};

use futures::StreamExt as _;
use gpui::{App, Context};
use serde_json::{Value, json};

use super::{Hotline, account_notifications, app_lock, convo::logic::BottomBar, topics::logic::int};
use crate::store::ChatKind;

/// The one category Hotline registers. Bounded: it never varies per banner.
pub const CATEGORY: &str = "app.hotline.quick-reply";
/// The text action inside it.
pub const ACTION: &str = "app.hotline.quick-reply.send";
const MESSAGE_KEY: &str = "hotline.message";
const USER_KEY: &str = "hotline.user";
/// Sends whose outcome is still awaited, across all accounts.
const PENDING_MAX: usize = 64;

/// A reply typed into a banner.
#[derive(Clone, PartialEq, Eq)]
pub struct Reply {
    /// The banner's tag, which is also its notification identifier.
    pub tag: String,
    pub account: u32,
    pub chat_id: i64,
    pub topic: i32,
    pub message_id: i64,
    /// The signed-in user when the banner was posted.
    pub user: i64,
    pub text: String,
}

// Never print what was typed.
impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reply")
            .field("tag", &self.tag)
            .field("message_id", &self.message_id)
            .field("text", &format_args!("<{} chars>", self.text.chars().count()))
            .finish()
    }
}

/// A banner posted by this module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Banner {
    pub tag: String,
    pub title: String,
    pub body: String,
    /// The bannered message and signed-in user, for a banner offering Reply.
    pub reply: Option<(i64, i64)>,
}

#[derive(Debug, PartialEq, Eq)]
enum Decoded {
    /// Not Hotline's text action: GPUI handles it.
    NotOurs,
    /// Sent with nothing typed: nothing to do.
    Empty,
    /// Hotline's action on a banner whose target cannot be read.
    Unreadable(String),
    Reply(Reply),
}

/// What a notification response carries, as plain strings.
fn decode(tag: &str, action: &str, message: Option<&str>, user: Option<&str>, text: Option<&str>) -> Decoded {
    if action != ACTION {
        return Decoded::NotOurs;
    }
    let text = text.unwrap_or_default().trim();
    if text.is_empty() {
        return Decoded::Empty;
    }
    let target = account_notifications::split_tag(tag).zip(account_notifications::message_destination(tag));
    let message_id = message.and_then(|id| id.parse::<i64>().ok()).filter(|id| *id > 0);
    let user = user.and_then(|id| id.parse::<i64>().ok()).filter(|id| *id != 0);
    match (target, message_id, user) {
        (Some(((account, _), (chat_id, topic))), Some(message_id), Some(user)) if !tag.contains('#') => {
            Decoded::Reply(Reply { tag: tag.into(), account, chat_id, topic, message_id, user, text: text.into() })
        }
        _ => Decoded::Unreadable(tag.into()),
    }
}

/// Reported instead of sending. Names the chat only when banners may.
pub(super) fn failure_banner(tag: &str, title: Option<&str>) -> Banner {
    Banner {
        tag: tag.into(),
        title: title.filter(|title| !title.is_empty()).unwrap_or("Hotline").into(),
        body: "Your reply wasn't sent. Click to open the chat.".into(),
        reply: None,
    }
}

/// A failure banner may name the chat only while this account shows banner
/// contents and the window's session is not locked. The session lock belongs
/// to the account on screen, so a background account's own state is not enough.
/// It must also still be the session that took the reply: after a sign-out
/// or a replaced client the same chat id may name someone else's chat.
fn may_name_chat(hidden: bool, shell_locked: bool, same_session: bool) -> bool {
    !hidden && !shell_locked && same_session
}

/// Still the account slot, client and signed-in user that took the reply.
fn same_session(same_account: bool, same_client: bool, me: i64, user: i64) -> bool {
    same_account && same_client && me != 0 && me == user
}

/// Reports a reply nothing could take, e.g. for an account that has closed.
pub fn refuse(reply: &Reply) {
    native::post(failure_banner(&reply.tag, None));
}

/// Whether a message banner may offer Reply.
fn offered(redact: bool, locked: bool, writable: bool, me: i64, message_id: i64) -> bool {
    !redact && !locked && writable && me != 0 && message_id > 0
}

/// The state a reply is checked against, when it arrives and again just before it is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Gate {
    locked: bool,
    redacted: bool,
    same_account: bool,
    same_user: bool,
    writable: bool,
}

impl Gate {
    fn allows(self) -> bool {
        !self.locked && !self.redacted && self.same_account && self.same_user && self.writable
    }
}

/// Whether `getMessage` found the bannered message where the banner said.
/// Exactly the bannered message, in exactly the banner's place. Banners map a
/// forum's topicless messages to General, so a forum message never matches
/// topic 0, and a topic only matches its own forum topic.
fn belongs(message: &Value, chat_id: i64, message_id: i64, topic: i32) -> bool {
    if message_id <= 0 || int(&message["chat_id"]) != chat_id || int(&message["id"]) != message_id {
        return false;
    }
    let place = &message["topic_id"];
    let forum = place["@type"] == "messageTopicForum";
    if topic == 0 {
        !forum
    } else {
        forum && int(&place["forum_topic_id"]) == topic as i64
    }
}

/// The last word before a delayed send: everything checked on arrival still
/// holds, on the same client, in a chat that still has topics if the reply
/// is for one, and the lookup found the bannered message in place.
fn may_send(gate: Gate, same_client: bool, topic: i32, forum: bool, found: bool) -> bool {
    gate.allows() && same_client && (topic == 0 || forum) && found
}

/// Plain text, answering the message in groups, inside the banner's topic.
/// The chat's draft is left alone.
fn send_request(chat_id: i64, topic: i32, message_id: i64, private: bool, text: &str) -> Value {
    let mut request = json!({
        "@type": "sendMessage", "chat_id": chat_id,
        "input_message_content": {
            "@type": "inputMessageText",
            "text": {"@type": "formattedText", "text": text.trim(), "entities": []},
            "clear_draft": false,
        },
    });
    if !private {
        request["reply_to"] = json!({"@type": "inputMessageReplyToMessage", "message_id": message_id});
    }
    if topic != 0 {
        request["topic_id"] = json!({"@type": "messageTopicForum", "forum_topic_id": topic});
    }
    request
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pending {
    account: u32,
    /// The signed-in user the reply was sent as.
    user: i64,
    chat_id: i64,
    message_id: i64,
    tag: String,
}

/// Replies awaiting their outcome, and failures seen before the reply's own
/// send answer was handled: the update and the answer reach the UI thread
/// by different paths, so either may come first.
#[derive(Default)]
struct Ledger {
    pending: VecDeque<Pending>,
    failed: VecDeque<(u32, i64, i64)>,
}

static LEDGER: Mutex<Ledger> = Mutex::new(Ledger { pending: VecDeque::new(), failed: VecDeque::new() });

fn ledger() -> std::sync::MutexGuard<'static, Ledger> {
    LEDGER.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn push_bounded<T>(queue: &mut VecDeque<T>, item: T) {
    if queue.len() >= PENDING_MAX {
        queue.pop_front();
    }
    queue.push_back(item);
}

/// Wait for this reply's outcome. Returns it straight back if its failure was already seen.
fn track(entry: Pending) -> Option<Pending> {
    let mut ledger = ledger();
    let key = (entry.account, entry.chat_id, entry.message_id);
    if let Some(ix) = ledger.failed.iter().position(|seen| *seen == key) {
        ledger.failed.remove(ix);
        return Some(entry);
    }
    push_bounded(&mut ledger.pending, entry);
    None
}

/// A send finished. The reply it belongs to, if any; an unclaimed failure is kept for `track`.
fn settle(account: u32, chat_id: i64, message_id: i64, failed: bool) -> Option<Pending> {
    let mut ledger = ledger();
    match ledger.pending.iter().position(|p| p.account == account && p.chat_id == chat_id && p.message_id == message_id) {
        Some(ix) => ledger.pending.remove(ix),
        None => {
            if failed {
                push_bounded(&mut ledger.failed, (account, chat_id, message_id));
            }
            None
        }
    }
}

/// What the answer to `sendMessage` says about the reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Pending(i64),
    Failed,
    Done,
}

fn answer(message: &Value) -> Answer {
    match message["sending_state"]["@type"].as_str() {
        Some("messageSendingStatePending") if int(&message["id"]) != 0 => Answer::Pending(int(&message["id"])),
        Some("messageSendingStateFailed") => Answer::Failed,
        _ if int(&message["id"]) > 0 => Answer::Done,
        _ => Answer::Failed,
    }
}

/// GPUI received a response to Hotline's text action, which only happens if
/// it arrived before the proxy was installed: the text is unreadable there.
pub fn missed(tag: &str, action_id: Option<&str>) -> bool {
    if action_id != Some(ACTION) {
        return false;
    }
    native::post(failure_banner(tag, None));
    true
}

/// Start taking replies. Call right after GPUI's notification response
/// callback is registered, so GPUI's delegate exists to sit behind the proxy.
/// Does nothing outside an app bundle or if called twice.
pub fn install(cx: &mut App, mut on_reply: impl FnMut(Reply, &mut App) + 'static) {
    let Some(mut replies) = native::install() else { return };
    cx.spawn(async move |cx| {
        while let Some(reply) = replies.next().await {
            cx.update(|cx| on_reply(reply, cx));
        }
    })
    .detach();
}

impl Hotline {
    fn quick_reply_hidden(&self) -> bool {
        self.app_lock.locked || self.app_lock.enabled || app_lock::notifications_redacted()
    }

    fn quick_reply_writable(&self, chat_id: i64) -> bool {
        self.store.chats.get(&chat_id).is_some_and(|chat| self.bottom_bar(chat) == BottomBar::Composer)
    }

    /// Posts a message banner with a type-in Reply. False when the banner
    /// must go through GPUI instead: redacted, locked, read-only, or quick
    /// reply unavailable.
    pub(super) fn quick_reply_banner(
        &self,
        chat_id: i64,
        topic: i32,
        message_id: i64,
        redact: bool,
        title: &str,
        body: &str,
    ) -> bool {
        let redact = redact || self.quick_reply_hidden();
        if !native::available()
            || !offered(redact, self.app_lock.locked, self.quick_reply_writable(chat_id), self.store.me, message_id)
        {
            return false;
        }
        native::post(Banner {
            tag: account_notifications::message_tag(self.account_id, chat_id, topic),
            title: title.into(),
            body: body.into(),
            reply: Some((message_id, self.store.me)),
        })
    }

    /// `shell_locked` is the window's lock as the shell saw it. The shared
    /// policy is read here too, so a check made after an await still sees the
    /// account on screen locking while this one sat in the background.
    fn quick_reply_gate(&self, reply: &Reply, shell_locked: bool) -> Gate {
        Gate {
            locked: shell_locked || self.app_lock.locked || app_lock::session_locked(),
            redacted: self.app_lock.enabled || app_lock::notifications_redacted(),
            same_account: reply.account == self.account_id,
            same_user: self.store.me != 0 && reply.user == self.store.me,
            writable: self.quick_reply_writable(reply.chat_id),
        }
    }

    /// Reports a reply that wasn't sent. `same_client` is whether the TDLib
    /// client that took the reply is still this account's; the lock and
    /// redaction are read now, however late the failure is.
    fn quick_reply_failed(&self, tag: &str, chat_id: i64, account: u32, user: i64, same_client: bool, shell_locked: bool) {
        let session = same_session(account == self.account_id, same_client, self.store.me, user);
        let shell_locked = shell_locked || app_lock::session_locked();
        let title = if may_name_chat(self.quick_reply_hidden(), shell_locked, session) {
            self.store.chats.get(&chat_id).map(|chat| chat.title.to_string())
        } else {
            None
        };
        native::post(failure_banner(tag, title.as_deref()));
    }

    /// A reply typed into one of this account's banners. Never raises the
    /// window, switches accounts or touches the composer.
    pub(super) fn quick_reply(&mut self, reply: Reply, shell_locked: bool, cx: &mut Context<Self>) {
        if !self.quick_reply_gate(&reply, shell_locked).allows() {
            self.quick_reply_failed(&reply.tag, reply.chat_id, reply.account, reply.user, true, shell_locked);
            return;
        }
        let td = self.store.td.clone();
        let lookup = td.request(json!({"@type": "getMessage", "chat_id": reply.chat_id, "message_id": reply.message_id}));
        cx.spawn(async move |this, cx| {
            let found = lookup.await.ok();
            let sent = this.update(cx, |this, _| {
                // Re-evaluated now, after however long the lookup took: App
                // Lock (this account's and the window's) and redaction,
                // account and user, and whether this account may still write
                // there (membership, role, permissions).
                let gate = this.quick_reply_gate(&reply, false);
                let found = found
                    .as_ref()
                    .is_some_and(|message| belongs(message, reply.chat_id, reply.message_id, reply.topic));
                let same_client = Arc::ptr_eq(&td, &this.store.td);
                if !may_send(gate, same_client, reply.topic, this.is_forum(reply.chat_id), found) {
                    this.quick_reply_failed(&reply.tag, reply.chat_id, reply.account, reply.user, same_client, false);
                    return None;
                }
                let private = this
                    .store
                    .chats
                    .get(&reply.chat_id)
                    .is_some_and(|chat| matches!(chat.kind, ChatKind::Private { .. } | ChatKind::Secret { .. }));
                let mut request = send_request(reply.chat_id, reply.topic, reply.message_id, private, &reply.text);
                this.secret_decorate_send(&mut request);
                Some((this.account_id, this.store.td.request(request)))
            });
            let (account, sent) = match sent {
                Ok(Some(sent)) => sent,
                Ok(None) => return,
                Err(_) => return refuse(&reply),
            };
            let failed = match sent.await.as_ref().map(answer) {
                Ok(Answer::Pending(message_id)) => track(Pending {
                    account,
                    user: reply.user,
                    chat_id: reply.chat_id,
                    message_id,
                    tag: reply.tag.clone(),
                })
                .is_some(),
                Ok(Answer::Done) => false,
                Ok(Answer::Failed) | Err(_) => true,
            };
            // Named only if the same client and user are still signed in and
            // nothing locked or redacted banners meanwhile.
            if failed
                && this
                    .update(cx, |this, _| {
                        let same_client = Arc::ptr_eq(&td, &this.store.td);
                        this.quick_reply_failed(&reply.tag, reply.chat_id, reply.account, reply.user, same_client, false);
                    })
                    .is_err()
            {
                refuse(&reply);
            }
        })
        .detach();
    }

    /// Later outcome of a reply's send. Feed every TDLib update here.
    pub(super) fn quick_reply_update(&mut self, update: &Value) {
        let failed = match update["@type"].as_str() {
            Some("updateMessageSendFailed") => true,
            Some("updateMessageSendSucceeded") => false,
            _ => return,
        };
        let chat_id = int(&update["message"]["chat_id"]);
        let Some(entry) = settle(self.account_id, chat_id, int(&update["old_message_id"]), failed) else { return };
        if failed {
            // The entry's user, not today's: a slot signed out and back in
            // as someone else must not name this chat.
            self.quick_reply_failed(&entry.tag, chat_id, entry.account, entry.user, true, false);
        }
    }
}

/// The notification-center side. Every call into UserNotifications that may
/// wait on the system service runs on this module's own worker thread.
mod native {
    use std::{
        ffi::c_char,
        ptr::null,
        sync::{
            OnceLock,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Duration,
    };

    use block2::{DynBlock, RcBlock};
    use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
    use objc2::{
        AnyThread, ClassType, DefinedClass, class, define_class, msg_send,
        rc::{Retained, autoreleasepool},
        runtime::{AnyClass, AnyObject, AnyProtocol, Bool, NSObject},
        sel,
    };
    use objc2_foundation::NSString;

    use super::{ACTION, Banner, CATEGORY, Decoded, MESSAGE_KEY, Reply, USER_KEY, decode, failure_banner};

    /// `UNNotificationActionOptionAuthenticationRequired`.
    const AUTHENTICATION_REQUIRED: usize = 1 << 0;
    /// `UNAuthorizationOptionSound | UNAuthorizationOptionAlert`, as GPUI asks.
    const AUTHORIZATION: usize = (1 << 1) | (1 << 2);

    static POSTER: OnceLock<mpsc::Sender<Banner>> = OnceLock::new();
    static INSTALLED: AtomicBool = AtomicBool::new(false);

    pub(super) fn available() -> bool {
        POSTER.get().is_some()
    }

    /// Queue a banner. False if quick reply is not running.
    pub(super) fn post(banner: Banner) -> bool {
        POSTER.get().is_some_and(|poster| poster.send(banner).is_ok())
    }

    fn ns(text: &str) -> Retained<NSString> {
        NSString::from_str(text)
    }

    pub(super) fn install() -> Option<UnboundedReceiver<Reply>> {
        if INSTALLED.swap(true, Ordering::SeqCst) {
            return None;
        }
        autoreleasepool(|_| unsafe {
            // UserNotifications aborts outside an app bundle.
            let bundle: Retained<AnyObject> = msg_send![class!(NSBundle), mainBundle];
            let identifier: Option<Retained<AnyObject>> = msg_send![&*bundle, bundleIdentifier];
            identifier?;
            let center: Retained<AnyObject> = msg_send![class!(UNUserNotificationCenter), currentNotificationCenter];
            // GPUI's delegate handles clicks and foreground banners. Without
            // it there is nothing to stand in front of.
            let inner: Option<Retained<AnyObject>> = msg_send![&*center, delegate];
            let inner = inner?;
            let (commands, queue) = mpsc::channel::<Banner>();
            std::thread::Builder::new().name("quick-reply-notifications".into()).spawn(move || worker(queue)).ok()?;
            let _ = POSTER.set(commands);
            let (replies, receiver) = unbounded();
            adopt_delegate_protocol();
            let proxy = Proxy::new(inner, replies);
            let _: () = msg_send![&*center, setDelegate: &*proxy];
            // The center holds its delegate weakly; the proxy lives as long as the app.
            std::mem::forget(proxy);
            Some(receiver)
        })
    }

    unsafe extern "C" {
        fn objc_getProtocol(name: *const c_char) -> *mut AnyProtocol;
        fn class_addProtocol(class: *const AnyClass, protocol: *mut AnyProtocol) -> Bool;
    }

    /// Declare `UNUserNotificationCenterDelegate` like GPUI's delegate does
    /// (objc2-user-notifications is not a direct dependency here). The
    /// methods below match that protocol's signatures:
    /// `- (void)userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:(void (^)(void))`
    /// `- (void)userNotificationCenter:willPresentNotification:withCompletionHandler:(void (^)(UNNotificationPresentationOptions))`
    /// with objects as `@`, blocks as `@?` and the options as `NSUInteger`.
    fn adopt_delegate_protocol() {
        unsafe {
            let protocol = objc_getProtocol(c"UNUserNotificationCenterDelegate".as_ptr());
            if !protocol.is_null() {
                class_addProtocol(Proxy::class(), protocol);
            }
        }
    }

    /// `UNNotificationPresentationOptionList | UNNotificationPresentationOptionBanner`,
    /// GPUI's answer, used only if macOS ever passes no notification.
    const PRESENT: usize = (1 << 3) | (1 << 4);

    struct ProxyIvars {
        inner: Retained<AnyObject>,
        replies: UnboundedSender<Reply>,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and the class does
        // not implement `Drop`.
        #[unsafe(super(NSObject))]
        #[name = "HotlineQuickReplyDelegate"]
        #[ivars = ProxyIvars]
        struct Proxy;

        impl Proxy {
            // May be called on any thread.
            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(&self, center: *mut AnyObject, response: *mut AnyObject, completion: &DynBlock<dyn Fn()>) {
                // GPUI's delegate takes both as non-null references.
                if center.is_null() || response.is_null() {
                    completion.call(());
                    return;
                }
                match autoreleasepool(|_| unsafe { read_response(&*response) }) {
                    Decoded::NotOurs => unsafe {
                        let _: () = msg_send![
                            &*self.ivars().inner,
                            userNotificationCenter: center,
                            didReceiveNotificationResponse: response,
                            withCompletionHandler: completion
                        ];
                        return;
                    },
                    Decoded::Empty => {}
                    Decoded::Unreadable(tag) => {
                        post(failure_banner(&tag, None));
                    }
                    Decoded::Reply(reply) => {
                        if let Err(error) = self.ivars().replies.unbounded_send(reply) {
                            post(failure_banner(&error.into_inner().tag, None));
                        }
                    }
                }
                completion.call(());
            }

            // Foreground banners stay GPUI's decision.
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(&self, center: *mut AnyObject, notification: *mut AnyObject, completion: &DynBlock<dyn Fn(usize)>) {
                if center.is_null() || notification.is_null() {
                    completion.call((PRESENT,));
                    return;
                }
                unsafe {
                    let _: () = msg_send![
                        &*self.ivars().inner,
                        userNotificationCenter: center,
                        willPresentNotification: notification,
                        withCompletionHandler: completion
                    ];
                }
            }
        }
    );

    impl Proxy {
        fn new(inner: Retained<AnyObject>, replies: UnboundedSender<Reply>) -> Retained<Self> {
            let this = Self::alloc().set_ivars(ProxyIvars { inner, replies });
            unsafe { msg_send![super(this), init] }
        }
    }

    fn text(object: Option<Retained<AnyObject>>) -> Option<String> {
        // `description` of an NSString is the string; anything else will not parse.
        let text: Option<Retained<NSString>> = unsafe { msg_send![&*object?, description] };
        text.map(|text| text.to_string())
    }

    unsafe fn read_response(response: &AnyObject) -> Decoded {
        unsafe {
            let action: Option<Retained<NSString>> = msg_send![response, actionIdentifier];
            let action = action.map(|action| action.to_string()).unwrap_or_default();
            if action != ACTION {
                return Decoded::NotOurs;
            }
            let notification: Retained<AnyObject> = msg_send![response, notification];
            let request: Retained<AnyObject> = msg_send![&*notification, request];
            let tag: Retained<NSString> = msg_send![&*request, identifier];
            let content: Retained<AnyObject> = msg_send![&*request, content];
            let info: Option<Retained<AnyObject>> = msg_send![&*content, userInfo];
            let field = |key: &str| -> Option<String> {
                let info = info.as_ref()?;
                let value: Option<Retained<AnyObject>> = msg_send![&**info, objectForKey: &*ns(key)];
                text(value)
            };
            let typed: bool = msg_send![response, respondsToSelector: sel!(userText)];
            let typed = if typed {
                let value: Option<Retained<AnyObject>> = msg_send![response, userText];
                text(value)
            } else {
                None
            };
            decode(&tag.to_string(), &action, field(MESSAGE_KEY).as_deref(), field(USER_KEY).as_deref(), typed.as_deref())
        }
    }

    fn worker(queue: mpsc::Receiver<Banner>) {
        let (center, category) = autoreleasepool(|_| unsafe {
            let center: Retained<AnyObject> = msg_send![class!(UNUserNotificationCenter), currentNotificationCenter];
            let done = RcBlock::new(|_granted: Bool, _error: *mut AnyObject| {});
            let _: () = msg_send![&*center, requestAuthorizationWithOptions: AUTHORIZATION, completionHandler: &*done];
            (center, make_category())
        });
        for banner in queue {
            autoreleasepool(|_| unsafe {
                if banner.reply.is_some() {
                    ensure_category(&center, &category);
                }
                show(&center, &banner);
            });
        }
    }

    unsafe fn make_category() -> Retained<AnyObject> {
        unsafe {
            let action: Retained<AnyObject> = msg_send![
                class!(UNTextInputNotificationAction),
                actionWithIdentifier: &*ns(ACTION),
                title: &*ns("Reply"),
                options: AUTHENTICATION_REQUIRED,
                textInputButtonTitle: &*ns("Send"),
                textInputPlaceholder: &*ns("Message")
            ];
            let actions: Retained<AnyObject> = msg_send![class!(NSArray), arrayWithObject: &*action];
            let intents: Retained<AnyObject> = msg_send![class!(NSArray), array];
            msg_send![
                class!(UNNotificationCategory),
                categoryWithIdentifier: &*ns(CATEGORY),
                actions: &*actions,
                intentIdentifiers: &*intents,
                options: 0usize
            ]
        }
    }

    /// Setting categories replaces the whole registered set, and GPUI sets its
    /// own the same way. Add Hotline's to whatever is registered now, only if
    /// it is missing, before each banner that uses it.
    unsafe fn ensure_category(center: &Retained<AnyObject>, category: &Retained<AnyObject>) {
        let (done, wait) = mpsc::channel::<()>();
        let (owner, ours) = (center.clone(), category.clone());
        let merge = RcBlock::new(move |existing: *mut AnyObject| {
            autoreleasepool(|_| unsafe {
                let set: Retained<AnyObject> = if existing.is_null() {
                    msg_send![class!(NSMutableSet), set]
                } else {
                    msg_send![class!(NSMutableSet), setWithSet: existing]
                };
                if !has_category(&set) {
                    let _: () = msg_send![&*set, addObject: &*ours];
                    let _: () = msg_send![&*owner, setNotificationCategories: &*set];
                }
            });
            let _ = done.send(());
        });
        unsafe {
            let _: () = msg_send![&**center, getNotificationCategoriesWithCompletionHandler: &*merge];
        }
        if wait.recv_timeout(Duration::from_secs(5)).is_err() {
            log::warn!("Notification categories did not answer; a banner may lack Reply.");
        }
    }

    unsafe fn has_category(set: &AnyObject) -> bool {
        unsafe {
            let all: Retained<AnyObject> = msg_send![set, allObjects];
            let count: usize = msg_send![&*all, count];
            (0..count).any(|ix| {
                let item: Retained<AnyObject> = msg_send![&*all, objectAtIndex: ix];
                let identifier: Option<Retained<NSString>> = msg_send![&*item, identifier];
                identifier.is_some_and(|identifier| identifier.to_string() == CATEGORY)
            })
        }
    }

    unsafe fn show(center: &AnyObject, banner: &Banner) {
        unsafe {
            let content: Retained<AnyObject> = msg_send![class!(UNMutableNotificationContent), new];
            let _: () = msg_send![&*content, setTitle: &*ns(&banner.title)];
            let _: () = msg_send![&*content, setBody: &*ns(&banner.body)];
            if let Some((message_id, user)) = banner.reply {
                let _: () = msg_send![&*content, setCategoryIdentifier: &*ns(CATEGORY)];
                let info: Retained<AnyObject> = msg_send![class!(NSMutableDictionary), new];
                let _: () = msg_send![&*info, setObject: &*ns(&message_id.to_string()), forKey: &*ns(MESSAGE_KEY)];
                let _: () = msg_send![&*info, setObject: &*ns(&user.to_string()), forKey: &*ns(USER_KEY)];
                let _: () = msg_send![&*content, setUserInfo: &*info];
            }
            // The tag is the identifier, as with GPUI: a newer banner for the
            // same chat replaces this one and GPUI's dismiss removes it.
            let request: Retained<AnyObject> = msg_send![
                class!(UNNotificationRequest),
                requestWithIdentifier: &*ns(&banner.tag),
                content: &*content,
                trigger: null::<AnyObject>()
            ];
            let completion = RcBlock::new(|error: *mut AnyObject| {
                if !error.is_null() {
                    log::warn!("A message banner was not delivered.");
                }
            });
            let _: () = msg_send![center, addNotificationRequest: &*request, withCompletionHandler: &*completion];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(tag: &str) -> Reply {
        match decode(tag, ACTION, Some("42"), Some("7"), Some(" hi ")) {
            Decoded::Reply(reply) => reply,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn only_hotlines_text_action_is_taken() {
        assert_eq!(decode("chat-5", "com.apple.UNNotificationDefaultActionIdentifier", None, None, None), Decoded::NotOurs);
        assert_eq!(decode("chat-5", "reply:9", Some("9"), Some("7"), Some("hi")), Decoded::NotOurs);
        assert_eq!(decode("chat-5", ACTION, Some("9"), Some("7"), Some("  \n")), Decoded::Empty);
        assert_eq!(decode("chat-5", ACTION, Some("9"), Some("7"), None), Decoded::Empty);
    }

    #[test]
    fn replies_keep_account_chat_topic_and_message() {
        let tag = account_notifications::message_tag(4, -100, 8);
        let got = reply(&tag);
        assert_eq!((got.account, got.chat_id, got.topic, got.message_id, got.user), (4, -100, 8, 42, 7));
        assert_eq!(got.text, "hi");
        assert_eq!(got.tag, tag);
        let plain = reply("chat-5");
        assert_eq!((plain.account, plain.chat_id, plain.topic), (0, 5, 0));
        // Typed text never reaches debug output.
        assert!(!format!("{got:?}").contains("hi"));
    }

    #[test]
    fn unreadable_targets_are_reported_not_sent() {
        for (tag, message, user) in [
            ("call-9", Some("1"), Some("7")),
            ("link:tg://resolve?domain=x", Some("1"), Some("7")),
            ("chat-5", None, Some("7")),
            ("chat-5", Some("0"), Some("7")),
            ("chat-5", Some("x"), Some("7")),
            ("chat-5", Some("3"), None),
            ("chat-5", Some("3"), Some("0")),
            ("chat-5#reply:3", Some("3"), Some("7")),
        ] {
            assert_eq!(decode(tag, ACTION, message, user, Some("hi")), Decoded::Unreadable(tag.into()), "{tag}");
        }
    }

    #[test]
    fn replies_route_to_the_slot_that_posted_them_and_never_fall_back_to_slot_zero() {
        // Each account's own banner comes back to that account, chat and topic.
        for account in [0, 1, 3, 17] {
            for (chat, topic) in [(5, 0), (-100, 8), (-100, super::super::topics::logic::GENERAL)] {
                let got = reply(&account_notifications::message_tag(account, chat, topic));
                assert_eq!((got.account, got.chat_id, got.topic), (account, chat, topic));
            }
        }
        // Prefixes that are not a real slot are unreadable, never slot 0's chat.
        for tag in ["a0:chat-5", "ab:chat-5", "a:chat-5", "a-2:chat-5", "a2:", "a2:call-9", "a99999999999:chat-5", "a2:chat-5:x"] {
            assert_eq!(decode(tag, ACTION, Some("42"), Some("7"), Some("hi")), Decoded::Unreadable(tag.into()), "{tag}");
        }
    }

    #[test]
    fn failure_banners_never_name_the_chat_behind_a_lock() {
        assert!(may_name_chat(false, false, true));
        assert!(!may_name_chat(true, false, true));
        // The window's lock belongs to the account on screen; a background
        // account replying while it is locked stays anonymous too.
        assert!(!may_name_chat(false, true, true));
        assert!(!may_name_chat(true, true, true));
        // A later failure for a session that has since gone stays anonymous.
        assert!(!may_name_chat(false, false, false));
    }

    #[test]
    fn late_failures_name_the_chat_only_for_the_session_that_sent() {
        assert!(same_session(true, true, 7, 7));
        // Signed out, signed in as someone else, client replaced, or another slot.
        assert!(!same_session(true, true, 0, 7));
        assert!(!same_session(true, true, 8, 7));
        assert!(!same_session(true, false, 7, 7));
        assert!(!same_session(false, true, 7, 7));
        // Even unlocked and unredacted, a stale session never names the chat.
        assert!(!may_name_chat(false, false, same_session(true, false, 7, 7)));
    }

    #[test]
    fn a_lookup_that_outlives_a_lock_or_app_lock_being_enabled_never_sends() {
        // What the gate reads after the lookup: the window locking from
        // another account, or App Lock being turned on, refuses the send.
        let open = Gate { locked: false, redacted: false, same_account: true, same_user: true, writable: true };
        let window_locked_meanwhile = Gate { locked: true, ..open };
        assert!(!may_send(window_locked_meanwhile, true, 0, false, true));
        let enabled_meanwhile = Gate { redacted: true, ..open };
        assert!(!may_send(enabled_meanwhile, true, 0, false, true));
        // Its failure banner is anonymous either way.
        assert!(!may_name_chat(true, false, true));
        assert!(!may_name_chat(false, true, true));
    }

    #[test]
    fn banners_carry_only_identifiers_beside_the_visible_text() {
        // The redacted banner is what reaches Notification Center under App Lock.
        let (title, body) = account_notifications::message_banner(true, "Ada", "secret plans");
        let banner = Banner { tag: account_notifications::message_tag(2, 5, 0), title, body, reply: None };
        assert_eq!((banner.title.as_str(), banner.body.as_str()), ("Hotline", "New message"));
        assert!(!format!("{banner:?}").contains("Ada") && !format!("{banner:?}").contains("secret"));
        // Reply is never offered with a redacted banner, so no message id rides along.
        assert!(!offered(true, false, true, 7, 3));
    }

    #[test]
    fn reply_is_offered_only_when_banners_may_show_contents() {
        assert!(offered(false, false, true, 7, 3));
        assert!(!offered(true, false, true, 7, 3));
        assert!(!offered(false, true, true, 7, 3));
        assert!(!offered(false, false, false, 7, 3));
        assert!(!offered(false, false, true, 0, 3));
        assert!(!offered(false, false, true, 7, 0));
    }

    #[test]
    fn every_gate_condition_refuses() {
        let open = Gate { locked: false, redacted: false, same_account: true, same_user: true, writable: true };
        assert!(open.allows());
        assert!(!Gate { locked: true, ..open }.allows());
        assert!(!Gate { redacted: true, ..open }.allows());
        assert!(!Gate { same_account: false, ..open }.allows());
        assert!(!Gate { same_user: false, ..open }.allows());
        assert!(!Gate { writable: false, ..open }.allows());
    }

    #[test]
    fn stale_messages_and_other_topics_are_refused() {
        use super::super::topics::logic::GENERAL;
        let forum = |topic: i32| json!({"id": 42, "chat_id": -100, "topic_id": {"@type": "messageTopicForum", "forum_topic_id": topic}});
        let in_topic = forum(8);
        assert!(belongs(&in_topic, -100, 42, 8));
        assert!(!belongs(&in_topic, -100, 42, 9));
        assert!(!belongs(&in_topic, -101, 42, 8));
        // Exactly the bannered message, never another one TDLib returned.
        assert!(!belongs(&in_topic, -100, 43, 8));
        assert!(!belongs(&in_topic, -100, 0, 8));
        assert!(!belongs(&json!({"@type": "error", "code": 404}), 5, 42, 0));
        // General is a forum topic like any other.
        assert!(belongs(&forum(GENERAL), -100, 42, GENERAL));
        assert!(!belongs(&forum(GENERAL), -100, 42, 8));
        // Banners map a forum's topic 0 to General, so a forum message never matches 0.
        assert!(!belongs(&in_topic, -100, 42, 0));
        assert!(!belongs(&forum(GENERAL), -100, 42, 0));
        // No topic, or another kind of topic, never counts as General or any topic.
        assert!(!belongs(&json!({"id": 42, "chat_id": -100}), -100, 42, GENERAL));
        assert!(!belongs(&json!({"id": 42, "chat_id": -100}), -100, 42, 8));
        let thread = json!({"id": 42, "chat_id": -100, "topic_id": {"@type": "messageTopicThread", "message_thread_id": 7}});
        assert!(!belongs(&thread, -100, 42, GENERAL));
        let saved = json!({"id": 42, "chat_id": 5, "topic_id": {"@type": "messageTopicSavedMessages", "saved_messages_topic_id": 3}});
        assert!(!belongs(&saved, 5, 42, 3));
        // Ordinary and private chats stay valid without a topic.
        assert!(belongs(&json!({"id": 42, "chat_id": 5}), 5, 42, 0));
        assert!(belongs(&json!({"id": 42, "chat_id": 5, "topic_id": null}), 5, 42, 0));
        assert!(belongs(&thread, -100, 42, 0));
        assert!(belongs(&saved, 5, 42, 0));
    }

    #[test]
    fn delayed_sends_recheck_lock_role_and_place() {
        let open = Gate { locked: false, redacted: false, same_account: true, same_user: true, writable: true };
        assert!(may_send(open, true, 0, false, true));
        assert!(may_send(open, true, 8, true, true));
        // Locked, App Lock turned on, or no longer allowed to write while the lookup ran.
        assert!(!may_send(Gate { locked: true, ..open }, true, 0, false, true));
        assert!(!may_send(Gate { redacted: true, ..open }, true, 0, false, true));
        assert!(!may_send(Gate { writable: false, ..open }, true, 0, false, true));
        assert!(!may_send(Gate { same_user: false, ..open }, true, 0, false, true));
        // Signed out and back in, topics switched off, or the message gone.
        assert!(!may_send(open, false, 0, false, true));
        assert!(!may_send(open, true, 8, false, true));
        assert!(!may_send(open, true, 0, false, false));
    }

    #[test]
    fn requests_answer_in_place_and_keep_the_draft() {
        let private = send_request(5, 0, 42, true, " hello 👋 \n");
        assert_eq!(private["@type"], "sendMessage");
        assert_eq!(private["chat_id"], 5);
        assert_eq!(private["input_message_content"]["text"]["text"], "hello 👋");
        assert_eq!(private["input_message_content"]["text"]["entities"], json!([]));
        assert_eq!(private["input_message_content"]["clear_draft"], false);
        assert!(private.get("reply_to").is_none());
        assert!(private.get("topic_id").is_none());

        let topic = send_request(-100, 8, 42, false, "ok");
        assert_eq!(topic["reply_to"], json!({"@type": "inputMessageReplyToMessage", "message_id": 42}));
        assert_eq!(topic["topic_id"], json!({"@type": "messageTopicForum", "forum_topic_id": 8}));
        assert!(send_request(-100, 0, 42, false, "ok").get("topic_id").is_none());
    }

    #[test]
    fn failures_never_repeat_the_reply() {
        let named = failure_banner("a2:chat-5", Some("Ada"));
        assert_eq!((named.tag.as_str(), named.title.as_str()), ("a2:chat-5", "Ada"));
        assert!(named.reply.is_none());
        let hidden = failure_banner("chat-5", None);
        assert_eq!(hidden.title, "Hotline");
        assert_eq!(failure_banner("chat-5", Some("")).title, "Hotline");
        assert_eq!(hidden.body, named.body);
    }

    #[test]
    fn pending_sends_settle_per_account_and_stay_bounded() {
        let chat = i64::MIN + 77;
        // One test owns the shared ledger, so parallel tests never race on it.
        let entry = |account, message_id| Pending { account, user: 7, chat_id: chat, message_id, tag: "chat-x".into() };
        assert_eq!(track(entry(1, 10)), None);
        assert_eq!(track(entry(2, 10)), None);
        assert_eq!(settle(3, chat, 10, false), None);
        assert_eq!(settle(2, chat, 10, true), Some(entry(2, 10)));
        assert_eq!(settle(2, chat, 10, true), None);
        assert_eq!(settle(1, chat, 10, false), Some(entry(1, 10)));
        // The settled entry keeps the user it was sent as, so a slot signed in
        // as someone else meanwhile reports the failure anonymously.
        assert_eq!(entry(1, 10).user, 7);
        assert!(!same_session(true, true, 8, entry(1, 10).user));

        // A failure handled before the send's answer is still reported, once,
        // and only for its own account.
        assert_eq!(settle(4, chat, 20, true), None);
        assert_eq!(track(entry(5, 20)), None);
        assert_eq!(track(entry(4, 20)), Some(entry(4, 20)));
        assert_eq!(settle(5, chat, 20, false), Some(entry(5, 20)));
        assert_eq!(track(entry(4, 20)), None);
        assert_eq!(settle(4, chat, 20, false), Some(entry(4, 20)));
        // Unrelated successes are not remembered.
        assert_eq!(settle(4, chat, 30, false), None);
        assert_eq!(track(entry(4, 30)), None);
        assert_eq!(settle(4, chat, 30, false), Some(entry(4, 30)));

        for id in 0..(PENDING_MAX as i64 + 5) {
            track(entry(9, id));
            settle(8, chat, id, true);
        }
        assert!(ledger().pending.len() <= PENDING_MAX);
        assert!(ledger().failed.len() <= PENDING_MAX);
        assert_eq!(settle(9, chat, 0, false), None);
        assert!(settle(9, chat, PENDING_MAX as i64 + 4, false).is_some());
        let mut ledger = ledger();
        ledger.pending.retain(|p| p.chat_id != chat);
        ledger.failed.retain(|(_, chat_id, _)| *chat_id != chat);
    }

    #[test]
    fn send_answers_catch_immediate_failures() {
        assert_eq!(answer(&json!({"id": -5, "sending_state": {"@type": "messageSendingStatePending"}})), Answer::Pending(-5));
        assert_eq!(answer(&json!({"id": 9, "sending_state": {"@type": "messageSendingStatePending"}})), Answer::Pending(9));
        assert_eq!(answer(&json!({"id": -5, "sending_state": {"@type": "messageSendingStateFailed", "error": {}}})), Answer::Failed);
        assert_eq!(answer(&json!({"id": 9})), Answer::Done);
        assert_eq!(answer(&json!({"@type": "error"})), Answer::Failed);
    }

    #[test]
    fn only_hotlines_action_reaching_gpui_counts_as_missed() {
        assert!(!missed("chat-5", None));
        assert!(!missed("chat-5", Some("other")));
        assert!(missed("chat-5", Some(ACTION)));
    }
}
