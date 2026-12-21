use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{Context, PromptLevel, Window};
use image::{ImageReader, codecs::webp::WebPEncoder, imageops::FilterType};
use serde_json::{Value, json};

use super::Hotline;
use crate::{
    store::{Auth, ChatKind, Content, Store},
    ui::convo::BottomBar,
};

fn encode(path: &Path, directory: &Path) -> anyhow::Result<(tempfile::NamedTempFile, u32, u32)> {
    let photo = ImageReader::open(path)?.with_guessed_format()?.decode()?;
    let mut pixels = photo.resize(512, 512, FilterType::Triangle).into_rgba8();
    let (width, height) = pixels.dimensions();
    let mut bytes = Vec::new();
    // Lossless WebP can exceed Telegram's limit for noisy images. Reduce
    // channel precision only when necessary, keeping the full dimensions.
    for mask in [255, 248, 224, 192] {
        if mask != 255 {
            for (index, value) in pixels.iter_mut().enumerate() {
                if index % 4 == 3 {
                    continue;
                }
                *value &= mask;
            }
        }
        bytes.clear();
        WebPEncoder::new_lossless(&mut bytes).encode(&pixels, width, height, image::ExtendedColorType::Rgba8)?;
        if bytes.len() <= 512 * 1024 {
            std::fs::create_dir_all(directory)?;
            let mut file = tempfile::Builder::new().suffix(".webp").tempfile_in(directory)?;
            std::io::Write::write_all(&mut file, &bytes)?;
            return Ok((file, width, height));
        }
    }
    anyhow::bail!("Sticker exceeds 512 KB")
}

fn request(chat_id: i64, path: &Path, width: u32, height: u32) -> Value {
    json!({"@type": "sendMessage", "chat_id": chat_id, "input_message_content": {
        "@type": "inputMessageSticker", "emoji": "",
        "sticker": {"@type": "inputSticker", "width": width, "height": height,
            "sticker": {"@type": "inputFileLocal", "path": path}}
    }})
}

fn source_matches(store: &Store, chat_id: i64, message_id: i64, path: &Path) -> bool {
    let Some(open) = &store.open else { return false };
    let Some(message) = store.find_message(message_id) else { return false };
    let Content::Photo { picture: Some(photo), .. } = &message.content else { return false };
    store.auth == Auth::Ready
        && open.chat_id == chat_id
        && !open.topic_list
        && message.chat_id == chat_id
        && message.can_be_saved
        && open.thread.as_ref().map_or(message.topic == 0, |t| t.topic != 0 && t.topic == message.topic)
        && store.file_path_if_ready(photo.file).is_some_and(|p| Path::new(p.as_ref()) == path)
}

impl Hotline {
    pub(in crate::ui) fn can_send_photo_sticker(&self, chat_id: i64, message_id: i64, path: &Path) -> bool {
        self.store.chats.get(&chat_id).is_some_and(|chat| {
            !chat.protected
                && !matches!(chat.kind, ChatKind::Secret { .. })
                && self.bottom_bar(chat) == BottomBar::Composer
                && source_matches(&self.store, chat_id, message_id, path)
        })
    }

    pub(in crate::ui) fn send_photo_as_sticker(
        &mut self,
        path: PathBuf,
        chat_id: i64,
        message_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_send_photo_sticker(chat_id, message_id, &path) {
            self.show_notice("Cannot send this photo as a sticker here.", cx);
            return;
        }
        let Some(open) = &self.store.open else { return };
        let epoch = open.epoch;
        let title = &self.store.chats[&chat_id].title;
        let destination = match &open.thread {
            Some(thread) => format!("{title} · {}", self.topic_name(chat_id, thread.topic)),
            None => title.to_string(),
        };
        let confirm =
            window.prompt(PromptLevel::Info, &format!("Send photo as a sticker to {destination}?"), None, &["Send", "Cancel"], cx);
        let td = self.store.td.clone();
        let directory = self.recorder.directory.clone();
        cx.spawn(async move |this, cx| {
            if confirm.await != Ok(0) {
                return;
            }
            let source = path.clone();
            let result = cx.background_executor().spawn(async move { encode(&source, &directory) }).await;
            this.update(cx, |this, cx| {
                if !Arc::ptr_eq(&td, &this.store.td)
                    || !this.store.window_is(chat_id, epoch)
                    || !this.can_send_photo_sticker(chat_id, message_id, &path)
                {
                    this.show_notice("Conversation or photo changed. Sticker wasn’t sent.", cx);
                    return;
                }
                // TDLib may still need the file after sendMessage returns.
                // The recorder sweeps these uploads after its usual grace period.
                let Ok((file, width, height)) = result else {
                    this.show_notice("Could not convert this photo to a sticker.", cx);
                    return;
                };
                let Ok((_, output)) = file.keep() else {
                    this.show_notice("Could not save the sticker for upload.", cx);
                    return;
                };
                let mut send = request(chat_id, &output, width, height);
                this.convo_decorate_send(&mut send);
                this.request_logged(send, cx);
                this.scroll_to_bottom(cx);
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_requires_original_topic_and_savable_photo() {
        let mut store = Store::new(crate::td::Td::start_demo().0);
        store.auth = Auth::Ready;
        store.open_thread(-100, crate::store::Thread::topic(7, 0));
        let path = Path::new("/photo.jpg");
        let message = store.parse_message(&json!({
            "id": 21, "chat_id": -100, "topic_id": {"@type": "messageTopicForum", "forum_topic_id": 7},
            "content": {"@type": "messagePhoto", "photo": {"sizes": [{"width": 800, "height": 600,
                "photo": {"id": 5, "local": {"is_downloading_completed": true, "path": path}}
            }]}}
        }));
        store.open.as_mut().unwrap().messages.push(message);
        assert!(source_matches(&store, -100, 21, path));
        assert!(!source_matches(&store, -200, 21, path));
        assert!(!source_matches(&store, -100, 21, Path::new("/other.jpg")));
        store.open.as_mut().unwrap().messages[0].topic = 8;
        assert!(!source_matches(&store, -100, 21, path));
        store.open.as_mut().unwrap().messages[0].topic = 7;
        store.open.as_mut().unwrap().messages[0].can_be_saved = false;
        assert!(!source_matches(&store, -100, 21, path));
    }

    #[test]
    fn local_sticker_is_webp_and_has_tdlib_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.jpg");
        image::RgbImage::new(160, 80).save(&source).unwrap();
        let (file, w, h) = encode(&source, dir.path()).unwrap();
        assert_eq!((w, h), (512, 256));
        assert_eq!(image::image_dimensions(file.path()).unwrap(), (w, h));
        assert!(file.as_file().metadata().unwrap().len() <= 512 * 1024);
        let send = request(123, file.path(), w, h);
        assert_eq!(send["chat_id"], 123);
        assert_eq!(
            send["input_message_content"]["sticker"],
            json!({
                "@type": "inputSticker", "sticker": {"@type": "inputFileLocal", "path": file.path()},
                "width": 512, "height": 256
            })
        );
        assert!(encode(file.path().with_extension("missing").as_path(), dir.path()).is_err());
    }
}
