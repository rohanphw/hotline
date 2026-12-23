//! Music: audio files in a chat play in place through the audio engine, one
//! after another down the chat's list of tracks, with the now-playing bar,
//! the media keys and the system's Now Playing following along.

use std::path::PathBuf;

use crate::theme::px;
use gpui::{AnyElement, Context, ElementId, FontWeight, ObjectFit, Rgba, SharedString, div, img, prelude::*};
use serde_json::{Value, json};

use super::{
    BAR_HEIGHT, Hotline, Pending, Seek, Sound,
    controls::{Glyph, glyph, seek_bar},
    pause_glyph, ring, speed_label,
};
use crate::{
    media::playback::{
        self, Status,
        nowplaying::{Info, NowPlaying, Remote},
    },
    store::{Content, Message, Picture},
    theme,
    ui::widgets::*,
    util,
};

/// One track of a chat.
#[derive(Clone, Debug)]
pub struct Entry {
    pub message_id: i64,
    pub file: i32,
    pub title: SharedString,
    pub performer: SharedString,
    /// Seconds, as the message states it.
    pub duration: f64,
    pub cover: Option<Picture>,
}

impl Entry {
    pub fn of(message: &Message) -> Option<Entry> {
        let Content::Audio { title, performer, duration, file, cover, .. } = &message.content else { return None };
        Some(Entry {
            message_id: message.id,
            file: *file,
            title: title.clone(),
            performer: performer.clone(),
            duration: *duration as f64,
            cover: cover.clone(),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Repeat {
    #[default]
    Off,
    /// Back to the first track after the last.
    All,
    /// The same track again.
    One,
}

impl Repeat {
    fn next(self) -> Repeat {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }
}

/// The tracks of one chat, oldest first (the order they appear in).
#[derive(Default)]
pub struct Playlist {
    pub chat_id: i64,
    pub entries: Vec<Entry>,
    pub repeat: Repeat,
}

/// Add `more` to `entries`, keeping them in message order without repeats.
pub fn merge(entries: &mut Vec<Entry>, more: impl IntoIterator<Item = Entry>) {
    for entry in more {
        match entries.binary_search_by_key(&entry.message_id, |e| e.message_id) {
            Ok(at) => entries[at] = entry,
            Err(at) => entries.insert(at, entry),
        }
    }
}

/// The track after `current` when it ends (or Next is pressed).
pub fn after(entries: &[Entry], current: i64, repeat: Repeat) -> Option<&Entry> {
    if repeat == Repeat::One {
        if let Some(entry) = entries.iter().find(|e| e.message_id == current) {
            return Some(entry);
        }
    }
    entries.iter().find(|e| e.message_id > current).or_else(|| (repeat == Repeat::All).then(|| entries.first()).flatten())
}

/// What Previous does, `position` seconds into `current`.
#[derive(Debug, PartialEq)]
pub enum Back {
    /// Start this track over.
    Restart,
    Track(i64),
}

/// Past the first few seconds Previous starts the track over; before that
/// it goes to the track before.
pub fn before(entries: &[Entry], current: i64, position: f64, repeat: Repeat) -> Back {
    if position > 3. {
        return Back::Restart;
    }
    let earlier = entries.iter().rev().find(|e| e.message_id < current);
    let wrapped = (repeat == Repeat::All).then(|| entries.last()).flatten().filter(|e| e.message_id != current);
    match earlier.or(wrapped) {
        Some(entry) => Back::Track(entry.message_id),
        None => Back::Restart,
    }
}

/// The track the engine has loaded.
pub struct Now {
    pub chat_id: i64,
    pub entry: Entry,
    /// The media keys and Control Center, held while music is loaded.
    remote: Option<NowPlaying>,
}

impl Now {
    /// The system's Now Playing gets the next update in full (after a jump).
    pub fn forget_shown(&mut self) {
        if let Some(remote) = self.remote.as_mut() {
            remote.forget();
        }
    }
}

impl Hotline {
    fn music_entry(&self, message_id: i64) -> Option<(i64, Entry)> {
        let open = self.store.open.as_ref()?;
        let message = &open.messages[open.index_of(message_id)?];
        Some((message.chat_id, Entry::of(message)?))
    }

    /// Play/pause button of a track.
    pub(super) fn toggle_music(&mut self, message_id: i64, cx: &mut Context<Self>) {
        if self.player.pending_message() == Some(message_id) {
            return;
        }
        if self.player.music.as_ref().is_some_and(|m| m.entry.message_id == message_id) {
            match self.player.audio.snapshot().status {
                Status::Playing => self.player.audio.pause(),
                _ => {
                    self.hush_others(Sound::Music, cx);
                    self.player.audio.play();
                }
            }
            self.sync_now_playing();
            self.keep_ticking(cx);
            cx.notify();
            return;
        }
        let Some((chat_id, entry)) = self.music_entry(message_id) else { return };
        // The list starts as what is loaded of the chat; the rest of the
        // chat's tracks are asked for and join it.
        if self.player.playlist.chat_id != chat_id {
            self.player.playlist.entries.clear();
            self.player.playlist.chat_id = chat_id;
        }
        let loaded: Vec<Entry> = self.store.open.iter().flat_map(|o| o.messages.iter()).filter_map(Entry::of).collect();
        merge(&mut self.player.playlist.entries, loaded);
        self.fetch_playlist(chat_id, cx);
        self.begin_music(chat_id, entry, cx);
    }

    /// Ask for the chat's tracks (the newest hundred).
    fn fetch_playlist(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        let response = self.store.td.request(json!({
            "@type": "searchChatMessages", "chat_id": chat_id, "query": "", "from_message_id": 0,
            "offset": 0, "limit": 100, "filter": {"@type": "searchMessagesFilterAudio"},
        }));
        cx.spawn(async move |this, cx| {
            let Ok(found) = response.await else { return };
            this.update(cx, |this, cx| {
                if this.player.playlist.chat_id != chat_id {
                    return;
                }
                let entries: Vec<Entry> = found["messages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|message: &Value| this.store.parse_message(message))
                    .filter(|message| message.chat_id == chat_id)
                    .filter_map(|message| Entry::of(&message))
                    .collect();
                merge(&mut this.player.playlist.entries, entries);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn begin_music(&mut self, chat_id: i64, entry: Entry, cx: &mut Context<Self>) {
        self.hush_others(Sound::Music, cx);
        if entry.file == 0 {
            return;
        }
        match self.store.file_path_if_ready(entry.file) {
            Some(path) => {
                self.player.pending = None;
                self.player.audio.load_music(PathBuf::from(path.as_ref()), 0.);
                self.store.td.send(json!({"@type": "openMessageContent", "chat_id": chat_id, "message_id": entry.message_id}));
                let remote = match self.player.music.take() {
                    Some(mut now) => now.remote.take(),
                    None => None,
                };
                let remote = remote.or_else(|| Some(self.take_media_keys(cx)));
                self.player.music = Some(Now { chat_id, entry, remote });
                self.sync_now_playing();
            }
            None => {
                // Fetch it first; the timer starts it when it arrives.
                self.store.download(entry.file, 32);
                self.player.pending = Some(Pending::Music { chat_id, entry });
            }
        }
        self.keep_ticking(cx);
        cx.notify();
    }

    /// The system's media commands come to this window while music is loaded.
    fn take_media_keys(&mut self, cx: &mut Context<Self>) -> NowPlaying {
        let (tx, rx) = async_channel::unbounded();
        cx.spawn(async move |this, cx| {
            // Ends when the music stops and the sender goes with it.
            while let Ok(command) = rx.recv().await {
                if this.update(cx, |this, cx| this.remote_command(command, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        NowPlaying::start(tx)
    }

    fn remote_command(&mut self, command: Remote, cx: &mut Context<Self>) {
        let Some(id) = self.player.music.as_ref().map(|m| m.entry.message_id) else { return };
        let playing = self.player.audio.snapshot().status == Status::Playing;
        match command {
            Remote::Play if !playing => self.toggle_music(id, cx),
            Remote::Pause if playing => self.toggle_music(id, cx),
            Remote::Toggle => self.toggle_music(id, cx),
            Remote::Next => self.skip_music(true, cx),
            Remote::Previous => self.skip_music(false, cx),
            Remote::Seek(seconds) => {
                self.player.audio.seek(seconds);
                if let Some(now) = self.player.music.as_mut().and_then(|m| m.remote.as_mut()) {
                    now.forget();
                }
                self.sync_now_playing();
                cx.notify();
            }
            _ => {}
        }
    }

    /// Tell the system what is playing.
    pub(super) fn sync_now_playing(&mut self) {
        let snapshot = self.player.audio.snapshot();
        let Some(now) = self.player.music.as_mut() else { return };
        let Some(remote) = now.remote.as_mut() else { return };
        remote.show(Info {
            title: now.entry.title.to_string(),
            artist: now.entry.performer.to_string(),
            duration: if snapshot.duration > 0. { snapshot.duration } else { now.entry.duration },
            position: snapshot.position,
            playing: snapshot.status == Status::Playing,
        });
    }

    /// Forget the music (the engine is stopped by the caller, or reused).
    pub(super) fn stop_music(&mut self) {
        // Dropping the remote gives the media keys back.
        self.player.music = None;
        if matches!(self.player.seek, Some((Seek::Music(_), _))) {
            self.player.seek = None;
        }
    }

    /// The current track ended.
    pub(super) fn advance_music(&mut self, cx: &mut Context<Self>) {
        let Some(now) = self.player.music.as_ref() else { return };
        let (chat_id, current) = (now.chat_id, now.entry.message_id);
        let playlist = &self.player.playlist;
        let next = (playlist.chat_id == chat_id).then(|| after(&playlist.entries, current, playlist.repeat)).flatten().cloned();
        match next {
            Some(entry) if entry.message_id == current => {
                self.player.audio.seek(0.);
                self.player.audio.play();
                self.sync_now_playing();
            }
            Some(entry) => self.begin_music(chat_id, entry, cx),
            None => {
                // Stays in the bar, at the end, ready to play again.
                self.player.audio.pause();
                self.player.audio.seek(0.);
                self.sync_now_playing();
                cx.notify();
            }
        }
    }

    /// Next and Previous.
    fn skip_music(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(now) = self.player.music.as_ref() else { return };
        let (chat_id, current) = (now.chat_id, now.entry.message_id);
        let position = self.player.audio.snapshot().position;
        let playlist = &self.player.playlist;
        let target = if forward {
            // Next never repeats the same track.
            let repeat = if playlist.repeat == Repeat::One { Repeat::All } else { playlist.repeat };
            after(&playlist.entries, current, repeat).map(|e| Back::Track(e.message_id))
        } else {
            Some(before(&playlist.entries, current, position, playlist.repeat))
        };
        match target {
            Some(Back::Track(id)) => {
                if let Some(entry) = playlist.entries.iter().find(|e| e.message_id == id).cloned() {
                    self.begin_music(chat_id, entry, cx);
                }
            }
            Some(Back::Restart) => {
                self.player.audio.seek(0.);
                if let Some(remote) = self.player.music.as_mut().and_then(|m| m.remote.as_mut()) {
                    remote.forget();
                }
                self.sync_now_playing();
                cx.notify();
            }
            None => {}
        }
    }

    // -- the bubble -----------------------------------------------------------

    /// An audio file in a message: cover with play button, title, performer,
    /// and while it is the current track a bar to scrub along.
    pub(in crate::ui) fn music_row(&self, message: &Message, outgoing: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(entry) = Entry::of(message) else { return div().into_any_element() };
        let id = message.id;
        let accent: Rgba = if outgoing { theme::hex(0xffffff) } else { theme::accent() };
        let dim: Rgba = if outgoing { theme::out_dim() } else { theme::text_dim() };
        let rest: Rgba = if outgoing { theme::hexa(0xffffff, 0.3) } else { theme::hexa(0xffffff, 0.16) };
        let on_button: Rgba = if outgoing { crate::ui::appearance::current().out() } else { theme::hex(0xffffff) };

        let current = self.player.music.as_ref().is_some_and(|m| m.entry.message_id == id);
        let snapshot = current.then(|| self.player.audio.snapshot());
        let playing = snapshot.is_some_and(|s| s.status == Status::Playing);
        let waiting = self.player.pending_message() == Some(id);
        let ready = self.store.file_path_if_ready(entry.file).is_some();
        let progress = self.store.download_progress(entry.file).filter(|_| !ready);
        let length = snapshot.map(|s| s.duration).filter(|d| *d > 0.).unwrap_or(entry.duration);
        let fraction = match (self.player.seek, snapshot) {
            (Some((Seek::Music(dragged), at)), _) if dragged == id => at,
            (_, Some(snapshot)) => playback::fraction(snapshot.position, length),
            _ => 0.,
        };

        // The cover, if there is one, under the button's glyph.
        let cover: Option<AnyElement> = entry.cover.as_ref().and_then(|cover| {
            match (self.store.file_path(cover.file), cover.mini.clone()) {
                (Some(path), _) => Some(img(PathBuf::from(path.as_ref())).size_full().rounded_full().object_fit(ObjectFit::Cover).into_any_element()),
                (None, Some(mini)) => Some(img(mini).size_full().rounded_full().object_fit(ObjectFit::Cover).into_any_element()),
                (None, None) => None,
            }
        });
        let has_cover = cover.is_some();
        let glyph_color: Rgba = if has_cover { theme::hex(0xffffff) } else { on_button };
        let glyph: AnyElement = if playing {
            pause_glyph(glyph_color, 14.).into_any_element()
        } else if !ready && entry.file != 0 {
            icon(ic::DOWNLOAD, 20., glyph_color).into_any_element()
        } else {
            div().pl(px(2.)).child(icon(ic::PLAY, 20., glyph_color)).into_any_element()
        };
        let button = div()
            .id(ElementId::NamedInteger("music-play".into(), id as u64))
            .size(px(44.))
            .flex_none()
            .relative()
            .rounded_full()
            .overflow_hidden()
            .cursor_pointer()
            .bg(if outgoing { theme::hex(0xffffff) } else { theme::accent() })
            .hover(|s| s.opacity(0.9))
            .active(|s| s.opacity(0.75))
            .children(cover)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(has_cover, |shade| shade.bg(theme::hexa(0x000000, 0.35)))
                    .child(glyph),
            )
            .when(waiting || progress.is_some(), |button| {
                button.child(ring(progress.unwrap_or(0.).max(0.04), 2., glyph_color, 3.).absolute().top_0().left_0().size_full())
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_music(id, cx);
            }));

        let size = match &message.content {
            Content::Audio { size, .. } if *size > 0 && !ready => Some(util::file_size(*size)),
            _ => None,
        };
        let time: SharedString = match (snapshot, size) {
            (Some(_), _) => format!("{} / {}", util::duration((fraction as f64 * length).floor() as i32), util::duration(length.round() as i32)).into(),
            (None, Some(size)) => format!("{} · {size}", util::duration(entry.duration as i32)).into(),
            (None, None) => util::duration(entry.duration as i32).into(),
        };
        let detail: SharedString = if entry.performer.is_empty() { time } else { format!("{} · {time}", entry.performer).into() };
        let bar = current.then(|| {
            div().h(px(14.)).w(px(190.)).child(seek_bar(Seek::Music(id), fraction, None, accent.into(), rest.into(), false, cx).size_full())
        });

        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .py(px(2.))
            .child(button)
            .child(
                div()
                    .min_w_0()
                    .max_w(px(260.))
                    .flex()
                    .flex_col()
                    .child(div().truncate().font_weight(FontWeight::MEDIUM).child(entry.title.clone()))
                    .children(bar)
                    .child(div().truncate().text_size(px(12.5)).text_color(dim).child(detail)),
            )
            .into_any_element()
    }

    // -- the bar --------------------------------------------------------------

    /// The now-playing bar while music is loaded: previous, play, next, the
    /// track, time, repeat, speed, close.
    pub(super) fn render_music_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = self.player.music.as_ref()?;
        let snapshot = self.player.audio.snapshot();
        let playing = snapshot.status == Status::Playing;
        let length = if snapshot.duration > 0. { snapshot.duration } else { now.entry.duration };
        let id = now.entry.message_id;
        let fraction = match self.player.seek {
            Some((Seek::Music(dragged), at)) if dragged == id => at,
            _ => playback::fraction(snapshot.position, length),
        };
        let time: SharedString =
            format!("{} / {}", util::duration((fraction as f64 * length).floor() as i32), util::duration(length.round() as i32)).into();
        let (chat_id, message_id) = (now.chat_id, id);
        let repeat = self.player.playlist.repeat;

        let small = |id: &'static str| {
            div()
                .id(id)
                .size(px(28.))
                .flex_none()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(theme::overlay(0.07)))
                .active(|s| s.opacity(0.7))
        };
        let previous = small("music-previous").child(glyph(Glyph::Previous, 16., theme::text_dim())).on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.skip_music(false, cx);
        }));
        let next = small("music-next").child(glyph(Glyph::Next, 16., theme::text_dim())).on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.skip_music(true, cx);
        }));
        let toggle = div()
            .id("music-toggle")
            .size(px(28.))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(theme::accent())
            .hover(|s| s.opacity(0.9))
            .active(|s| s.opacity(0.75))
            .child(if playing {
                pause_glyph(theme::hex(0xffffff), 10.).into_any_element()
            } else {
                div().pl(px(1.)).child(icon(ic::PLAY, 14., gpui::white())).into_any_element()
            })
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_current(cx);
            }));
        let repeat_button = small("music-repeat")
            .relative()
            .child(glyph(Glyph::Repeat, 16., if repeat == Repeat::Off { theme::text_faint() } else { theme::accent() }))
            .when(repeat == Repeat::One, |b| {
                b.child(
                    div()
                        .absolute()
                        .right(px(3.))
                        .bottom(px(2.))
                        .text_size(px(8.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme::accent())
                        .child("1"),
                )
            })
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.player.playlist.repeat = this.player.playlist.repeat.next();
                cx.notify();
            }));
        let speed = div()
            .id("music-speed")
            .h(px(24.))
            .min_w(px(38.))
            .px(px(8.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::field())
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if (self.player.audio.speed() - 1.).abs() < 0.01 { theme::text_dim() } else { theme::accent() })
            .cursor_pointer()
            .hover(|s| s.bg(theme::raised()))
            .active(|s| s.opacity(0.7))
            .child(speed_label(self.player.audio.speed()))
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.cycle_speed(cx);
            }));

        let bar = div()
            .id("now-playing")
            .flex_none()
            .h(px(BAR_HEIGHT))
            .relative()
            .pl(px(8.))
            .pr(px(8.))
            .gap(px(6.))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(theme::hairline())
            .cursor_pointer()
            .hover(|s| s.bg(theme::overlay(0.025)))
            .child(previous)
            .child(toggle)
            .child(next)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl(px(4.))
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .child(div().truncate().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(now.entry.title.clone()))
                    .when(!now.entry.performer.is_empty(), |row| {
                        row.child(div().truncate().text_size(px(12.5)).text_color(theme::text_dim()).child(now.entry.performer.clone()))
                    }),
            )
            .child(div().flex_none().text_size(px(12.)).text_color(theme::text_faint()).child(time))
            .child(repeat_button)
            .child(speed)
            .child(icon_button("now-playing-close", ic::CLOSE, 28.).on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.stop_playback(cx);
            })))
            // Progress along the bottom edge; it can be dragged.
            .child(
                div().absolute().left_0().bottom(px(-6.)).w_full().h(px(12.)).child(
                    seek_bar(Seek::Music(id), fraction, None, theme::accent().into(), theme::overlay(0.0).into(), false, cx)
                        .size_full(),
                ),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.store.open.as_ref().is_none_or(|o| o.chat_id != chat_id || o.thread.is_some()) {
                    this.select_chat(chat_id, window, cx);
                }
                this.jump_in_open(message_id, cx);
            }));
        Some(bar.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: i64) -> Entry {
        Entry { message_id: id, file: id as i32, title: format!("Track {id}").into(), performer: "".into(), duration: 60., cover: None }
    }

    fn ids(entries: &[Entry]) -> Vec<i64> {
        entries.iter().map(|e| e.message_id).collect()
    }

    #[test]
    fn the_list_is_in_chat_order_without_repeats() {
        let mut list = Vec::new();
        merge(&mut list, [entry(30), entry(10)]);
        assert_eq!(ids(&list), [10, 30]);
        // What the search finds comes newest first and overlaps.
        merge(&mut list, [entry(50), entry(30), entry(20), entry(10)]);
        assert_eq!(ids(&list), [10, 20, 30, 50]);
    }

    #[test]
    fn tracks_advance_down_the_chat() {
        let list: Vec<Entry> = [10, 20, 30].into_iter().map(entry).collect();
        let next = |current, repeat| after(&list, current, repeat).map(|e| e.message_id);
        assert_eq!(next(10, Repeat::Off), Some(20));
        assert_eq!(next(20, Repeat::Off), Some(30));
        assert_eq!(next(30, Repeat::Off), None);
        // Repeating the list goes round; repeating one plays it again.
        assert_eq!(next(30, Repeat::All), Some(10));
        assert_eq!(next(20, Repeat::One), Some(20));
        // A track that has gone from the list still has a successor.
        assert_eq!(next(15, Repeat::Off), Some(20));
        assert_eq!(after(&[], 1, Repeat::All).map(|e| e.message_id), None);
    }

    #[test]
    fn previous_restarts_or_goes_back() {
        let list: Vec<Entry> = [10, 20, 30].into_iter().map(entry).collect();
        assert_eq!(before(&list, 20, 1., Repeat::Off), Back::Track(10));
        // Some way in: back to the start of the same track.
        assert_eq!(before(&list, 20, 12., Repeat::Off), Back::Restart);
        // The first track has nothing before it unless the list repeats.
        assert_eq!(before(&list, 10, 0.5, Repeat::Off), Back::Restart);
        assert_eq!(before(&list, 10, 0.5, Repeat::All), Back::Track(30));
        assert_eq!(before(&[entry(10)], 10, 0.5, Repeat::All), Back::Restart);
    }

    #[test]
    fn repeat_cycles() {
        assert_eq!(Repeat::Off.next(), Repeat::All);
        assert_eq!(Repeat::All.next(), Repeat::One);
        assert_eq!(Repeat::One.next(), Repeat::Off);
    }

    #[test]
    fn tracks_are_read_from_audio_messages() {
        let mut store = crate::store::Store::new(crate::td::Td::start_demo().0);
        let message = store.parse_message(&json!({
            "@type": "message", "id": 7, "chat_id": 5, "sender_id": {"@type": "messageSenderUser", "user_id": 2},
            "content": {"@type": "messageAudio", "caption": {"text": ""}, "audio": {
                "duration": 125, "title": "", "performer": "The Tones", "file_name": "sine.m4a",
                "album_cover_thumbnail": {"format": {"@type": "thumbnailFormatJpeg"}, "width": 90, "height": 90,
                    "file": {"id": 41, "size": 900, "local": {"path": ""}}},
                "audio": {"id": 40, "size": 2_000_000, "local": {"path": ""}},
            }},
        }));
        let entry = Entry::of(&message).expect("an audio message");
        // No title: the file name stands in.
        assert_eq!(entry.title, "sine.m4a");
        assert_eq!(entry.performer, "The Tones");
        assert_eq!(entry.duration, 125.);
        assert_eq!((entry.file, entry.cover.map(|c| c.file)), (40, Some(41)));
        let Content::Audio { size, .. } = message.content else { panic!() };
        assert_eq!(size, 2_000_000);
    }
}
