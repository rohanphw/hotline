//! File selection and drops share a confirmation step. Keep the chat draft
//! untouched until the user accepts the selection.
use super::*;
use crate::theme::px;
use gpui::{AnyElement, FontWeight, MouseButton, MouseDownEvent, ObjectFit, img};
use widgets::{ic, icon, icon_button, primary_button, tab_button};

mod edits;

#[derive(Clone, Debug, PartialEq)]
struct File {
    path: PathBuf,
    bytes: u64,
    modified: Option<std::time::SystemTime>,
}

impl File {
    fn read(path: PathBuf) -> Option<Self> {
        let meta = path.metadata().ok()?;
        meta.is_file().then(|| Self {
            path,
            bytes: meta.len(),
            modified: meta.modified().ok(),
        })
    }

    fn kind(&self) -> AttachmentKind {
        attachment_kind(&self.path)
    }

    /// Still the same file on disk as when it was chosen.
    fn unchanged(&self) -> bool {
        File::read(self.path.clone()).as_ref() == Some(self)
    }
}

/// One entry of the selection: the file as chosen, how it is changed before
/// sending, and its own sending options.
struct Item {
    /// Tells this entry apart through reordering, removal and replacement.
    key: u64,
    /// As chosen; never written to. Edits always start again from here.
    file: File,
    picture: edits::Picture,
    /// The edited copy sent in place of `file`, once written.
    edited: Option<File>,
    /// An edited copy is being written; sending waits for it.
    pending: Option<u64>,
    options: edits::Options,
}

impl Item {
    fn new(file: File) -> Self {
        Self {
            key: next_id(),
            file,
            picture: edits::Picture::default(),
            edited: None,
            pending: None,
            options: edits::Options::default(),
        }
    }

    /// What goes to Telegram.
    fn sent(&self) -> &File {
        self.edited.as_ref().unwrap_or(&self.file)
    }

    fn kind(&self) -> AttachmentKind {
        self.file.kind()
    }

    /// Every file this entry reads is as it was.
    fn unchanged(&self) -> bool {
        self.file.unchanged()
            && self.edited.as_ref().is_none_or(File::unchanged)
            && self.options.cover.as_ref().is_none_or(File::unchanged)
    }
}

/// Telegram's limits for one album.
const ALBUM_MIN: usize = 2;
const ALBUM_MAX: usize = 10;

/// Which files of the selection one request carries.
type Files = std::ops::Range<usize>;

fn next_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Files written here for pasted images. They are deleted when this is
/// dropped, so a cancelled or replaced selection leaves nothing behind.
#[derive(Default)]
struct Temp(Vec<PathBuf>);

impl Temp {
    /// These files were handed to TDLib, which may read them again when it
    /// retries an upload: they stay until `sweep_pasted` finds them old.
    fn keep_sent<'a>(&mut self, sent: impl IntoIterator<Item = &'a File>) {
        let sent: Vec<&File> = sent.into_iter().collect();
        self.0.retain(|path| !sent.iter().any(|file| file.path == *path));
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        for path in &self.0 {
            std::fs::remove_file(path).ok();
            // Edited pictures sit in a folder of their own: remove it too
            // (only ever when empty).
            if let Some(folder) = path.parent()
                && folder.file_name().is_some_and(|name| name.to_string_lossy().starts_with(PASTED_PREFIX))
            {
                std::fs::remove_dir(folder).ok();
            }
        }
    }
}

const PASTED_PREFIX: &str = "pasted-";

fn image_extension(format: gpui::ImageFormat) -> Option<&'static str> {
    use gpui::ImageFormat;
    Some(match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Tiff => "tiff",
        _ => return None,
    })
}

/// Write pasted images (extension, bytes) to files of their own. If any
/// cannot be written, none are left behind.
fn save_images(directory: &std::path::Path, images: &[(&str, &[u8])]) -> std::io::Result<Temp> {
    use std::{io::Write, sync::atomic::{AtomicU64, Ordering}};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(directory)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut temp = Temp::default();
    for (extension, bytes) in images {
        let name = format!(
            "{PASTED_PREFIX}{stamp}-{}-{}.{extension}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = directory.join(name);
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
        temp.0.push(path);
        file.write_all(bytes)?;
    }
    Ok(temp)
}

/// Delete pasted images sent more than `days` ago: TDLib is done with them.
fn sweep_pasted(directory: &std::path::Path, days: u64) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    let limit = Duration::from_secs(days * 86_400);
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > limit);
        if old && entry.file_name().to_string_lossy().starts_with(PASTED_PREFIX) {
            // Edited pictures are folders of one file, named alike.
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                std::fs::remove_dir_all(entry.path()).ok();
            } else {
                std::fs::remove_file(entry.path()).ok();
            }
        }
    }
}

pub(super) struct Preview {
    /// Tells this selection from a later one when a send is answered.
    id: u64,
    chat: i64,
    epoch: u64,
    topic: Option<i32>,
    reply: Option<i64>,
    quote: Option<Value>,
    files: Vec<Item>,
    temp: Temp,
    /// Send everything as plain documents, media included.
    as_files: bool,
    /// Group neighbouring photos and videos into albums.
    album: bool,
    /// Show the caption above the media rather than below.
    caption_above: bool,
    /// A secret chat: no spoilers or video covers there.
    secret: bool,
    /// One picture open for editing, in place of the list.
    editor: Option<edits::Editor>,
    /// Requests are out; wait for their answers before sending again.
    pub(super) sending: bool,
}

impl Preview {
    #[allow(clippy::too_many_arguments)]
    fn new(
        chat: i64,
        epoch: u64,
        topic: Option<i32>,
        reply: Option<i64>,
        quote: Option<Value>,
        files: Vec<File>,
        temp: Temp,
        secret: bool,
    ) -> Self {
        Self {
            id: next_id(),
            chat,
            epoch,
            topic,
            reply,
            quote,
            files: files.into_iter().map(Item::new).collect(),
            temp,
            as_files: false,
            album: true,
            caption_above: false,
            secret,
            editor: None,
            sending: false,
        }
    }

    pub(super) fn id(&self) -> u64 {
        self.id
    }

    fn append_files(&mut self, files: Vec<File>, mut temp: Temp) {
        if self.sending {
            return;
        }
        self.files.extend(files.into_iter().map(Item::new));
        self.temp.0.append(&mut temp.0);
    }

    /// The selection can change: nothing is on its way.
    fn idle(&self) -> bool {
        !self.sending
    }

    /// Edited pictures are still being written.
    fn preparing(&self) -> bool {
        self.files.iter().any(|item| item.pending.is_some())
    }

    fn position(&self, key: u64) -> Option<usize> {
        self.files.iter().position(|item| item.key == key)
    }

    /// Move an entry one place up (`-1`) or down (`1`). The caption and the
    /// reply follow whatever ends up first.
    fn shift(&mut self, key: u64, by: isize) -> bool {
        let Some(from) = self.position(key) else { return false };
        let Some(to) = from.checked_add_signed(by).filter(|to| *to < self.files.len()) else { return false };
        if !self.idle() {
            return false;
        }
        self.files.swap(from, to);
        true
    }

