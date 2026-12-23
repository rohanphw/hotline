//! File selection and drops share a confirmation step. Keep the chat draft
//! untouched until the user accepts the selection.
use super::*;
use crate::theme::px;
use gpui::{AnyElement, FontWeight, MouseButton, MouseDownEvent, ObjectFit, img};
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

    fn kind(&self) -> AttachmentKind {
        attachment_kind(&self.path)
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
    /// Tells this selection from a later one when a send is answered.
    id: u64,
    chat: i64,
    epoch: u64,
    topic: Option<i32>,
    reply: Option<i64>,
    quote: Option<Value>,
    files: Vec<File>,
    temp: Temp,
    /// Send everything as plain documents, media included.
    as_files: bool,
    /// Group neighbouring photos and videos into albums.
    album: bool,
    /// Requests are out; wait for their answers before sending again.
    pub(super) sending: bool,
}

impl Preview {
    pub(super) fn id(&self) -> u64 {
        self.id
    }

    fn append_files(&mut self, files: Vec<File>, mut temp: Temp) {
        if self.sending {
            return;
        }
        self.files.extend(files);
        self.temp.0.append(&mut temp.0);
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
        self.files
            .iter()
            .all(|file| File::read(file.path.clone()).as_ref() == Some(file))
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

    fn content(&self, file: &File, caption: Value) -> Value {
        if self.as_files { document_content(&file.path, caption) } else { attachment_content(&file.path, caption) }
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

/// A labelled checkbox for one of the sending options.
fn option_row(id: &'static str, label: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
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
        self.attachments = Some(Preview {
            id: next_id(),
            chat: open.chat_id,
            epoch: open.epoch,
            topic: open.thread.as_ref().map(|t| t.topic),
            reply: self.reply_to,
            quote: self.reply_quote.clone(),
            files,
            temp,
            as_files: false,
            album: true,
            sending: false,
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
        self.send_attachments(schedule::Delivery::now(), cx);
    }

    pub(super) fn send_attachments(&mut self, delivery: schedule::Delivery, cx: &mut Context<Self>) {
        let Some(preview) = &self.attachments else { return };
        // Already on its way: a second press must not send it twice.
        if preview.sending {
            return;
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
        let batches = preview.batches(emoji_text(input.text(), input.custom_emoji()));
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
            preview.temp.keep_sent(&preview.files);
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
                                .text_size(px(12.))
                                .text_color(theme::text_dim())
                                .child(util::file_size(file.bytes as i64)),
                        ),
                )
                .when(count > 1, |row| {
                    row.child(
                        icon_button(("remove-file", ix), ic::CLOSE, 28.).on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(p) = &mut this.attachments
                                && !p.sending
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
                            primary_button("send-files", if preview.sending { "Sending…" } else { "Send" }, preview.sending)
                                .on_mouse_down(MouseButton::Right, cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.open_send_menu(schedule::Target::Files, cx);
                                }))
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
                id: next_id(),
                chat: -100,
                epoch,
                topic: Some(7),
                reply: Some(41),
                quote: Some(json!({"@type":"inputTextQuote","text":emoji_text("hello", &[]),"position":3})),
                files,
                temp: Temp::default(),
                as_files: false,
                album: true,
                sending: false,
            },
        )
    }

    /// The selection replaced by files of these names (the demo photo's
    /// metadata stands in for all of them; only the name decides the kind).
    fn named(names: &[&str]) -> Preview {
        let (_, mut preview) = selection();
        let sample = File::read("assets/demo/clip.jpg".into()).unwrap();
        preview.files = names
            .iter()
            .map(|name| File { path: name.into(), bytes: sample.bytes, modified: sample.modified })
            .collect();
        preview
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
