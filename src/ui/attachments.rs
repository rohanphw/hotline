//! File selection and drops share a confirmation step. Keep the chat draft
//! untouched until the user accepts the selection.
use super::*;
use gpui::{AnyElement, FontWeight, ObjectFit, img, px};
use widgets::{ic, icon, icon_button, primary_button, tab_button};

#[derive(PartialEq)]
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
}

/// Files written here for pasted images. They are deleted when this is
/// dropped, so a cancelled or replaced selection leaves nothing behind.
#[derive(Default)]
struct Temp(Vec<PathBuf>);

impl Temp {
    /// These files were handed to TDLib, which may read them again when it
    /// retries an upload: they stay until `sweep_pasted` finds them old.
    fn keep_sent(&mut self, sent: &[File]) {
        self.0.retain(|path| !sent.iter().any(|file| file.path == *path));
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        for path in &self.0 {
            std::fs::remove_file(path).ok();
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
            std::fs::remove_file(entry.path()).ok();
        }
    }
}

pub(super) struct Preview {
    chat: i64,
    epoch: u64,
    topic: Option<i32>,
    reply: Option<i64>,
    quote: Option<Value>,
    files: Vec<File>,
    temp: Temp,
}

impl Preview {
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
        self.files
            .iter()
            .all(|file| File::read(file.path.clone()).as_ref() == Some(file))
    }

    fn requests(&self, mut caption: Value) -> Vec<Value> {
        self.files
            .iter()
            .enumerate()
            .map(|(ix, file)| {
                let text = std::mem::replace(&mut caption, json!({"@type":"formattedText","text":""}));
                let mut request = json!({"@type":"sendMessage", "chat_id":self.chat,
                "input_message_content":attachment_content(&file.path, text)});
                if ix == 0
                    && let Some(reply) = self.reply
                {
                    request["reply_to"] = reply_target(reply, self.quote.as_ref());
                }
                if let Some(topic) = self.topic {
                    convo::logic::decorate_thread_send(&mut request, i64::from(topic), topic);
                }
                request
            })
            .collect()
    }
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

    /// Cmd+V in the composer with files or an image on the clipboard.
    pub(super) fn paste_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.app_lock.locked || !self.composer.focus_handle(cx).is_focused(window) {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else { return };
        if self.navigation_blocked() || !self.accepts_files() {
            // No attachments here (editing a message, say): paste as before.
            if let Some(text) = item.text() {
                self.composer.update(cx, |input, cx| input.paste_text(&text, window, cx));
            }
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
            return self.preview_files(paths, Temp::default(), cx);
        }
        if images.is_empty() {
            return self.show_notice("This kind of image can't be pasted.", cx);
        }
        let directory = self.recorder.directory.join("pasted");
        sweep_pasted(&directory, 7);
        match save_images(&directory, &images) {
            Ok(temp) => self.preview_files(temp.0.clone(), temp, cx),
            Err(_) => self.show_notice("Could not prepare the pasted image.", cx),
        }
    }

    pub(super) fn preview_attachments(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.preview_files(paths, Temp::default(), cx);
    }

    /// `temp` lists the files among `paths` that were written for this
    /// selection; they go with it unless it is sent.
    fn preview_files(&mut self, paths: Vec<PathBuf>, temp: Temp, cx: &mut Context<Self>) {
        if paths.is_empty() || self.navigation_blocked() || !self.accepts_files() {
            return;
        }
        let Some(files) = paths.into_iter().map(File::read).collect::<Option<Vec<_>>>() else {
            self.show_notice("Select regular files that are available on this Mac.", cx);
            return;
        };
        let Some(open) = &self.store.open else { return };
        self.attachments = Some(Preview {
            chat: open.chat_id,
            epoch: open.epoch,
            topic: open.thread.as_ref().map(|t| t.topic),
            reply: self.reply_to,
            quote: self.reply_quote.clone(),
            files,
            temp,
        });
        let input = self.composer.read(cx);
        let draft = crate::store::RichText {
            text: input.text().clone(),
            custom_emoji: input.custom_emoji().to_vec(),
            ..Default::default()
        };
        self.caption.update(cx, |input, cx| input.set_draft(draft, cx));
        cx.notify();
    }

    pub(super) fn cancel_attachments(&mut self, cx: &mut Context<Self>) {
        if self.attachments.take().is_some() {
            self.caption.update(cx, |input, cx| input.clear(cx));
            cx.notify();
        }
    }

    pub(super) fn confirm_attachments(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = &self.attachments else { return };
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
        let requests = preview.requests(emoji_text(input.text(), input.custom_emoji()));
        if let Some(preview) = &mut self.attachments {
            preview.temp.keep_sent(&preview.files);
        }
        self.cancel_attachments(cx);
        self.reply_to = None;
        self.reply_quote = None;
        for request in requests {
            self.request_logged(request, cx);
        }
        self.composer.update(cx, |input, cx| input.clear(cx));
        self.scroll_to_bottom(cx);
    }

    pub(super) fn render_attachments(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let preview = self.attachments.as_ref()?;
        let chat = self.store.chats.get(&preview.chat)?;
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
        let height = (f32::from(window.viewport_size().height) - 260.).clamp(120., 400.);
        let mut list = div()
            .id("file-preview-list")
            .flex()
            .flex_col()
            .min_h_0()
            .max_h(px(height))
            .overflow_y_scroll();
        for (ix, file) in preview.files.iter().enumerate() {
            let name = file.path.file_name()?.to_string_lossy().into_owned();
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
                            .child(icon(ic::FILE, 24., theme::TEXT_DIM))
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
                        .bg(theme::BG)
                        .child(picture().size_full()),
                );
            }
            let row = div()
                .flex()
                .items_center()
                .gap(px(12.))
                .h(px(60.))
                .flex_none()
                .when(!large, |row| {
                    let thumb = div()
                        .flex_none()
                        .size(px(44.))
                        .rounded(px(theme::RADIUS_INSET))
                        .bg(theme::RAISED)
                        .flex()
                        .items_center()
                        .justify_center();
                    row.child(if photo {
                        thumb.child(picture().size_full())
                    } else {
                        thumb.child(icon(ic::FILE, 24., theme::ACCENT))
                    })
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().font_weight(FontWeight::MEDIUM).child(name))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme::TEXT_DIM)
                                .child(util::file_size(file.bytes as i64)),
                        ),
                )
                .when(count > 1, |row| {
                    row.child(
                        icon_button(("remove-file", ix), ic::CLOSE, 28.).on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(p) = &mut this.attachments
                                && p.files.len() > 1
                                && ix < p.files.len()
                            {
                                p.files.remove(ix);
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
                                    .text_color(theme::TEXT_DIM)
                                    .child(destination),
                            ),
                    )
                    .child(
                        icon_button("close-preview", ic::CLOSE, 30.)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_attachments(cx))),
                    ),
            )
            .child(list)
            .child(
                div()
                    .flex_none()
                    .rounded(px(theme::RADIUS_FIELD))
                    .px(px(14.))
                    .py(px(10.))
                    .bg(theme::BG)
                    .child(self.caption.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(16.))
                    .child(
                        div()
                            .id("cancel-files")
                            .map(tab_button)
                            .cursor_pointer()
                            .px(px(8.))
                            .py(px(10.))
                            .hover(|s| s.text_color(theme::ACCENT))
                            .child("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_attachments(cx))),
                    )
                    .child(
                        div().w(px(108.)).child(
                            primary_button("send-files", "Send", false)
                                .on_click(cx.listener(|this, _, _, cx| this.confirm_attachments(cx))),
                        ),
                    ),
            );
        Some(self.dialog("attachment-preview", card, |this, _, cx| this.cancel_attachments(cx), cx))
    }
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
        (
            store,
            Preview {
                chat: -100,
                epoch,
                topic: Some(7),
                reply: Some(41),
                quote: Some(json!({"@type":"inputTextQuote","text":emoji_text("hello", &[]),"position":3})),
                files,
                temp: Temp::default(),
            },
        )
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
        preview.files.push(File::read(temp.path().into()).unwrap());
        assert!(preview.files_unchanged());
        std::fs::write(temp.path(), "changed").unwrap();
        assert!(!preview.files_unchanged());
        drop(temp);
        assert!(!preview.files_unchanged());
    }
}