    fn remove(&mut self, key: u64) -> bool {
        match self.position(key) {
            Some(ix) if self.idle() && self.files.len() > 1 => {
                self.files.remove(ix);
                true
            }
            _ => false,
        }
    }

    /// Put another file in an entry's place, starting it afresh.
    fn replace(&mut self, key: u64, file: File) -> bool {
        match self.position(key) {
            Some(ix) if self.idle() => {
                self.files[ix] = Item::new(file);
                true
            }
            _ => false,
        }
    }

    /// Show `photo` before the entry's video plays.
    fn set_cover(&mut self, key: u64, photo: File) -> bool {
        match self.position(key) {
            Some(ix) if self.idle() && self.can_cover(&self.files[ix]) && photo.kind() == AttachmentKind::Photo => {
                self.files[ix].options.cover = Some(photo);
                true
            }
            _ => false,
        }
    }

    /// Spoilers hide photos, videos and GIFs sent as media.
    fn can_spoiler(&self, item: &Item) -> bool {
        !self.as_files && !self.secret && matches!(item.kind(), AttachmentKind::Photo | AttachmentKind::Video | AttachmentKind::Animation)
    }

    fn can_cover(&self, item: &Item) -> bool {
        !self.as_files && !self.secret && item.kind() == AttachmentKind::Video
    }

    /// Some caption would be shown with media, above or below it.
    fn can_place_caption(&self) -> bool {
        !self.as_files
            && self
                .files
                .iter()
                .any(|item| matches!(item.kind(), AttachmentKind::Photo | AttachmentKind::Video | AttachmentKind::Animation))
    }


    pub(super) fn matches(&self, store: &Store, reply: Option<i64>, quote: Option<&Value>) -> bool {
        store.auth == Auth::Ready
            && self.reply == reply
            && self.quote.as_ref() == quote
            && store.open.as_ref().is_some_and(|o| {
                !o.topic_list
                    && o.chat_id == self.chat
                    && o.epoch == self.epoch
                    && o.thread.as_ref().map(|t| t.topic) == self.topic
            })
    }

    fn files_unchanged(&self) -> bool {
        self.files.iter().all(Item::unchanged)
    }

    /// Something here would go as media unless sent as files.
    fn has_media(&self) -> bool {
        self.files.iter().any(|file| file.kind() != AttachmentKind::Document)
    }

    /// Two photos or videos in a row: enough for an album.
    fn can_album(&self) -> bool {
        !self.as_files && self.files.windows(ALBUM_MIN).any(|pair| pair.iter().all(|file| file.kind().albumable()))
    }

    /// The selection in order, split into what each request carries: runs of
    /// photos and videos as albums of up to ten, everything else on its own.
    fn groups(&self) -> Vec<Files> {
        let grouping = self.album && !self.as_files;
        let mut groups: Vec<Files> = Vec::new();
        for (ix, file) in self.files.iter().enumerate() {
            let joins = grouping && file.kind().albumable();
            let room = groups
                .last()
                .is_some_and(|last| last.len() < ALBUM_MAX && self.files[last.start].kind().albumable());
            if joins
                && room
                && let Some(last) = groups.last_mut()
            {
                last.end = ix + 1;
            } else {
                groups.push(ix..ix + 1);
            }
        }
        groups
    }

    /// The edited copy if there is one, with the entry's own options.
    fn content(&self, item: &Item, caption: Value) -> Value {
        let path = &item.sent().path;
        if self.as_files {
            return document_content(path, caption);
        }
        let mut content = attachment_content(path, caption);
        // Secret chats take neither spoilers nor covers: never ask.
        let none = edits::Options::default();
        let options = if self.secret { &none } else { &item.options };
        edits::decorate(&mut content, options, self.caption_above);
        content
    }

    /// One request per group, with the files it carries. The caption goes on
    /// the first file and the reply on the first request; all keep the topic.
    fn batches(&self, mut caption: Value) -> Vec<(Files, Value)> {
        self.groups()
            .into_iter()
            .map(|files| {
                let mut contents: Vec<Value> = self.files[files.clone()]
                    .iter()
                    .map(|file| {
                        let text = std::mem::replace(&mut caption, json!({"@type":"formattedText","text":""}));
                        self.content(file, text)
                    })
                    .collect();
                let mut request = if contents.len() >= ALBUM_MIN {
                    json!({"@type":"sendMessageAlbum", "chat_id":self.chat, "input_message_contents":contents})
                } else {
                    json!({"@type":"sendMessage", "chat_id":self.chat, "input_message_content":contents.remove(0)})
                };
                if files.start == 0
                    && let Some(reply) = self.reply
                {
                    request["reply_to"] = reply_target(reply, self.quote.as_ref());
                }
                if let Some(topic) = self.topic {
                    convo::logic::decorate_thread_send(&mut request, i64::from(topic), topic);
                }
                (files, request)
            })
            .collect()
    }

    #[cfg(test)]
    fn requests(&self, caption: Value) -> Vec<Value> {
        self.batches(caption).into_iter().map(|(_, request)| request).collect()
    }

    /// Keep only the files whose requests failed, ready to be sent again.
    /// Returns whether the first request (with the caption and the reply) went
    /// through; a retry then carries neither.
    fn keep_failed(&mut self, failed: &[Files]) -> bool {
        let first_sent = !failed.iter().any(|files| files.start == 0);
        let mut ix = 0;
        self.files.retain(|_| {
            ix += 1;
            failed.iter().any(|files| files.contains(&(ix - 1)))
        });
        if first_sent {
            self.reply = None;
            self.quote = None;
        }
        self.sending = false;
        first_sent
    }
}

/// What `view_once` needs to know about a selection.
impl Preview {
    pub(super) fn chat_id(&self) -> i64 {
        self.chat
    }

    /// One photo or video, sent as media.
    pub(super) fn single_media(&self) -> bool {
        !self.as_files
            && matches!(self.files.as_slice(), [file] if matches!(file.kind(), AttachmentKind::Photo | AttachmentKind::Video))
    }
}

/// A labelled checkbox for one of the sending options.
pub(super) fn option_row(id: &'static str, label: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .map(tab_button)
        .flex_none()
        .flex()
        .items_center()
        .gap(px(10.))
        .cursor_pointer()
        .child(
            div()
                .flex_none()
                .size(px(18.))
                .rounded(px(5.))
                .border_1()
                .border_color(if on { theme::accent() } else { theme::text_dim() })
                .flex()
                .items_center()
                .justify_center()
                .when(on, |mark| mark.bg(theme::accent()).child(icon(ic::CHECK, 12., theme::hex(0xffffff)))),
        )
        .child(div().text_size(px(13.)).child(label))
}

impl Hotline {
    pub(super) fn accepts_files(&self) -> bool {
        self.editing.is_none()
            && !self.recorder_busy()
            && self.store.open.as_ref().is_some_and(|open| {
                open.thread.as_ref().is_none_or(|t| t.topic != 0)
                    && !open.topic_list
                    && self
                        .store
                        .chats
                        .get(&open.chat_id)
                        .is_some_and(|chat| self.bottom_bar(chat) == convo::BottomBar::Composer)
            })
    }

