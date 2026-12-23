use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use crate::theme::px;
use gpui::{ClipboardItem, Context, Image, ImageFormat, MouseButton, Pixels, Point, Window, anchored, div, prelude::*};

use super::{Hotline, subject};
use crate::{
    store::{ChatKind, Content, Store},
    theme,
    ui::{chat::menu_item, native_menu, widgets::ic},
};

fn clipboard_image(path: &Path, subject_only: bool) -> Result<Image, &'static str> {
    if subject_only {
        return subject::extract(path).map(|bytes| Image::from_bytes(ImageFormat::Png, bytes));
    }
    let bytes = fs::read(path).map_err(|_| "Couldn’t read this photo.")?;
    let format = image::guess_format(&bytes)
        .ok()
        .and_then(|kind| ImageFormat::from_mime_type(kind.to_mime_type()))
        .ok_or("Unsupported photo format.")?;
    Ok(Image::from_bytes(format, bytes))
}

// Replace only after a complete copy, including when the destination is the source.
fn save_photo(source: &Path, destination: &Path) -> io::Result<()> {
    let mut input = fs::File::open(source)?;
    let mut output = tempfile::NamedTempFile::new_in(destination.parent().unwrap_or(Path::new(".")))?;
    io::copy(&mut input, &mut output)?;
    output.flush()?;
    output.persist(destination)?;
    Ok(())
}

fn exportable_photo(store: &Store, chat_id: i64, message_id: i64) -> Option<PathBuf> {
    let chat = store.chats.get(&chat_id)?;
    let message = store.find_message(message_id)?;
    if chat.protected || matches!(chat.kind, ChatKind::Secret { .. }) || message.chat_id != chat_id || !message.can_be_saved
    {
        return None;
    }
    let Content::Photo { picture: Some(photo), .. } = &message.content else { return None };
    store.file_path_if_ready(photo.file).map(|path| PathBuf::from(path.as_ref()))
}

impl Hotline {
    fn save_photo_as(&mut self, path: PathBuf, chat_id: i64, message_id: i64, cx: &mut Context<Self>) {
        let directory = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        let prompt = cx.prompt_for_new_path(&directory, path.file_name().and_then(|name| name.to_str()));
        cx.spawn(async move |this, cx| {
            let result = match prompt.await {
                Ok(Ok(None)) => return,
                Ok(Ok(Some(destination))) => {
                    let current =
                        this.update(cx, |this, _| exportable_photo(&this.store, chat_id, message_id)).ok().flatten();
                    if current.as_ref() != Some(&path) {
                        return;
                    }
                    cx.background_executor().spawn(async move { save_photo(&path, &destination) }).await.is_ok()
                }
                _ => false,
            };
            if !result {
                this.update(cx, |this, cx| this.show_notice("Couldn’t save this photo.", cx)).ok();
            }
        })
        .detach();
    }

    fn copy_photo(&mut self, path: PathBuf, subject_only: bool, cx: &mut Context<Self>) {
        let job = cx.background_executor().spawn(async move { clipboard_image(&path, subject_only) });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| match result {
                Ok(image) => cx.write_to_clipboard(ClipboardItem::new_image(&image)),
                Err(error) => this.show_notice(error, cx),
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn dismiss_photo_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.player.view.as_mut().and_then(|view| view.photo_menu.take()).is_some() {
            cx.notify();
            return true;
        }
        false
    }

    fn photo_menu_items(&self, chat: i64, id: i64) -> impl Iterator<Item = (&'static str, &'static str, &'static str, &'static str)> {
        let path = exportable_photo(&self.store, chat, id);
        let sticker = path.as_ref().is_some_and(|p| self.can_send_photo_sticker(chat, id, p));
        [
            ("save-photo", "Save As…", "square.and.arrow.down", ic::DOWNLOAD, path.is_some()),
            ("show-message", "Show Message", "bubble.left", ic::COMMENT, true),
            ("copy-media", "Copy Media", "doc.on.doc", ic::COPY, path.is_some()),
            ("copy-subject", "Copy Subject", "person.crop.rectangle", ic::USER, path.is_some() && subject::available()),
            ("send-sticker", "Send as Sticker", "paperplane", ic::SEND, sticker),
        ].into_iter().filter_map(|(key, title, symbol, icon, visible)| visible.then_some((key, title, symbol, icon)))
    }

    pub(super) fn open_photo_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = &self.player.view else { return };
        let (chat, id) = (view.chat_id, view.message_id);
        let items = self.photo_menu_items(chat, id).map(|(key, title, symbol, _)| {
            let item = native_menu::Item::new(key, title, symbol);
            if key == "copy-media" { item.shortcut("c") } else { item }
        }).collect();
        if !native_menu::popup(window, cx, items, move |this, key, window, cx| {
            this.photo_menu_action(chat, id, key, window, cx);
        }) && let Some(view) = self.player.view.as_mut() {
            view.photo_menu = Some(position);
            cx.notify();
        }
    }

