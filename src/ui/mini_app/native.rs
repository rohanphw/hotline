//! AppKit side of a Mini App: a plain window hosting a WKWebView.
//!
//! The page's main frame never leaves the exact HTTPS origin it was launched
//! on: a clicked link elsewhere opens outside the web view, and redirects or
//! scripted navigations away are cancelled. The bridge is injected, heard and
//! answered only on that origin, checked against WebKit's own
//! `WKSecurityOrigin` and the web view's current URL.
//!
//! WebKit and AppKit call the bridge on the main thread. It never touches
//! GPUI state: everything goes through the channel to the owning `Hotline`.
//! Dropping `Native` detaches every delegate and handler before the window
//! closes, so nothing is reported for a window Hotline closed itself.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::{CStr, c_char},
    ptr::null_mut,
    rc::Rc,
    time::{Duration, Instant},
};

use block2::{DynBlock, RcBlock};
use gpui::http_client::Url;
use objc2::{
    AnyThread, DefinedClass, class, define_class, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyObject, Bool, NSObject, Sel},
    sel,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use serde_json::Value;

use super::{BRIDGE_SCRIPT, Event, HANDLER, MainButton, Popup};

/// Height of the strip holding the main button.
const BAR: f64 = 52.;
/// `WKNavigationActionPolicy` / `WKNavigationResponsePolicy`.
const POLICY_CANCEL: isize = 0;
const POLICY_ALLOW: isize = 1;
/// `WKPermissionDecisionDeny`.
const PERMISSION_DENY: isize = 2;
/// `NSAlertFirstButtonReturn`.
const FIRST_BUTTON: isize = 1000;

/// The exact HTTPS origin a Mini App was launched on.
#[derive(Clone, Debug, PartialEq)]
struct Origin {
    /// Lowercase, without IPv6 brackets.
    host: String,
    port: u16,
    /// As `window.location.origin` spells it.
    serialized: String,
}

impl Origin {
    /// Only HTTPS URLs with a host and no credentials have one.
    fn of(raw: &str) -> Option<Origin> {
        let url = Url::parse(raw).ok()?;
        if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        let host = bare_host(url.host_str()?).to_ascii_lowercase();
        if host.is_empty() {
            return None;
        }
        Some(Origin { host, port: url.port_or_known_default()?, serialized: url.origin().ascii_serialization() })
    }

    /// Compare with a `WKSecurityOrigin`, which reports port 0 for the
    /// scheme's default.
    fn matches(&self, protocol: &str, host: &str, port: isize) -> bool {
        let port = if port == 0 { 443 } else { port };
        protocol == "https" && bare_host(host).eq_ignore_ascii_case(&self.host) && port == self.port as isize // u16 always fits in a 64-bit isize.
    }
}

fn bare_host(host: &str) -> &str {
    host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host)
}

#[derive(Debug, PartialEq)]
enum Nav {
    Allow,
    Cancel,
    External(String),
}

/// Where WebKit may go. `target` is `Some(true)` for the main frame,
/// `Some(false)` for a subframe and `None` for a new window.
///
/// The main frame stays on the launch origin. Subframes may load any HTTPS
/// page or a blank document; they never see the bridge. A click or new window
/// toward another HTTPS page or a Telegram link is handed to Hotline.
fn navigation(raw: &str, target: Option<bool>, link: bool, origin: &Origin) -> Nav {
    let destination = Origin::of(raw);
    match target {
        Some(false) if destination.is_some() || matches!(raw, "about:blank" | "about:srcdoc") => return Nav::Allow,
        Some(false) => return Nav::Cancel,
        Some(true) if destination.as_ref() == Some(origin) => return Nav::Allow,
        _ => {}
    }
    let telegram = Url::parse(raw).is_ok_and(|u| u.scheme() == "tg");
    if (link || target.is_none()) && (destination.is_some() || telegram) {
        Nav::External(raw.to_owned())
    } else {
        Nav::Cancel
    }
}

/// The bridge, installed only into documents on the launch origin.
fn bridge_source(origin: &Origin) -> String {
    let origin = Value::from(origin.serialized.as_str());
    format!("if (window.location.origin === {origin}) {BRIDGE_SCRIPT}")
}

pub(super) struct Ivars {
    tx: async_channel::Sender<Event>,
    origin: Origin,
    confirm_close: Cell<bool>,
}