    /// Files pasted in the caption join the existing selection.
    pub(super) fn paste_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let appending = self.attachments.is_some() && self.caption.focus_handle(cx).is_focused(window);
        if self.app_lock.locked || (!appending && !self.composer.focus_handle(cx).is_focused(window)) {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else { return };
        if appending {
            if self.attachments.as_ref().is_some_and(|p| p.sending) {
                return;
            }
        } else if self.navigation_blocked() || !self.accepts_files() {
            // No attachments here (editing a message, say): paste as before.
            self.composer.update(cx, |input, cx| input.paste_item(&item, window, cx));
            return;
        }
        let mut paths = Vec::new();
        let mut images = Vec::new();
        for entry in item.entries() {
            match entry {
                gpui::ClipboardEntry::ExternalPaths(external) => paths.extend(external.paths().iter().cloned()),
                gpui::ClipboardEntry::Image(image) => {
                    if let Some(extension) = image_extension(image.format) {
                        images.push((extension, image.bytes.as_slice()));
                    }
                }
                _ => {}
            }
        }
        if !paths.is_empty() {
            return self.preview_files(paths, Temp::default(), appending, cx);
        }
        if images.is_empty() {
            return self.show_notice("This kind of image can't be pasted.", cx);
        }
        let directory = self.recorder.directory.join("pasted");
        sweep_pasted(&directory, 7);
        match save_images(&directory, &images) {
            Ok(temp) => self.preview_files(temp.0.clone(), temp, appending, cx),
            Err(_) => self.show_notice("Could not prepare the pasted image.", cx),
        }
    }

    pub(super) fn preview_attachments(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.preview_files(paths, Temp::default(), false, cx);
    }

    /// `temp` lists the files among `paths` that were written for this
    /// selection; they go with it unless it is sent.
    fn preview_files(&mut self, paths: Vec<PathBuf>, temp: Temp, appending: bool, cx: &mut Context<Self>) {
        if paths.is_empty() || (!appending && self.navigation_blocked()) || !self.accepts_files() {
            return;
        }
        let Some(files) = paths.into_iter().map(File::read).collect::<Option<Vec<_>>>() else {
            self.show_notice("Select regular files that are available on this Mac.", cx);
            return;
        };
        if appending {
            if let Some(preview) = &mut self.attachments
                && preview.matches(&self.store, self.reply_to, self.reply_quote.as_ref())
            {
                preview.append_files(files, temp);
                cx.notify();
            }
            return;
        }
        let Some(open) = &self.store.open else { return };
        let secret = self
            .store
            .chats
            .get(&open.chat_id)
            .is_some_and(|chat| matches!(chat.kind, crate::store::ChatKind::Secret { .. }));
        self.attachments = Some(Preview::new(
            open.chat_id,
            open.epoch,
            open.thread.as_ref().map(|t| t.topic),
            self.reply_to,
            self.reply_quote.clone(),
            files,
            temp,
            secret,
        ));
        let draft = self.composer.read(cx).rich_text();
        self.caption.update(cx, |input, cx| input.set_draft(draft, cx));
        cx.notify();
    }

    pub(super) fn cancel_attachments(&mut self, cx: &mut Context<Self>) {
        if self.attachments.take().is_some() {
            self.caption.update(cx, |input, cx| input.clear(cx));
            cx.notify();
        }
    }

    /// Escape and clicks outside: leave the picture editor if it is open,
    /// otherwise close the whole selection.
    pub(super) fn dismiss_attachments(&mut self, cx: &mut Context<Self>) {
        if !self.close_editor(cx) {
            self.cancel_attachments(cx);
        }
    }

    pub(super) fn confirm_attachments(&mut self, cx: &mut Context<Self>) {
        self.send_attachments(schedule::Delivery::now(), cx);
    }