    fn photo_menu_action(&mut self, chat: i64, id: i64, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.player.view.as_ref().is_some_and(|v| (v.chat_id, v.message_id) == (chat, id)) {
            return;
        }
        self.dismiss_photo_menu(cx);
        if key == "show-message" {
            self.close_media_viewer(window, cx);
            self.jump_in_open(id, cx);
            return;
        }
        let Some(path) = exportable_photo(&self.store, chat, id) else { return };
        match key {
            "save-photo" => self.save_photo_as(path, chat, id, cx),
            "send-sticker" => {
                self.close_media_viewer(window, cx);
                self.send_photo_as_sticker(path, chat, id, window, cx);
            }
            "copy-media" | "copy-subject" => self.copy_photo(path, key == "copy-subject", cx),
            _ => {}
        }
    }

    pub(super) fn render_photo_menu(&self, position: Point<Pixels>, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let view = self.player.view.as_ref()?;
        let (chat, id) = (view.chat_id, view.message_id);
        let mut panel = div()
            .id("photo-menu")
            .occlude()
            .w(px(212.))
            .p(px(6.))
            .rounded(px(theme::RADIUS_MENU))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::edge())
            .shadow_xl()
            .flex()
            .flex_col()
            .cursor_default();
        for (key, title, _, icon) in self.photo_menu_items(chat, id) {
            panel = panel.child(menu_item(key, icon, title, false).on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.photo_menu_action(chat, id, key, window, cx);
            })));
        }
        Some(
            div()
                .id("photo-menu-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.dismiss_photo_menu(cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.dismiss_photo_menu(cx);
                    }),
                )
                .child(anchored().position(position).snap_to_window_with_margin(px(8.)).child(panel)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_files_follow_the_selected_messages_permissions() {
        use serde_json::json;
        let mut store = Store::new(crate::td::Td::start_demo().0);
        store.apply(
            &json!({"@type": "updateNewChat", "chat": {"id": 5,
                "type": {"@type": "chatTypePrivate", "user_id": 5}
            }}),
            &mut Default::default(),
        );
        store.open_chat(5);
        for id in [1, 2] {
            let message = store.parse_message(&json!({
                "id": id, "chat_id": 5, "can_be_saved": id == 2, "is_outgoing": id == 2,
                "content": {"@type": "messagePhoto", "photo": {"sizes": [{"width": 800, "height": 600,
                    "photo": {"id": 7, "local": {"is_downloading_completed": true, "path": "/photo.jpg"}}
                }]}}
            }));
            store.open.as_mut().unwrap().messages.push(message);
        }
        assert_eq!(exportable_photo(&store, 5, 1), None);
        assert_eq!(exportable_photo(&store, 5, 2), Some(PathBuf::from("/photo.jpg")));
        store.chats.get_mut(&5).unwrap().protected = true;
        assert_eq!(exportable_photo(&store, 5, 2), None);
    }

    #[test]
    fn copy_detects_the_actual_image_and_preserves_the_bytes() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut png = io::Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2).write_to(&mut png, image::ImageFormat::Png).unwrap();
        fs::write(file.path(), png.get_ref()).unwrap();
        let image = clipboard_image(file.path(), false).unwrap();
        assert_eq!(image.format(), ImageFormat::Png);
        assert_eq!(&image.bytes, png.get_ref());
        fs::write(file.path(), b"invalid").unwrap();
        assert!(clipboard_image(file.path(), false).is_err());
    }

    #[test]
    fn save_replaces_only_after_reading_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.jpg");
        let target = dir.path().join("copy.jpg");
        fs::write(&target, b"previous").unwrap();
        assert!(save_photo(&source, &target).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"previous");
        fs::write(&source, b"original").unwrap();
        save_photo(&source, &target).unwrap();
        save_photo(&target, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"original");
    }
}