impl Ivars {
    fn emit(&self, event: Event) {
        let _ = self.tx.try_send(event);
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class does
    // not implement `Drop`. WebKit and AppKit call it on the main thread and
    // pass non-null completion handlers.
    #[unsafe(super(NSObject))]
    #[name = "HotlineMiniAppBridge"]
    #[ivars = Ivars]
    struct Bridge;

    impl Bridge {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn message(&self, _controller: *mut AnyObject, message: *mut AnyObject) {
            if let Some(body) = unsafe { script_body(message, &self.ivars().origin) } {
                self.ivars().emit(Event::Bridge(body));
            }
        }

        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn navigation_action(&self, _web: *mut AnyObject, action: *mut AnyObject, handler: &DynBlock<dyn Fn(isize)>) {
            let ivars = self.ivars();
            let (url, target, link) = unsafe { action_target(action) };
            let policy = match navigation(&url, target, link, &ivars.origin) {
                Nav::Allow => POLICY_ALLOW,
                Nav::External(url) => {
                    ivars.emit(Event::External(url));
                    POLICY_CANCEL
                }
                Nav::Cancel => POLICY_CANCEL,
            };
            handler.call((policy,));
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn navigation_response(&self, _web: *mut AnyObject, response: *mut AnyObject, handler: &DynBlock<dyn Fn(isize)>) {
            // Anything WebKit can't show would be a download: refuse it.
            let show = unsafe { response.as_ref() }.is_some_and(|response| {
                let show: Bool = unsafe { msg_send![response, canShowMIMEType] };
                show.as_bool()
            });
            handler.call((if show { POLICY_ALLOW } else { POLICY_CANCEL },));
        }

        #[unsafe(method(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_web_view(&self, _web: *mut AnyObject, _config: *mut AnyObject, action: *mut AnyObject, _features: *mut AnyObject) -> *mut AnyObject {
            let (url, _, _) = unsafe { action_target(action) };
            if let Nav::External(url) = navigation(&url, None, true, &self.ivars().origin) {
                self.ivars().emit(Event::External(url));
            }
            null_mut()
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn media_permission(&self, _web: *mut AnyObject, _origin: *mut AnyObject, _frame: *mut AnyObject, _kind: isize, handler: &DynBlock<dyn Fn(isize)>) {
            handler.call((PERMISSION_DENY,));
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn open_panel(&self, _web: *mut AnyObject, _parameters: *mut AnyObject, _frame: *mut AnyObject, handler: &DynBlock<dyn Fn(*mut AnyObject)>) {
            handler.call((null_mut(),));
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn terminated(&self, _web: *mut AnyObject) {
            self.ivars().emit(Event::Closed);
        }

        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, window: *mut AnyObject) -> Bool {
            // Never close under a popup or the confirmation itself.
            if unsafe { window.as_ref() }.is_some_and(has_sheet) {
                return Bool::NO;
            }
            if !self.ivars().confirm_close.get() {
                return Bool::YES;
            }
            unsafe { confirm_close(window) };
            Bool::NO
        }

        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _notification: *mut AnyObject) {
            self.ivars().emit(Event::Closed);
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn became_key(&self, _notification: *mut AnyObject) {
            self.ivars().emit(Event::Activity);
        }

        #[unsafe(method(windowDidResize:))]
        fn resized(&self, _notification: *mut AnyObject) {
            self.ivars().emit(Event::Resized);
        }

        #[unsafe(method(mainButton:))]
        fn main_button(&self, _sender: *mut AnyObject) {
            self.ivars().emit(Event::MainButton);
        }
    }
);

thread_local! {
    /// One ephemeral website data store per account for this run: cookies and
    /// storage last while Hotline runs, never reach disk or another account.
    static STORES: RefCell<HashMap<u32, Retained<AnyObject>>> = RefCell::new(HashMap::new());
}

fn data_store(account: u32) -> Option<Retained<AnyObject>> {
    STORES.with_borrow_mut(|stores| {
        if let Some(store) = stores.get(&account) {
            return Some(store.clone());
        }
        let store: Option<Retained<AnyObject>> = unsafe { msg_send![class!(WKWebsiteDataStore), nonPersistentDataStore] };
        let store = store?;
        stores.insert(account, store.clone());
        Some(store)
    })
}

pub(super) fn forget_account(account: u32) {
    STORES.with_borrow_mut(|stores| stores.remove(&account));
}

pub(super) struct Native {
    window: Retained<AnyObject>,
    web: Retained<AnyObject>,
    controller: Retained<AnyObject>,
    button: Retained<AnyObject>,
    bridge: Retained<Bridge>,
    /// Local event monitors: shortcuts and the person's own input.
    monitors: Vec<Retained<AnyObject>>,
}

impl Native {
    /// None unless `url` is HTTPS with a host and no credentials.
    pub(super) fn open(account: u32, title: &str, url: &str, dark: bool, background: u32, tx: async_channel::Sender<Event>) -> Option<Native> {
        let origin = Origin::of(url)?;
        // SAFETY: called on the main thread from a GPUI update.
        unsafe {
            let address = NSString::from_str(url);
            let link: Option<Retained<AnyObject>> = msg_send![class!(NSURL), URLWithString: &*address];
            let request: Option<Retained<AnyObject>> = msg_send![class!(NSURLRequest), requestWithURL: &*link?];
            let request = request?;
            let store = data_store(account)?;
            let source = NSString::from_str(&bridge_source(&origin));
            let script: Allocated<AnyObject> = msg_send![class!(WKUserScript), alloc];
            // WKUserScriptInjectionTimeAtDocumentStart, main frame only.
            let script: Option<Retained<AnyObject>> =
                msg_send![script, initWithSource: &*source, injectionTime: 0_isize, forMainFrameOnly: Bool::YES];
            let script = script?;

            let config: Retained<AnyObject> = msg_send![class!(WKWebViewConfiguration), new];
            let _: () = msg_send![&*config, setWebsiteDataStore: &*store];
            let preferences: *mut AnyObject = msg_send![&*config, preferences];
            if let Some(preferences) = preferences.as_ref() {
                let _: () = msg_send![preferences, setJavaScriptCanOpenWindowsAutomatically: Bool::NO];
            }
            // WKAudiovisualMediaTypeAll: nothing plays until the user asks.
            let _: () = msg_send![&*config, setMediaTypesRequiringUserActionForPlayback: usize::MAX];

            let frame = NSRect { origin: NSPoint::new(0., 0.), size: NSSize::new(420., 680.) };
            let window: Allocated<AnyObject> = msg_send![class!(NSWindow), alloc];
            // Titled, closable, miniaturizable and resizable; buffered.
            let window: Option<Retained<AnyObject>> =
                msg_send![window, initWithContentRect: frame, styleMask: 15_usize, backing: 2_usize, defer: Bool::NO];
            let window = window?;
            let _: () = msg_send![&*window, setReleasedWhenClosed: Bool::NO];
            let _: () = msg_send![&*window, setTitle: &*NSString::from_str(title)];
            let _: () = msg_send![&*window, setMinSize: NSSize::new(320., 420.)];
            // NSWindowTabbingModeDisallowed.
            let _: () = msg_send![&*window, setTabbingMode: 2_isize];
            let name = NSString::from_str(if dark { "NSAppearanceNameDarkAqua" } else { "NSAppearanceNameAqua" });
            let appearance: Option<Retained<AnyObject>> = msg_send![class!(NSAppearance), appearanceNamed: &*name];
            if let Some(appearance) = appearance {
                let _: () = msg_send![&*window, setAppearance: &*appearance];
            }
            let color = srgb(background);
            let _: () = msg_send![&*window, setBackgroundColor: &*color];

            let content: Option<Retained<AnyObject>> = msg_send![&*window, contentView];
            let content = content?;
            let bounds: NSRect = msg_send![&*content, bounds];
            let web: Allocated<AnyObject> = msg_send![class!(WKWebView), alloc];
            let web: Option<Retained<AnyObject>> = msg_send![web, initWithFrame: bounds, configuration: &*config];
            let web = web?;
            // The web view copies its configuration; its content controller is
            // the one shared object, so take it from the web view itself.
            let live: Retained<AnyObject> = msg_send![&*web, configuration];
            let controller: Option<Retained<AnyObject>> = msg_send![&*live, userContentController];
            let controller = controller?;
            // Width and height follow the window.
            let _: () = msg_send![&*web, setAutoresizingMask: 18_usize];
            let supported: Bool = msg_send![&*web, respondsToSelector: sel!(setUnderPageBackgroundColor:)];
            if supported.as_bool() {
                let _: () = msg_send![&*web, setUnderPageBackgroundColor: &*color];
            }

            let bridge = Bridge::alloc().set_ivars(Ivars { tx, origin, confirm_close: Cell::new(false) });
            let bridge: Retained<Bridge> = msg_send![super(bridge), init];
            let empty = NSString::from_str("");
            let button: Option<Retained<AnyObject>> =
                msg_send![class!(NSButton), buttonWithTitle: &*empty, target: &*bridge, action: sel!(mainButton:)];
            let button = button?;
            let _: () = msg_send![&*button, setHidden: Bool::YES];
            // Flexible width, pinned to the bottom.
            let _: () = msg_send![&*button, setAutoresizingMask: 34_usize];
            // NSControlSizeLarge.
            let _: () = msg_send![&*button, setControlSize: 3_usize];
            let _: () = msg_send![&*content, addSubview: &*web];
            let _: () = msg_send![&*content, addSubview: &*button];

            // Everything that can fail has: from here on Drop undoes it all.
            let _: () = msg_send![&*web, setNavigationDelegate: &*bridge];
            let _: () = msg_send![&*web, setUIDelegate: &*bridge];
            let _: () = msg_send![&*window, setDelegate: &*bridge];
            // Installed before the first load so the first document has it.
            let _: () = msg_send![&*controller, addUserScript: &*script];
            // The controller retains its handler until Drop removes it.
            let handler = NSString::from_str(HANDLER);
            let _: () = msg_send![&*controller, addScriptMessageHandler: &*bridge, name: &*handler];
            let _: Option<Retained<AnyObject>> = msg_send![&*web, loadRequest: &*request];

            let input = Input { tx: bridge.ivars().tx.clone(), last: Rc::new(Cell::new(None)) };
            let monitors = [key_monitor(&window, input.clone()), pointer_monitor(&window, input)].into_iter().flatten().collect();
            let _: () = msg_send![&*window, center];
            let _: () = msg_send![&*window, makeKeyAndOrderFront: null_mut::<AnyObject>()];
            Some(Native { window, web, controller, button, bridge, monitors })
        }
    }

    /// Run a script in the page, ignoring its result. Skipped unless the page
    /// showing is still on the launch origin.
    pub(super) fn run(&self, script: &str) {
        if !self.on_origin() {
            return;
        }
        let source = NSString::from_str(script);
        let done = RcBlock::new(|_result: *mut AnyObject, _error: *mut AnyObject| {});
        unsafe {
            let _: () = msg_send![&*self.web, evaluateJavaScript: &*source, completionHandler: &*done];
        }
    }

    fn on_origin(&self) -> bool {
        let current = unsafe {
            let url: *mut AnyObject = msg_send![&*self.web, URL];
            match url.as_ref() {
                Some(url) => {
                    let address: *mut AnyObject = msg_send![url, absoluteString];
                    text(address)
                }
                None => None,
            }
        };
        current.and_then(|url| Origin::of(&url)).as_ref() == Some(&self.bridge.ivars().origin)
    }

    pub(super) fn height(&self) -> f64 {
        let frame: NSRect = unsafe { msg_send![&*self.web, frame] };
        frame.size.height
    }

    pub(super) fn set_confirm_close(&self, on: bool) {
        self.bridge.ivars().confirm_close.set(on);
    }

    pub(super) fn set_main_button(&self, button: &MainButton) {
        unsafe {
            let content: Option<Retained<AnyObject>> = msg_send![&*self.window, contentView];
            let Some(content) = content else { return };
            let bounds: NSRect = msg_send![&*content, bounds];
            let bar = if button.visible { BAR } else { 0. };
            let web = NSRect {
                origin: NSPoint::new(0., bar),
                size: NSSize::new(bounds.size.width, (bounds.size.height - bar).max(0.)),
            };
            let _: () = msg_send![&*self.web, setFrame: web];
            let strip = NSRect {
                origin: NSPoint::new(12., 9.),
                size: NSSize::new((bounds.size.width - 24.).max(0.), 34.),
            };
            let _: () = msg_send![&*self.button, setFrame: strip];
            let _: () = msg_send![&*self.button, setTitle: &*NSString::from_str(&button.text)];
            let _: () = msg_send![&*self.button, setEnabled: Bool::new(button.active && !button.progress)];
            if let Some(rgb) = button.color {
                let supported: Bool = msg_send![&*self.button, respondsToSelector: sel!(setBezelColor:)];
                if supported.as_bool() {
                    let _: () = msg_send![&*self.button, setBezelColor: &*srgb(rgb)];
                }
            }
            let _: () = msg_send![&*self.button, setHidden: Bool::new(!button.visible)];
        }
    }

    /// Show the page's popup as a sheet. False if one is already showing or
    /// the window has closed.
    pub(super) fn popup(&self, title: &str, popup: &Popup) -> bool {
        unsafe {
            let visible: Bool = msg_send![&*self.window, isVisible];
            if !visible.as_bool() || has_sheet(&self.window) {
                return false;
            }
            let alert: Retained<AnyObject> = msg_send![class!(NSAlert), new];
            let _: () = msg_send![&*alert, setMessageText: &*NSString::from_str(title)];
            let _: () = msg_send![&*alert, setInformativeText: &*NSString::from_str(&popup.message)];
            for button in &popup.buttons {
                let item: Option<Retained<AnyObject>> = msg_send![&*alert, addButtonWithTitle: &*NSString::from_str(&button.label)];
                if let Some(item) = item.filter(|_| button.destructive) {
                    let supported: Bool = msg_send![&*item, respondsToSelector: sel!(setHasDestructiveAction:)];
                    if supported.as_bool() {
                        let _: () = msg_send![&*item, setHasDestructiveAction: Bool::YES];
                    }
                }
            }
            let ids: Vec<String> = popup.buttons.iter().map(|b| b.id.clone()).collect();
            let tx = self.bridge.ivars().tx.clone();
            let done = RcBlock::new(move |response: isize| {
                let id = usize::try_from(response - FIRST_BUTTON).ok().and_then(|ix| ids.get(ix)).cloned();
                let _ = tx.try_send(Event::Popup(id));
            });
            let _: () = msg_send![&*alert, beginSheetModalForWindow: &*self.window, completionHandler: &*done];
            true
        }
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        let nil = null_mut::<AnyObject>();
        unsafe {
            for monitor in self.monitors.drain(..) {
                let _: () = msg_send![class!(NSEvent), removeMonitor: &*monitor];
            }
            // Silence the page first: no message, navigation or window
            // callback can reach the channel after this point.
            let handler = NSString::from_str(HANDLER);
            let _: () = msg_send![&*self.controller, removeScriptMessageHandlerForName: &*handler];
            let _: () = msg_send![&*self.controller, removeAllUserScripts];
            let _: () = msg_send![&*self.web, setNavigationDelegate: nil];
            let _: () = msg_send![&*self.web, setUIDelegate: nil];
            let _: () = msg_send![&*self.web, stopLoading];
            let _: () = msg_send![&*self.button, setTarget: nil];
            let _: () = msg_send![&*self.window, setDelegate: nil];
            let sheet: Option<Retained<AnyObject>> = msg_send![&*self.window, attachedSheet];
            if let Some(sheet) = sheet {
                let _: () = msg_send![&*self.window, endSheet: &*sheet];
            }
            let _: () = msg_send![&*self.web, removeFromSuperview];
            // `close`, not `performClose:`: no confirmation, and with the
            // delegate gone no windowWillClose: report either.
            let _: () = msg_send![&*self.window, close];
        }
    }
}

fn srgb(rgb: u32) -> Retained<AnyObject> {
    let channel = |shift: u32| ((rgb >> shift) & 0xff) as f64 / 255.;
    unsafe { msg_send![class!(NSColor), colorWithSRGBRed: channel(16), green: channel(8), blue: channel(0), alpha: 1_f64] }
}

/// The text of an object known to be an NSString, or nil.
unsafe fn text(object: *mut AnyObject) -> Option<String> {
    let object = unsafe { object.as_ref() }?;
    let raw: *const c_char = unsafe { msg_send![object, UTF8String] };
    (!raw.is_null()).then(|| unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned())
}

/// The URL, the target (`Some(true)` main frame, `Some(false)` subframe,
/// `None` new window) and whether a click started it.
unsafe fn action_target(action: *mut AnyObject) -> (String, Option<bool>, bool) {
    // Without an action there is nothing to allow: an empty URL is cancelled.
    let Some(action) = (unsafe { action.as_ref() }) else { return (String::new(), Some(true), false) };
    unsafe {
        let request: *mut AnyObject = msg_send![action, request];
        let url: *mut AnyObject = match request.as_ref() {
            Some(request) => msg_send![request, URL],
            None => null_mut(),
        };
        let address: *mut AnyObject = match url.as_ref() {
            Some(url) => msg_send![url, absoluteString],
            None => null_mut(),
        };
        let frame: *mut AnyObject = msg_send![action, targetFrame];
        let target = frame.as_ref().map(|frame| {
            let main: Bool = msg_send![frame, isMainFrame];
            main.as_bool()
        });
        // WKNavigationTypeLinkActivated.
        let kind: isize = msg_send![action, navigationType];
        (text(address).unwrap_or_default(), target, kind == 0)
    }
}

/// A string posted by the main frame while it is on the launch origin.
unsafe fn script_body(message: *mut AnyObject, origin: &Origin) -> Option<String> {
    unsafe {
        let message = message.as_ref()?;
        let frame: *mut AnyObject = msg_send![message, frameInfo];
        let frame = frame.as_ref()?;
        let main: Bool = msg_send![frame, isMainFrame];
        if !main.as_bool() {
            return None;
        }
        let security: *mut AnyObject = msg_send![frame, securityOrigin];
        let security = security.as_ref()?;
        let protocol: *mut AnyObject = msg_send![security, protocol];
        let host: *mut AnyObject = msg_send![security, host];
        let port: isize = msg_send![security, port];
        if !origin.matches(&text(protocol)?, &text(host)?, port) {
            return None;
        }
        let body: *mut AnyObject = msg_send![message, body];
        let body = body.as_ref()?;
        let string: Bool = msg_send![body, isKindOfClass: class!(NSString)];
        if !string.as_bool() {
            return None;
        }
        text(body as *const AnyObject as *mut AnyObject)
    }
}

fn has_sheet(window: &AnyObject) -> bool {
    let sheet: *mut AnyObject = unsafe { msg_send![window, attachedSheet] };
    !sheet.is_null()
}

/// The page asked to confirm closing: ask, then close for real.
unsafe fn confirm_close(window: *mut AnyObject) {
    unsafe {
        let Some(window) = Retained::retain(window) else { return };
        let alert: Retained<AnyObject> = msg_send![class!(NSAlert), new];
        let _: () = msg_send![&*alert, setMessageText: &*NSString::from_str("Close this Mini App?")];
        let _: () = msg_send![&*alert, setInformativeText: &*NSString::from_str("Changes you made may not be saved.")];
        let _: Option<Retained<AnyObject>> = msg_send![&*alert, addButtonWithTitle: &*NSString::from_str("Close")];
        let _: Option<Retained<AnyObject>> = msg_send![&*alert, addButtonWithTitle: &*NSString::from_str("Cancel")];
        let target = window.clone();
        let done = RcBlock::new(move |response: isize| {
            // Only an explicit Close. If Hotline closed the window first, Drop
            // ended this sheet with another response and nothing happens.
            if response == FIRST_BUTTON {
                // Skips windowShouldClose: and still reports windowWillClose:.
                let _: () = msg_send![&*target, close];
            }
        });
        let _: () = msg_send![&*alert, beginSheetModalForWindow: &*window, completionHandler: &*done];
    }
}

/// `NSEventMaskKeyDown`.
const KEY_MASK: u64 = 1 << 10;
/// `NSEventMask` for left, right and other mouse down and scroll wheel.
const POINTER_MASK: u64 = 1 << 1 | 1 << 3 | 1 << 25 | 1 << 22;
/// At most one activity report this often, however fast input arrives.
const ACTIVITY_EVERY: Duration = Duration::from_secs(1);

/// Whether input at `now` should be reported, given the last report.
fn activity_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= ACTIVITY_EVERY)
}

/// Reports the person's own keys, clicks and scrolling in the Mini App
/// window or its sheets. Events only AppKit delivers count: nothing a page
/// scripts or posts over the bridge reaches these monitors.
#[derive(Clone)]
struct Input {
    tx: async_channel::Sender<Event>,
    last: Rc<Cell<Option<Instant>>>,
}

impl Input {
    fn report(&self) {
        let now = Instant::now();
        if activity_due(self.last.get(), now) {
            self.last.set(Some(now));
            let _ = self.tx.try_send(Event::Activity);
        }
    }
}

/// Standard editing and closing shortcuts for the web view and its sheets.
/// Hotline's menu would otherwise send them to the main window (⌘W would
/// hide it). Every key press there also counts as activity.
unsafe fn key_monitor(window: &AnyObject, input: Input) -> Option<Retained<AnyObject>> {
    let target = window as *const AnyObject as usize;
    let block = RcBlock::new(move |event: *mut AnyObject| -> *mut AnyObject {
        let Some((source, sheet)) = (unsafe { event_window(event, target) }) else { return event };
        input.report();
        if unsafe { shortcut(event, source, sheet) } { null_mut() } else { event }
    });
    unsafe { msg_send![class!(NSEvent), addLocalMonitorForEventsMatchingMask: KEY_MASK, handler: &*block] }
}

/// Clicks and scrolling in the Mini App window or its sheets, passed on
/// unchanged after counting as activity.
unsafe fn pointer_monitor(window: &AnyObject, input: Input) -> Option<Retained<AnyObject>> {
    let target = window as *const AnyObject as usize;
    let block = RcBlock::new(move |event: *mut AnyObject| -> *mut AnyObject {
        if unsafe { event_window(event, target) }.is_some() {
            input.report();
        }
        event
    });
    unsafe { msg_send![class!(NSEvent), addLocalMonitorForEventsMatchingMask: POINTER_MASK, handler: &*block] }
}

/// The window an event belongs to, if it is the Mini App window (`false`)
/// or a popup or confirmation sheet on it (`true`).
unsafe fn event_window(event: *mut AnyObject, window: usize) -> Option<(*mut AnyObject, bool)> {
    unsafe {
        let event = event.as_ref()?;
        let source: *mut AnyObject = msg_send![event, window];
        let source_ref = source.as_ref()?;
        let main = source as usize == window;
        let sheet = !main && {
            let parent: *mut AnyObject = msg_send![source_ref, sheetParent];
            parent as usize == window
        };
        (main || sheet).then_some((source, sheet))
    }
}

#[derive(Debug, PartialEq)]
enum Shortcut {
    Close,
    Send(&'static str),
    Pass,
}

/// What a ⌘ key does in the Mini App window. ⌘W never reaches Hotline's menu.
fn shortcut_for(key: &str, flags: usize) -> Shortcut {
    const SHIFT: usize = 1 << 17;
    const CONTROL: usize = 1 << 18;
    const OPTION: usize = 1 << 19;
    const COMMAND: usize = 1 << 20;
    if flags & COMMAND == 0 || flags & (CONTROL | OPTION) != 0 {
        return Shortcut::Pass;
    }
    match (key.to_lowercase().as_str(), flags & SHIFT != 0) {
        ("w", false) => Shortcut::Close,
        ("c", false) => Shortcut::Send("copy:"),
        ("x", false) => Shortcut::Send("cut:"),
        ("v", false) => Shortcut::Send("paste:"),
        ("a", false) => Shortcut::Send("selectAll:"),
        ("z", false) => Shortcut::Send("undo:"),
        ("z", true) => Shortcut::Send("redo:"),
        _ => Shortcut::Pass,
    }
}

/// A key down in `source`, the Mini App window or (`sheet`) a sheet on it.
unsafe fn shortcut(event: *mut AnyObject, source: *mut AnyObject, sheet: bool) -> bool {
    unsafe {
        let Some(event) = event.as_ref() else { return false };
        let Some(source) = source.as_ref() else { return false };
        let flags: usize = msg_send![event, modifierFlags];
        let keys: *mut AnyObject = msg_send![event, charactersIgnoringModifiers];
        let Some(key) = text(keys) else { return false };
        let action: Sel = match shortcut_for(&key, flags) {
            Shortcut::Pass => return false,
            // Under a sheet, swallowed: the sheet's buttons decide.
            Shortcut::Close if sheet => return true,
            Shortcut::Close => {
                // Goes through windowShouldClose:, so a requested confirmation shows.
                let _: () = msg_send![source, performClose: null_mut::<AnyObject>()];
                return true;
            }
            Shortcut::Send("copy:") => sel!(copy:),
            Shortcut::Send("cut:") => sel!(cut:),
            Shortcut::Send("paste:") => sel!(paste:),
            Shortcut::Send("selectAll:") => sel!(selectAll:),
            Shortcut::Send("undo:") => sel!(undo:),
            Shortcut::Send("redo:") => sel!(redo:),
            Shortcut::Send(_) => return false,
        };
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let nil = null_mut::<AnyObject>();
        let handled: Bool = msg_send![app, sendAction: action, to: nil, from: nil];
        handled.as_bool()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch() -> Origin {
        Origin::of("https://App.Example.org/start?x=1#tgWebAppData=secret").unwrap()
    }

    #[test]
    fn origin_is_exact_https_scheme_host_and_port() {
        let origin = launch();
        assert_eq!((origin.host.as_str(), origin.port, origin.serialized.as_str()), ("app.example.org", 443, "https://app.example.org"));
        assert_eq!(Origin::of("https://app.example.org:443/x"), Some(origin.clone()));
        assert_ne!(Origin::of("https://app.example.org:8443/"), Some(origin.clone()));
        assert_eq!(Origin::of("https://app.example.org:8443/").unwrap().serialized, "https://app.example.org:8443");
        for raw in ["http://app.example.org/", "https://u:p@app.example.org/", "about:blank", "data:text/html,x", "file:///x", "tg://x", "bad"] {
            assert_eq!(Origin::of(raw), None, "{raw}");
        }
        // WKSecurityOrigin reports the default port as 0.
        assert!(origin.matches("https", "app.example.org", 0));
        assert!(origin.matches("https", "APP.example.org", 443));
        assert!(!origin.matches("http", "app.example.org", 0));
        assert!(!origin.matches("https", "app.example.org", 8443));
        assert!(!origin.matches("https", "evil.example.org", 0));
        assert!(!origin.matches("https", "app.example.org.evil.test", 0));
        assert!(!origin.matches("", "", 0));
        let v6 = Origin::of("https://[::1]:9000/").unwrap();
        assert!(v6.matches("https", "::1", 9000) && v6.matches("https", "[::1]", 9000));
    }

    #[test]
    fn main_frame_never_leaves_the_launch_origin() {
        let origin = launch();
        let main = |url: &str, link: bool| navigation(url, Some(true), link, &origin);
        assert_eq!(main("https://app.example.org/next#tgWebAppData=x", false), Nav::Allow);
        assert_eq!(main("https://app.example.org:443/again", true), Nav::Allow);
        // Redirects and scripted navigation to anywhere else are stopped...
        for url in ["https://other.example.org/", "https://app.example.org:8443/", "https://evil.test/?app.example.org"] {
            assert_eq!(main(url, false), Nav::Cancel, "{url}");
        }
        // ...and a click leaves the web view for Hotline to handle.
        assert_eq!(main("https://other.example.org/", true), Nav::External("https://other.example.org/".into()));
        assert_eq!(main("tg://resolve?domain=x", true), Nav::External("tg://resolve?domain=x".into()));
        for url in [
            "http://app.example.org/",
            "https://u:p@app.example.org/",
            "file:///etc/hosts",
            "javascript:alert(1)",
            "data:text/html,hi",
            "blob:https://app.example.org/1",
            "about:blank",
            "",
        ] {
            assert_eq!(main(url, true), Nav::Cancel, "{url}");
            assert_eq!(main(url, false), Nav::Cancel, "{url}");
        }
    }

    #[test]
    fn new_windows_always_open_outside() {
        let origin = launch();
        let new = |url: &str| navigation(url, None, false, &origin);
        assert_eq!(new("https://app.example.org/same"), Nav::External("https://app.example.org/same".into()));
        assert_eq!(new("https://other.example.org/"), Nav::External("https://other.example.org/".into()));
        assert_eq!(new("javascript:alert(1)"), Nav::Cancel);
        assert_eq!(new("http://other.example.org/"), Nav::Cancel);
    }

    #[test]
    fn frames_load_only_https_or_blank_documents() {
        let origin = launch();
        let frame = |url: &str| navigation(url, Some(false), true, &origin);
        assert_eq!(frame("https://cdn.example.net/embed"), Nav::Allow);
        assert_eq!(frame("about:blank"), Nav::Allow);
        assert_eq!(frame("about:srcdoc"), Nav::Allow);
        for url in ["http://cdn.example.net/", "file:///tmp/x", "data:text/html,x", "javascript:void(0)", "tg://x"] {
            assert_eq!(frame(url), Nav::Cancel, "{url}");
        }
    }

    #[test]
    fn bridge_is_injected_only_on_the_launch_origin() {
        let source = bridge_source(&launch());
        assert!(source.starts_with(r#"if (window.location.origin === "https://app.example.org") (function () {"#), "{source}");
        assert!(source.ends_with(BRIDGE_SCRIPT));
        // A quote in the host can't break out of the comparison.
        let odd = Origin { host: "x".into(), port: 443, serialized: "https://x\"); alert(1); (\"".into() };
        assert!(bridge_source(&odd).starts_with(r#"if (window.location.origin === "https://x\"); alert(1); (\"") "#));
    }

    #[test]
    fn only_appkit_input_is_watched_and_reports_are_throttled() {
        // Keys, mouse downs and scrolling only: no moves, drags or key ups.
        assert_eq!(KEY_MASK, 1 << 10);
        for kind in [1, 3, 22, 25] {
            assert_ne!(POINTER_MASK & 1 << kind, 0, "{kind}");
        }
        for kind in [2, 4, 5, 6, 10, 11, 12] {
            assert_eq!(POINTER_MASK & 1 << kind, 0, "{kind}");
        }
        let start = Instant::now();
        assert!(activity_due(None, start));
        assert!(!activity_due(Some(start), start));
        assert!(!activity_due(Some(start), start + Duration::from_millis(999)));
        assert!(activity_due(Some(start), start + ACTIVITY_EVERY));
        // A clock that appears to run backwards never floods reports.
        assert!(!activity_due(Some(start + ACTIVITY_EVERY), start));
    }

    #[test]
    fn input_reports_reach_the_channel_at_most_once_a_second() {
        let (tx, rx) = async_channel::unbounded();
        let input = Input { tx, last: Rc::new(Cell::new(None)) };
        let other = input.clone();
        input.report();
        other.report();
        input.report();
        assert!(matches!(rx.try_recv(), Ok(Event::Activity)));
        assert!(rx.try_recv().is_err());
        // Shared between the key and pointer monitors.
        other.last.set(Some(Instant::now() - ACTIVITY_EVERY));
        input.report();
        assert!(matches!(rx.try_recv(), Ok(Event::Activity)));
    }

    #[test]
    fn command_w_closes_only_the_mini_app_and_editing_keys_stay_in_it() {
        const COMMAND: usize = 1 << 20;
        const SHIFT: usize = 1 << 17;
        assert_eq!(shortcut_for("w", COMMAND), Shortcut::Close);
        assert_eq!(shortcut_for("W", COMMAND), Shortcut::Close);
        assert_eq!(shortcut_for("w", 0), Shortcut::Pass);
        assert_eq!(shortcut_for("w", COMMAND | SHIFT), Shortcut::Pass);
        assert_eq!(shortcut_for("w", COMMAND | 1 << 19), Shortcut::Pass);
        assert_eq!(shortcut_for("v", COMMAND), Shortcut::Send("paste:"));
        assert_eq!(shortcut_for("Z", COMMAND | SHIFT), Shortcut::Send("redo:"));
        assert_eq!(shortcut_for("q", COMMAND), Shortcut::Pass);
    }
}