    pub(super) fn send_attachments(&mut self, delivery: schedule::Delivery, cx: &mut Context<Self>) {
        let Some(preview) = &self.attachments else { return };
        // Already on its way: a second press must not send it twice. While
        // a picture is open in the editor, or an edit is still being
        // written, the selection isn't final yet.
        if preview.sending || preview.editor.is_some() {
            return;
        }
        if preview.preparing() {
            return self.show_notice("Still saving your edits. Try again in a moment.", cx);
        }
        if !preview.matches(&self.store, self.reply_to, self.reply_quote.as_ref()) || !self.accepts_files() {
            self.cancel_attachments(cx);
            self.show_notice("Conversation changed. Choose the files again.", cx);
            return;
        }
        if !preview.files_unchanged() {
            self.cancel_attachments(cx);
            self.show_notice("A file changed or was removed. Choose the files again.", cx);
            return;
        }
        let input = self.caption.read(cx);
        let mut batches = preview.batches(input.formatted());
        // View-once is never dropped quietly: refuse to send instead.
        if let Err(text) = self.mark_view_once_attachments(preview, &mut batches) {
            return self.show_notice(text, cx);
        }
        // TDLib takes no cover on self-destructing media: ask rather than
        // drop the cover or the protection.
        if batches.iter().any(|(_, request)| edits::cover_with_self_destruct(request)) {
            return self.show_notice("A video sent to view once can't have a cover. Remove the cover to send.", cx);
        }
        let id = preview.id;
        // All requests go out now, in order; the answers say which to keep.
        let pending: Vec<_> = batches
            .into_iter()
            .map(|(files, mut request)| {
                schedule::decorate(&mut request, delivery);
                (files, self.store.td.request(request))
            })
            .collect();
        if let Some(preview) = &mut self.attachments {
            preview.sending = true;
            preview.temp.keep_sent(preview.files.iter().map(Item::sent));
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let total = pending.len();
            let mut failed = Vec::new();
            let mut error = None;
            for (files, response) in pending {
                if let Err(why) = response.await {
                    failed.push(files);
                    error.get_or_insert_with(|| why.to_string());
                }
            }
            let sent_any = failed.len() < total;
            this.update(cx, |this, cx| this.attachments_sent(id, failed, sent_any, delivery.shows_in_history(), error, cx)).ok();
        })
        .detach();
    }

    /// The answers to a confirmed selection are in. What was sent leaves the
    /// selection; what failed stays, so sending again repeats only that.
    fn attachments_sent(
        &mut self,
        id: u64,
        failed: Vec<Files>,
        sent_any: bool,
        show_in_history: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(preview) = self.attachments.as_mut().filter(|p| p.id == id) else {
            // Closed or replaced meanwhile: there is nothing to retry from.
            if let Some(error) = error {
                self.show_notice(error, cx);
            }
            return;
        };
        let first_sent = preview.keep_failed(&failed);
        if preview.files.is_empty() {
            self.cancel_attachments(cx);
        } else if first_sent {
            self.caption.update(cx, |input, cx| input.clear(cx));
        }
        if first_sent {
            self.reply_to = None;
            self.reply_quote = None;
            self.composer.update(cx, |input, cx| input.clear(cx));
        }
        if sent_any && show_in_history {
            self.scroll_to_bottom(cx);
        }
        if let Some(error) = error {
            self.show_notice(format!("{error} Files that were not sent are still listed; send again to retry."), cx);
        }
        cx.notify();
    }

    pub(super) fn render_attachments(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let preview = self.attachments.as_ref()?;
        let chat = self.store.chats.get(&preview.chat)?;
        if let Some(editor) = &preview.editor {
            let card = self.render_editor(editor, window, cx);
            return Some(self.dialog("attachment-preview", card, |this, _, cx| this.dismiss_attachments(cx), cx));
        }
        let destination = match preview.topic {
            Some(id) => {
                let topic = self
                    .topic(preview.chat, id)
                    .map(|t| t.name.to_string())
                    .unwrap_or_else(|| format!("Topic {id}"));
                format!("{}  ›  {topic}", chat.title)
            }
            None => chat.title.to_string(),
        };
        let count = preview.files.len();
        let title = if count == 1 {
            "Send attachment".to_owned()
        } else {
            format!("Send {count} attachments")
        };
        let height = (f32::from(window.viewport_size().height) / crate::theme::scale() - 260.).clamp(120., 400.);
        let mut list = div()
            .id("file-preview-list")
            .flex()
            .flex_col()
            .min_h_0()
            .max_h(px(height))
            .overflow_y_scroll();
        let idle = preview.idle();
        for (ix, item) in preview.files.iter().enumerate() {
            let key = item.key;
            let file = item.sent();
            let name = item.file.path.file_name()?.to_string_lossy().into_owned();
            let photo = matches!(
                util::extension(&name).as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "heic" | "gif"
            );
            let large = photo && count == 1;
            let picture = || {
                img(file.path.clone())
                    .object_fit(ObjectFit::Contain)
                    .with_fallback(|| {
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(ic::FILE, 24., theme::text_dim()))
                            .into_any_element()
                    })
                    .rounded(px(theme::RADIUS_INSET))
            };
            if large {
                list = list.child(
                    div()
                        .flex_none()
                        .w_full()
                        .h(px(height - 60.))
                        .rounded(px(theme::RADIUS_MEDIA))
                        .bg(theme::bg())
                        .child(picture().size_full()),
                );
            }
            let mut facts = vec![util::file_size(file.bytes as i64)];
            if item.pending.is_some() {
                facts.push("Saving edits…".into());
            } else if item.edited.is_some() {
                facts.push("Edited".into());
            }
            let spoiler = preview.can_spoiler(item);
            let cover = preview.can_cover(item);
            if spoiler && item.options.spoiler {
                facts.push("Spoiler".into());
            }
            if cover && let Some(chosen) = &item.options.cover {
                facts.push(format!("Cover: {}", chosen.path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()));
            }
            let mut actions = div().flex().flex_wrap().gap_x(px(12.)).text_size(px(12.));
            if idle {
                if edits::editable(&item.file.path) && item.pending.is_none() {
                    actions = actions.child(
                        chip(("edit-file", key as usize), "Edit", false)
                            .on_click(cx.listener(move |this, _, _, cx| this.open_editor(key, cx))),
                    );
                }
                actions = actions.child(
                    chip(("replace-file", key as usize), "Replace", false)
                        .on_click(cx.listener(move |this, _, _, cx| this.pick_attachment_file(key, false, cx))),
                );
                if spoiler {
                    actions = actions.child(
                        chip(("spoiler-file", key as usize), "Spoiler", item.options.spoiler)
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_spoiler(key, cx))),
                    );
                }
                if cover {
                    let label = if item.options.cover.is_some() { "Change cover" } else { "Add cover" };
                    actions = actions.child(
                        chip(("cover-file", key as usize), label, false)
                            .on_click(cx.listener(move |this, _, _, cx| this.pick_attachment_file(key, true, cx))),
                    );
                    if item.options.cover.is_some() {
                        actions = actions.child(
                            chip(("uncover-file", key as usize), "Remove cover", false)
                                .on_click(cx.listener(move |this, _, _, cx| this.remove_cover(key, cx))),
                        );
                    }
                }
            }
            let row = div()
                .flex()
                .items_center()
                .gap(px(12.))
                .min_h(px(60.))
                .py(px(6.))
                .flex_none()
                .when(!large, |row| {
                    let thumb = div()
                        .flex_none()
                        .size(px(44.))
                        .rounded(px(theme::RADIUS_INSET))
                        .bg(theme::raised())
                        .flex()
                        .items_center()
                        .justify_center();
                    row.child(if photo {
                        thumb.child(picture().size_full())
                    } else {
                        thumb.child(icon(ic::FILE, 24., theme::accent()))
                    })
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().font_weight(FontWeight::MEDIUM).child(name))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(theme::text_dim())
                                .child(facts.join(" · ")),
                        )
                        .child(actions),
                )
                .when(count > 1 && idle, |row| {
                    row.child(
                        arrow(("up-file", key as usize), "↑", ix > 0)
                            .on_click(cx.listener(move |this, _, _, cx| this.shift_attachment(key, -1, cx))),
                    )
                    .child(
                        arrow(("down-file", key as usize), "↓", ix + 1 < count)
                            .on_click(cx.listener(move |this, _, _, cx| this.shift_attachment(key, 1, cx))),
                    )
                    .child(
                        icon_button(("remove-file", key as usize), ic::CLOSE, 28.).on_click(cx.listener(move |this, _, _, cx| {
                            if this.attachments.as_mut().is_some_and(|p| p.remove(key)) {
                                cx.notify();
                            }
                        })),
                    )
                });
            list = list.child(row);
        }
        let card = div()
            .w(px(448.))
            .max_w_full()
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(17.)).child(title))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .text_color(theme::text_dim())
                                    .child(destination),
                            ),
                    )
                    .child(
                        icon_button("close-preview", ic::CLOSE, 30.)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_attachments(cx))),
                    ),
            )
            .child(list)
            .when(preview.can_album(), |card| {
                card.child(option_row("album-files", "Group photos and videos into an album", preview.album).on_click(
                    cx.listener(|this, _, _, cx| {
                        if let Some(p) = &mut this.attachments
                            && !p.sending
                        {
                            p.album = !p.album;
                            cx.notify();
                        }
                    }),
                ))
            })
            .when(preview.has_media(), |card| {
                card.child(option_row("plain-files", "Send as files", preview.as_files).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(p) = &mut this.attachments
                            && !p.sending
                        {
                            p.as_files = !p.as_files;
                            cx.notify();
                        }
                    },
                )))
            })
            .when(preview.can_place_caption(), |card| {
                card.child(option_row("caption-above", "Show caption above media", preview.caption_above).on_click(
                    cx.listener(|this, _, _, cx| {
                        if let Some(p) = &mut this.attachments
                            && p.idle()
                        {
                            p.caption_above = !p.caption_above;
                            cx.notify();
                        }
                    }),
                ))
            })
            .children(self.render_view_once_option(preview, cx))
            .child(
                div()
                    .flex_none()
                    .rounded(px(theme::RADIUS_FIELD))
                    .px(px(14.))
                    .py(px(10.))
                    .bg(theme::bg())
                    .child(self.caption.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(16.))
                    .children(schedule::attachment_schedule_label(
                        self.store.chats.get(&preview.chat).is_some_and(|chat| schedule::saved_messages(self.store.me, chat.kind)),
                    ).map(|label| div().flex_1().text_size(px(12.)).text_color(theme::text_dim()).child(label)))
                    .child(
                        div()
                            .id("cancel-files")
                            .map(tab_button)
                            .cursor_pointer()
                            .px(px(8.))
                            .py(px(10.))
                            .hover(|s| s.text_color(theme::accent()))
                            .child("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_attachments(cx))),
                    )
                    .child(
                        div().w(px(108.)).child(
                            primary_button(
                                "send-files",
                                if preview.sending {
                                    "Sending…"
                                } else if preview.preparing() {
                                    "Saving…"
                                } else {
                                    "Send"
                                },
                                preview.sending || preview.preparing(),
                            )
                                .on_mouse_down(MouseButton::Right, cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.open_send_menu(schedule::Target::Files, cx);
                                }))
                                .on_click(cx.listener(|this, _, _, cx| this.confirm_attachments(cx))),
                        ),
                    ),
            );
        Some(self.dialog("attachment-preview", card, |this, _, cx| this.dismiss_attachments(cx), cx))
    }

    fn shift_attachment(&mut self, key: u64, by: isize, cx: &mut Context<Self>) {
        if self.attachments.as_mut().is_some_and(|p| p.shift(key, by)) {
            cx.notify();
        }
    }

    fn toggle_spoiler(&mut self, key: u64, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.attachments
            && p.idle()
            && let Some(ix) = p.position(key)
            && p.can_spoiler(&p.files[ix])
        {
            p.files[ix].options.spoiler = !p.files[ix].options.spoiler;
            cx.notify();
        }
    }

    fn remove_cover(&mut self, key: u64, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.attachments
            && p.idle()
            && let Some(ix) = p.position(key)
        {
            p.files[ix].options.cover = None;
            cx.notify();
        }
    }

    /// Choose a file to take an entry's place, or (`cover`) a photo to show
    /// before its video plays.
    fn pick_attachment_file(&mut self, key: u64, cover: bool, cx: &mut Context<Self>) {
        let Some(preview) = self.attachments.as_ref().filter(|p| p.idle()) else { return };
        let id = preview.id;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(if cover { "Use as Cover" } else { "Replace" }.into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.picked_attachment_file(id, key, cover, path, cx)).ok();
            }
        })
        .detach();
    }

    /// Only the selection and entry it was chosen for take the file; anything
    /// closed, removed or sent meanwhile drops it.
    fn picked_attachment_file(&mut self, id: u64, key: u64, cover: bool, path: PathBuf, cx: &mut Context<Self>) {
        if !self.attachments.as_ref().is_some_and(|p| p.id == id && p.idle() && p.position(key).is_some()) {
            return;
        }
        let Some(file) = File::read(path) else {
            return self.show_notice("Select a regular file that is available on this Mac.", cx);
        };
        if cover && file.kind() != AttachmentKind::Photo {
            return self.show_notice("Choose a photo for the cover.", cx);
        }
        let Some(preview) = &mut self.attachments else { return };
        let changed = if cover { preview.set_cover(key, file) } else { preview.replace(key, file) };
        if changed {
            cx.notify();
        }
    }
}

