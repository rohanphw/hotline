<p align="center">
  <img src="assets/icon.png" width="128" alt="Hotline icon">
</p>

<h1 align="center">Hotline</h1>

<p align="center">A fast, native Telegram client for macOS, written in Rust.</p>

<p align="center">
  <img src="assets/screenshot.jpg" width="820" alt="Hotline showing a group chat">
</p>

Hotline is an independent, unofficial Telegram client. It is built for speed:
the interface is GPU-rendered with [GPUI](https://www.gpui.rs), lists are
virtualized, and Telegram's own [TDLib](https://core.telegram.org/tdlib) is
linked straight into the app. There is no web view, no helper process and no
server in between: one binary talks directly to Telegram.

## Install

Download the latest `Hotline-x.y.z.dmg` from
[Releases](../../releases), open it, and drag Hotline into Applications.

Requires macOS 12 or later on Apple silicon.

## Features

- **Sign in** with a QR code or phone number (formatted for your country as you type), login code (with resend),
  two-step verification password (with e-mail recovery), login e-mail and
  new-account sign-up
- **Chats**: folders, archive, pinned chats, unread and mention counters,
  drafts, typing indicators, online status, search across your chats and
  public usernames
- **Messages**: text with full formatting, replies, forwards, edits, deletes,
  reactions, polls, photos (with an in-app viewer), videos, GIFs, stickers,
  files, voice and audio messages, contacts, calls, service messages
- **Markdown** as you type: `**bold**`, `__italic__`, `` `code` ``,
  `~~strike~~`, `||spoiler||`, `[label](url)`, with ⌘B / ⌘I / ⇧⌘X / ⇧⌘M / ⇧⌘P
- **Sending**: text, replies, edits (↑ in an empty box edits your last
  message), files and photos by picker or drag and drop
- **Premium**: Premium emoji statuses, verified badges, custom-emoji reactions, voice
  message transcription; server-side Premium benefits (larger uploads, higher
  limits) apply automatically
- **Groups and channels**: chat info (⌘I), members and admin tools, creating
  chats, groups and channels (⌘N), pinned messages, forwarding, mentions,
  comments, and `t.me` links that open inside the app
- **Voice and video messages**: play them in the app, and record your own from
  the composer
- **Link previews** with site, title, description and image
- **Calls**: one-to-one voice and video calls, and group video chats with a
  participant grid, speaking indicators and video tiles; start or end a video
  chat, share your screen or a window, watch live streams and control call sounds
- **Stickers and GIFs**: a picker in the message field with recent stickers,
  your sets, search, saved GIFs and GIF search; animated stickers, custom
  emoji, GIFs that play in place, and message effects. Use Emoji to insert a
  custom emoji or Effects to send a private text message with an effect.
- **Video and music**: videos play in an in-app viewer and start before the
  download finishes; music plays in a bar above the chat with a playlist,
  seeking, speed and the Mac's media keys
- **Secret chats**: end-to-end encrypted chats with a key picture to compare,
  self-destruct timers, and no forwarding
- **Stories**: watch, react, reply and share; post your own photo or video
  stories and see who viewed them
- **Forum topics**: groups with topics open as a topic list, each with its own
  history, drafts and unread count; create and manage topics
- **Settings** (⌘,): edit your name, bio, username and photo; notification
  preferences; privacy rules; blocked users; two-step verification; chat
  folders; active devices; storage and cache
- **Automatic updates** check GitHub Releases shortly after launch and every
  four hours. Hotline verifies the download checksum, Developer ID, app
  identity and version before installing and restarting. Use Settings →
  General to change this preference or check manually.
- **Mac-native**: notifications with a Dock badge, keyboard navigation (⌘K
  search, ⌘L chat list, ⌘J composer, ⌥↑ / ⌥↓ switch chats, ⇧⌘[ / ⇧⌘]
  switch folders), ⌘W to close the window while Hotline keeps running,
  two-finger swipes, a true-black theme with
  quick, subtle animations (and a Reduce Motion switch)

### Not there yet

Live streams use the first available video channel. Music shuffle, setting
your own emoji status, editing a posted story, self-destructing photos in secret chats
and changing the app language are unavailable.

## Build from source

You need Xcode command line tools, Rust (the toolchain is pinned in
`rust-toolchain.toml`), TDLib, and CMake (the Opus codec for voice messages
is compiled from source):

```bash
brew install tdlib cmake
```

Telegram requires every app to identify itself with its own app key. Create
one at <https://my.telegram.org/apps>, then put it in an untracked `.env.local`
file in the project root:

```text
HOTLINE_API_ID=123456
HOTLINE_API_HASH=0123456789abcdef0123456789abcdef
```

The key is compiled into the binary. Without one, the app asks for it on first
launch instead.

```bash
cargo run --release
```

To explore the interface without an account, using fictional data:

```bash
cargo run --release -- --demo
```

### Calls

If you built the engine before live stream support, rerun
`scripts/calls-engine.sh` to rebuild FFmpeg with the broadcast codecs.
Use a separate `HOTLINE_CALLS_PREFIX` for each checkout because CMake
records the source directory.

Calls use Telegram's own media engine, built once into a cache outside the
project and linked into the app. Without it the app still builds, with the
call buttons hidden.

```bash
brew install cmake ninja meson pkg-config nasm opus libvpx jpeg-turbo
```

```bash
scripts/calls-engine.sh
```

The first run downloads and compiles WebRTC and its codecs, which takes a
while and about 1.5 GB in `~/Library/Caches/hotline-calls` (set
`HOTLINE_CALLS_PREFIX` to put it elsewhere). After that, `cargo build` picks
the engine up on its own. Everything runs inside the app; there is no helper
process. Set `HOTLINE_CALL_LOG` to a file path to capture the engine's log
for a call.

### Packaging

```bash
scripts/bundle.sh
```

builds `dist/Hotline.app`.

```bash
scripts/package.sh
```

builds, signs and packages `dist/Hotline-x.y.z.dmg`. It needs
[`dmgbuild`](https://pypi.org/project/dmgbuild/) and a Developer ID
certificate; set `NOTARY_PROFILE` to notarize. The icon and installer artwork
are generated from `assets/logo-source.svg` by `scripts/make_art.py`.

## How it is put together

| Path | What it does |
| --- | --- |
| `src/td.rs` | Bridge to TDLib's JSON interface; parses off the UI thread |
| `src/store.rs` | App state; TDLib updates are parsed once into compact structs |
| `src/ui/` | Views: login, sidebar, chat, shared widgets |
| `src/input.rs` | Text input with IME, selection and live markdown styling |
| `src/calls.rs`, `engine/` | Call media: a small C interface over the media engine |
| `src/update.rs` | Self-update from GitHub releases, with signature verification |
| `src/demo.rs` | Offline data source used by `--demo` |

Your session is stored locally in `~/Library/Application Support/Hotline`.

## License

MIT, see [LICENSE](LICENSE). Hotline links TDLib (Boost Software License 1.0),
OpenSSL (Apache License 2.0) and GPUI (Apache License 2.0).

Builds with calls also link, statically, tgcalls (LGPL 3.0), Telegram's WebRTC
fork (BSD 3-Clause), FFmpeg built in its LGPL 2.1 configuration, OpenH264
(BSD 2-Clause), dav1d (BSD 2-Clause), Opus (BSD 3-Clause), libvpx
(BSD 3-Clause), libjpeg-turbo (BSD-style) and RNNoise (BSD 3-Clause).
`scripts/calls-engine.sh` records the exact revisions and rebuilds all of them
from source, so the LGPL parts can be replaced and the app relinked.

Hotline is not affiliated with or endorsed by Telegram.