/// A small text action under an entry's name.
fn chip(id: impl Into<gpui::ElementId>, label: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .map(tab_button)
        .flex_none()
        .cursor_pointer()
        .text_color(if on { theme::accent() } else { theme::text_dim() })
        .hover(|s| s.text_color(theme::accent()))
        .child(if on { format!("✓ {label}") } else { label.to_owned() })
}

/// Move an entry up or down the selection.
fn arrow(id: impl Into<gpui::ElementId>, glyph: &'static str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(24.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(14.))
        .text_color(theme::text_dim())
        .when(enabled, |b| {
            tab_button(b).cursor_pointer().hover(|s| s.bg(theme::overlay(0.07)).text_color(theme::text()))
        })
        .when(!enabled, |b| b.opacity(0.3))
        .child(glyph)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selection() -> (Store, Preview) {
        let mut store = Store::new(Td::start_demo().0);
        store.auth = Auth::Ready;
        store.open_thread(-100, crate::store::Thread::topic(7, 0));
        let epoch = store.open.as_ref().unwrap().epoch;
        let files = ["assets/demo/clip.jpg", "Cargo.toml"]
            .into_iter()
            .map(|path| File::read(path.into()).unwrap())
            .collect();
        let quote = json!({"@type":"inputTextQuote","text":emoji_text("hello", &[]),"position":3});
        (store, Preview::new(-100, epoch, Some(7), Some(41), Some(quote), files, Temp::default(), false))
    }

    /// The selection replaced by files of these names (the demo photo's
    /// metadata stands in for all of them; only the name decides the kind).
    fn named(names: &[&str]) -> Preview {
        let (_, mut preview) = selection();
        let sample = File::read("assets/demo/clip.jpg".into()).unwrap();
        preview.files = names
            .iter()
            .map(|name| Item::new(File { path: name.into(), bytes: sample.bytes, modified: sample.modified }))
            .collect();
        preview
    }

    fn keys(preview: &Preview) -> Vec<u64> {
        preview.files.iter().map(|item| item.key).collect()
    }

    fn contents(request: &Value) -> Vec<Value> {
        request["input_message_contents"].as_array().cloned().unwrap_or_else(|| vec![request["input_message_content"].clone()])
    }

    fn paths(request: &Value) -> Vec<String> {
        let one = std::slice::from_ref(&request["input_message_content"]);
        let contents = request["input_message_contents"].as_array().map_or(one, Vec::as_slice);
        contents
            .iter()
            .map(|content| {
                let field = ["photo", "video", "animation", "audio", "document"]
                    .into_iter()
                    .find(|field| content[*field].is_object())
                    .unwrap();
                content[field][field]["path"].as_str().unwrap().to_owned()
            })
            .collect()
    }

    #[test]
    fn photos_and_videos_form_albums_of_two_to_ten() {
        let names: Vec<String> = (0..12).map(|ix| if ix % 3 == 0 { format!("{ix}.mp4") } else { format!("{ix}.jpg") }).collect();
        let mut names: Vec<&str> = names.iter().map(String::as_str).collect();
        names.extend(["report.pdf", "data.json", "last.png"]);
        let mut preview = named(&names);
        assert!(preview.can_album() && preview.has_media());
        let caption = emoji_text("hello", &[]);
        let batch = preview.batches(caption.clone());
        // Ten in the album, the two left over as a second one, then the
        // documents and the lone photo after them each on their own.
        let sizes: Vec<usize> = batch.iter().map(|(files, _)| files.len()).collect();
        assert_eq!(sizes, [10, 2, 1, 1, 1]);
        let kinds: Vec<&str> = batch.iter().map(|(_, request)| request["@type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["sendMessageAlbum", "sendMessageAlbum", "sendMessage", "sendMessage", "sendMessage"]);
        // Nothing lost, repeated or reordered.
        let sent: Vec<String> = batch.iter().flat_map(|(_, request)| paths(request)).collect();
        assert_eq!(sent, names);
        let album = &batch[0].1;
        assert_eq!(album["chat_id"], -100);
        let contents = album["input_message_contents"].as_array().unwrap();
        assert_eq!(contents[0]["@type"], "inputMessageVideo");
        assert_eq!(contents[0]["video"]["@type"], "inputVideo");
        assert_eq!(contents[1]["@type"], "inputMessagePhoto");
        assert_eq!(contents[1]["photo"]["@type"], "inputPhoto");
        // The caption on the first item only; the reply on the first request
        // only; the topic on all of them.
        assert_eq!(contents[0]["caption"], caption);
        assert!(contents[1..].iter().all(|content| content["caption"]["text"] == ""));
        assert_eq!(album["reply_to"]["message_id"], 41);
        assert_eq!(album["reply_to"].get("quote"), preview.quote.as_ref());
        for (_, request) in &batch {
            assert_eq!(request["topic_id"]["forum_topic_id"], 7);
        }
        for (_, request) in &batch[1..] {
            assert!(request["reply_to"].is_null());
            let later = request["input_message_contents"].as_array().cloned().unwrap_or_else(|| vec![request["input_message_content"].clone()]);
            assert!(later.iter().all(|content| content["caption"]["text"] == ""));
        }
        assert_eq!(batch[2].1["input_message_content"]["@type"], "inputMessageDocument");
        assert_eq!(batch[3].1["input_message_content"]["@type"], "inputMessageDocument");
        assert_eq!(batch[4].1["input_message_content"]["@type"], "inputMessagePhoto");

        // Albums are optional.
        preview.album = false;
        let apart = preview.batches(caption.clone());
        assert_eq!(apart.len(), names.len());
        assert!(apart.iter().all(|(_, request)| request["@type"] == "sendMessage"));
        assert_eq!(apart[0].1["input_message_content"]["@type"], "inputMessageVideo");
        assert_eq!(apart[0].1["input_message_content"]["caption"], caption);
        assert_eq!(apart[0].1["reply_to"]["message_id"], 41);
    }

    #[test]
    fn albums_need_compatible_neighbours() {
        // A document between two photos keeps them apart; GIFs and music never join.
        let preview = named(&["a.jpg", "notes.pdf", "b.jpg", "loop.gif", "song.mp3", "c.mov"]);
        assert!(!preview.can_album());
        let batch = preview.requests(emoji_text("", &[]));
        assert_eq!(batch.len(), 6);
        assert!(batch.iter().all(|request| request["@type"] == "sendMessage"));
        let kinds: Vec<&str> = batch.iter().map(|r| r["input_message_content"]["@type"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            [
                "inputMessagePhoto",
                "inputMessageDocument",
                "inputMessagePhoto",
                "inputMessageAnimation",
                "inputMessageAudio",
                "inputMessageVideo"
            ]
        );
        // Eleven in a row: ten together, the last one alone (never an album of one).
        let names: Vec<String> = (0..11).map(|ix| format!("{ix}.png")).collect();
        let preview = named(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let batch = preview.requests(emoji_text("", &[]));
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0]["input_message_contents"].as_array().unwrap().len(), 10);
        assert_eq!(batch[1]["@type"], "sendMessage");
        assert!(batch[1].get("input_message_contents").is_none());
    }

    #[test]
    fn sending_as_files_keeps_everything_a_document() {
        let mut preview = named(&["a.jpg", "b.mp4", "loop.gif", "song.mp3", "report.pdf"]);
        assert!(preview.has_media() && preview.can_album());
        preview.as_files = true;
        assert!(!preview.can_album());
        let caption = emoji_text("hello", &[]);
        let batch = preview.requests(caption.clone());
        assert_eq!(batch.len(), 5);
        for (ix, request) in batch.iter().enumerate() {
            assert_eq!(request["@type"], "sendMessage");
            let content = &request["input_message_content"];
            assert_eq!(content["@type"], "inputMessageDocument");
            assert_eq!(content["document"]["@type"], "inputDocument");
            assert_eq!(content["document"]["document"]["@type"], "inputFileLocal");
            assert_eq!(request["topic_id"]["forum_topic_id"], 7);
            assert_eq!(content["caption"] == caption, ix == 0);
            assert_eq!(request["reply_to"].is_object(), ix == 0);
        }
        // Nothing to offer when the selection is documents anyway.
        assert!(!named(&["report.pdf", "data.json"]).has_media());
    }

    #[test]
    fn retry_sends_only_what_failed() {
        let caption = emoji_text("hello", &[]);
        let mut preview = named(&["a.jpg", "b.jpg", "report.pdf", "data.json", "c.jpg"]);
        let batch = preview.batches(caption.clone());
        assert_eq!(batch.iter().map(|(files, _)| files.clone()).collect::<Vec<_>>(), [0..2, 2..3, 3..4, 4..5]);
        // The album and one document went through; the other two did not.
        preview.sending = true;
        assert!(preview.keep_failed(&[batch[1].0.clone(), batch[3].0.clone()]));
        assert!(!preview.sending);
        let retry = preview.requests(emoji_text("", &[]));
        assert_eq!(retry.iter().flat_map(paths).collect::<Vec<_>>(), ["report.pdf", "c.jpg"]);
        // The reply went with the album: not again. (The caption field is
        // emptied along with it.)
        for request in &retry {
            assert!(request["reply_to"].is_null());
            assert_eq!(request["topic_id"]["forum_topic_id"], 7);
        }
        assert_eq!(preview.reply, None);
        assert_eq!(preview.quote, None);

        // When the first request is the one that failed, it keeps both, and
        // a failed album stays whole.
        let mut preview = named(&["a.jpg", "b.jpg", "report.pdf"]);
        let batch = preview.batches(caption.clone());
        assert!(!preview.keep_failed(&[batch[0].0.clone()]));
        let retry = preview.requests(caption.clone());
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0]["@type"], "sendMessageAlbum");
        assert_eq!(retry[0].pointer("/input_message_contents/0/caption"), Some(&caption));
        assert_eq!(retry[0]["reply_to"]["message_id"], 41);
        let mut scheduled = retry[0].clone();
        schedule::decorate(&mut scheduled, schedule::Delivery { silent: true, when: schedule::When::Online });
        assert_eq!(scheduled["@type"], "sendMessageAlbum");
        assert_eq!(scheduled["topic_id"]["forum_topic_id"], 7);
        assert_eq!(scheduled["reply_to"]["message_id"], 41);
        assert_eq!(scheduled["options"]["disable_notification"], true);
        assert_eq!(scheduled["options"]["scheduling_state"]["@type"], "messageSchedulingStateSendWhenOnline");
        assert_eq!(paths(&retry[0]), ["a.jpg", "b.jpg"]);

        // Everything sent: nothing is left to send twice.
        let mut preview = named(&["a.jpg", "report.pdf"]);
        assert!(preview.keep_failed(&[]));
        assert!(preview.files.is_empty() && preview.requests(caption).is_empty());
    }

    #[test]
    fn selection_is_invalid_after_changing_reply_topic_chat_or_session() {
        let (mut store, preview) = selection();
        assert!(preview.matches(&store, Some(41), preview.quote.as_ref()));
        assert!(!preview.matches(&store, None, None));
        assert!(!preview.matches(&store, Some(41), None));
        let mut changed = preview.quote.clone().unwrap();
        changed["position"] = json!(4);
        assert!(!preview.matches(&store, Some(41), Some(&changed)));
        store.auth = Auth::Closed;
        assert!(!preview.matches(&store, Some(41), preview.quote.as_ref()));
        store.auth = Auth::Ready;
        store.open_thread(-100, crate::store::Thread::topic(8, 0));
        assert!(!preview.matches(&store, Some(41), preview.quote.as_ref()));
        store.open_chat(12);
        assert!(!preview.matches(&store, Some(41), preview.quote.as_ref()));
        store.open_thread(-100, crate::store::Thread::topic(7, 0));
        assert!(!preview.matches(&store, Some(41), preview.quote.as_ref()));
    }

    #[test]
    fn confirmed_batch_keeps_topic_and_captions_first_remaining_file_only() {
        let (_, mut preview) = selection();
        let caption = emoji_text("hello", &[]);
        let batch = preview.requests(caption.clone());
        assert_eq!(batch.len(), 2);
        for request in &batch {
            assert_eq!(request["chat_id"], -100);
            assert_eq!(request["topic_id"]["forum_topic_id"], 7);
        }
        assert_eq!(batch[0]["input_message_content"]["caption"], caption);
        assert_eq!(batch[0]["reply_to"]["message_id"], 41);
        assert_eq!(batch[0]["reply_to"].get("quote"), preview.quote.as_ref());
        assert!(batch[1]["reply_to"].is_null());
        assert_eq!(batch[1]["input_message_content"]["caption"]["text"], "");
        preview.files.remove(0);
        let remaining = preview.requests(caption.clone());
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0]["input_message_content"]["@type"], "inputMessageDocument");
        assert_eq!(remaining[0]["input_message_content"]["caption"], caption);
    }

    #[test]
    fn caption_paste_keeps_destination_and_temporary_files_until_cancel() {
        let (_store, mut preview) = selection();
        let original = preview.files.len();
        let quote = preview.quote.clone();
        let dir = tempfile::tempdir().unwrap();
        let extra = save_images(dir.path(), &[("png", b"image")]).unwrap();
        let path = extra.0[0].clone();
        preview.append_files(vec![File::read(path.clone()).unwrap()], extra);
        assert!(path.exists());
        assert_eq!(preview.files.len(), original + 1);
        assert_eq!((preview.chat, preview.topic, preview.reply), (-100, Some(7), Some(41)));
        assert_eq!(preview.quote, quote);
        assert!(preview.album && !preview.as_files);
        preview.sending = true;
        preview.append_files(vec![File::read(path.clone()).unwrap()], Temp::default());
        assert_eq!(preview.files.len(), original + 1);
        drop(preview);
        assert!(!path.exists());
    }

    #[test]
    fn pasted_images_are_deleted_unless_sent() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pasted");
        let images: [(&str, &[u8]); 3] = [("png", b"one"), ("png", b"two"), ("jpg", b"three")];
        let mut temp = save_images(&folder, &images).unwrap();
        let paths = temp.0.clone();
        assert_eq!(paths.len(), 3);
        assert_ne!(paths[0], paths[1]);
        assert_eq!(std::fs::read(&paths[1]).unwrap(), b"two");
        assert_eq!(paths[2].extension().unwrap(), "jpg");

        // The second was removed from the selection before sending.
        let sent = [File::read(paths[0].clone()).unwrap(), File::read(paths[2].clone()).unwrap()];
        temp.keep_sent(&sent);
        drop(temp);
        assert!(folder.exists(), "the shared folder is never removed");
        assert!(paths[0].exists() && !paths[1].exists() && paths[2].exists());

        // A cancelled selection leaves nothing.
        let cancelled = save_images(&folder, &images[..1]).unwrap();
        let path = cancelled.0[0].clone();
        assert!(path.exists());
        drop(cancelled);
        assert!(!path.exists());

        // Sent images go once they are old; other files are not ours.
        std::fs::write(folder.join("keep.txt"), b"x").unwrap();
        sweep_pasted(&folder, 7);
        assert!(paths[0].exists());
        std::thread::sleep(Duration::from_millis(20));
        sweep_pasted(&folder, 0);
        assert!(!paths[0].exists() && !paths[2].exists());
        assert!(folder.join("keep.txt").exists());
    }

    #[test]
    fn pasted_image_formats_keep_their_extension() {
        assert_eq!(image_extension(gpui::ImageFormat::Png), Some("png"));
        assert_eq!(image_extension(gpui::ImageFormat::Jpeg), Some("jpg"));
        assert_eq!(image_extension(gpui::ImageFormat::Svg), None);
    }

    #[test]
    fn changed_or_missing_file_invalidates_whole_batch() {
        let (_, mut preview) = selection();
        let temp = tempfile::NamedTempFile::new().unwrap();
        preview.files.push(Item::new(File::read(temp.path().into()).unwrap()));
        assert!(preview.files_unchanged());
        std::fs::write(temp.path(), "changed").unwrap();
        assert!(!preview.files_unchanged());
        drop(temp);
        assert!(!preview.files_unchanged());

        // An edited copy or a cover that changes counts too.
        let (_, mut preview) = selection();
        let edited = tempfile::NamedTempFile::new().unwrap();
        let cover = tempfile::NamedTempFile::new().unwrap();
        preview.files[0].edited = File::read(edited.path().into());
        preview.files[0].options.cover = File::read(cover.path().into());
        assert!(preview.files_unchanged());
        std::fs::write(cover.path(), "changed").unwrap();
        assert!(!preview.files_unchanged());
        preview.files[0].options.cover = None;
        assert!(preview.files_unchanged());
        drop(edited);
        assert!(!preview.files_unchanged());
    }

    #[test]
    fn reordering_moves_caption_reply_and_albums_with_the_new_order() {
        let mut preview = named(&["a.jpg", "report.pdf", "b.jpg", "c.mp4"]);
        let [a, pdf, b, c] = keys(&preview)[..] else { unreachable!() };
        // Out of range or past the ends: nothing moves.
        assert!(!preview.shift(a, -1) && !preview.shift(c, 1) && !preview.shift(9_999_999, 1));
        assert!(preview.shift(pdf, 1));
        assert_eq!(keys(&preview), [a, b, pdf, c]);
        assert!(preview.shift(pdf, 1));
        assert!(preview.shift(c, -1));
        assert!(preview.shift(c, -1));
        assert_eq!(keys(&preview), [c, a, b, pdf]);
        let caption = emoji_text("hello", &[]);
        let batch = preview.requests(caption.clone());
        // The video now leads an album of three, with the caption and reply.
        assert_eq!(batch.len(), 2);
        assert_eq!(paths(&batch[0]), ["c.mp4", "a.jpg", "b.jpg"]);
        assert_eq!(batch[0]["input_message_contents"][0]["caption"], caption);
        assert_eq!(batch[0]["reply_to"]["message_id"], 41);
        assert!(batch[1]["reply_to"].is_null());
        // Removing by key, never below one entry, and nothing while sending.
        assert!(preview.remove(a));
        assert_eq!(keys(&preview), [c, b, pdf]);
        preview.sending = true;
        assert!(!preview.shift(b, -1) && !preview.remove(b));
        preview.sending = false;
        assert!(preview.remove(b) && preview.remove(c));
        assert!(!preview.remove(pdf));
        assert_eq!(keys(&preview), [pdf]);
    }

    #[test]
    fn replacing_starts_the_entry_afresh_in_the_same_place() {
        let mut preview = named(&["a.jpg", "b.mp4", "c.jpg"]);
        let [a, video, c] = keys(&preview)[..] else { unreachable!() };
        preview.files[1].options.spoiler = true;
        preview.files[1].options.cover = Some(preview.files[0].file.clone());
        preview.files[1].pending = Some(5);
        let replacement = File { path: "new.png".into(), ..preview.files[0].file.clone() };
        assert!(preview.replace(video, replacement));
        let item = &preview.files[1];
        assert_eq!(item.file.path, PathBuf::from("new.png"));
        assert_ne!(item.key, video, "a render for the old file must not land on the new one");
        assert!(item.options == edits::Options::default() && item.picture.is_original());
        assert!(item.edited.is_none() && item.pending.is_none());
        assert_eq!(preview.files[0].key, a);
        assert_eq!(preview.files[2].key, c);
        assert!(!preview.replace(video, File { path: "x.jpg".into(), ..preview.files[0].file.clone() }));
        preview.sending = true;
        assert!(!preview.replace(a, File { path: "x.jpg".into(), ..preview.files[0].file.clone() }));
    }

    #[test]
    fn edits_spoilers_covers_and_caption_position_reach_the_requests() {
        let mut preview = named(&["a.jpg", "b.mp4", "loop.gif", "song.mp3", "report.pdf"]);
        let [_, video, gif, _, _] = keys(&preview)[..] else { unreachable!() };
        // The edited copy goes in place of the original, with its options.
        preview.files[0].edited = Some(File { path: "/tmp/pasted-edit-1/a.jpg".into(), bytes: 1, modified: None });
        preview.files[0].options.spoiler = true;
        let photo = File { path: "cover.jpg".into(), bytes: 1, modified: None };
        assert!(preview.set_cover(video, photo.clone()));
        assert!(!preview.set_cover(gif, photo.clone()), "only videos have covers");
        assert!(!preview.set_cover(video, File { path: "cover.pdf".into(), ..photo.clone() }));
        assert!(preview.can_spoiler(&preview.files[2]) && !preview.can_spoiler(&preview.files[3]));
        assert!(!preview.can_cover(&preview.files[0]));
        assert!(preview.can_place_caption());
        preview.caption_above = true;
        let caption = emoji_text("hello", &[]);
        let batch = preview.requests(caption.clone());
        assert_eq!(batch.len(), 4);
        let album = contents(&batch[0]);
        assert_eq!(paths(&batch[0]), ["/tmp/pasted-edit-1/a.jpg", "b.mp4"]);
        assert_eq!(album[0]["has_spoiler"], true);
        assert_eq!(album[0]["caption"], caption);
        assert_eq!(album[1]["has_spoiler"], false);
        assert_eq!(album[1]["video"]["cover"], json!({"@type": "inputFileLocal", "path": "cover.jpg"}));
        assert!(album.iter().all(|content| content["show_caption_above_media"] == true));
        assert_eq!(batch[1]["input_message_content"]["show_caption_above_media"], true);
        assert!(batch[2]["input_message_content"].get("show_caption_above_media").is_none());
        assert_eq!(batch[3]["input_message_content"]["@type"], "inputMessageDocument");
        assert!(!batch.iter().any(edits::cover_with_self_destruct));
        let mut once = batch[0].clone();
        once["input_message_contents"][1]["self_destruct_type"] = json!({"@type": "messageSelfDestructTypeImmediately"});
        assert!(edits::cover_with_self_destruct(&once));

        // Sent as files: the edit stays, the media options don't apply.
        preview.as_files = true;
        assert!(!preview.can_place_caption() && !preview.can_spoiler(&preview.files[0]) && !preview.can_cover(&preview.files[1]));
        let files = preview.requests(caption.clone());
        assert_eq!(files[0]["input_message_content"]["document"]["document"]["path"], "/tmp/pasted-edit-1/a.jpg");
        assert!(files.iter().all(|r| r["input_message_content"].get("has_spoiler").is_none()));

        // Secret chats: no spoilers or covers, whatever was chosen before.
        preview.as_files = false;
        preview.secret = true;
        assert!(!preview.can_spoiler(&preview.files[0]) && !preview.can_cover(&preview.files[1]));
        let secret = preview.requests(caption);
        let album = contents(&secret[0]);
        assert_eq!(album[0]["has_spoiler"], false);
        assert!(album[1]["video"].get("cover").is_none());
    }

    #[test]
    fn retry_keeps_the_edits_and_options_of_what_failed() {
        let mut preview = named(&["a.jpg", "b.jpg", "c.mp4"]);
        preview.album = false;
        preview.files[1].edited = Some(File { path: "/tmp/pasted-edit-2/b.jpg".into(), bytes: 1, modified: None });
        preview.files[1].picture.turn_left();
        preview.files[2].options.spoiler = true;
        preview.caption_above = true;
        let batch = preview.batches(emoji_text("hello", &[]));
        assert!(preview.keep_failed(&[batch[1].0.clone(), batch[2].0.clone()]));
        assert_eq!(preview.files.len(), 2);
        assert_eq!(preview.files[0].sent().path, PathBuf::from("/tmp/pasted-edit-2/b.jpg"));
        assert!(!preview.files[0].picture.is_original());
        let retry = preview.requests(emoji_text("", &[]));
        assert_eq!(paths(&retry[0]), ["/tmp/pasted-edit-2/b.jpg"]);
        assert_eq!(retry[1]["input_message_content"]["has_spoiler"], true);
        assert!(retry.iter().all(|r| r["input_message_content"]["show_caption_above_media"] == true));
    }

    #[test]
    fn sending_waits_for_edits_and_keeps_sent_copies() {
        let (_, mut preview) = selection();
        assert!(!preview.preparing());
        preview.files[0].pending = Some(1);
        assert!(preview.preparing());
        preview.files[0].pending = None;

        // Edited copies belong to the selection until sent; their folder
        // goes with them.
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a.png");
        image::RgbImage::from_pixel(8, 4, image::Rgb([1, 2, 3])).save(&source).unwrap();
        let picture = edits::Picture { turns: 1, ..Default::default() };
        let first = edits::render(&source, &picture, dir.path(), None).unwrap();
        let second = edits::render(&source, &picture, dir.path(), None).unwrap();
        let mut temp = Temp(vec![first.path.clone(), second.path.clone()]);
        temp.keep_sent([&File::read(second.path.clone()).unwrap()]);
        drop(temp);
        assert!(!first.path.exists() && !first.path.parent().unwrap().exists());
        assert!(second.path.exists());
        // Sent copies go with the sweep, folder and all.
        std::thread::sleep(Duration::from_millis(20));
        sweep_pasted(dir.path(), 0);
        assert!(!second.path.parent().unwrap().exists());
        assert!(source.exists(), "the original is not ours to delete");
    }
}
