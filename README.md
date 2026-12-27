<p align="center">
  <img src="assets/icon.png" width="128" alt="Hotline icon">
</p>

<h1 align="center">Hotline</h1>

<p align="center">A fast, native Telegram client for macOS, written in Rust.</p>

<p align="center">
  <a href="https://github.com/rohanphw/hotline/releases/latest">Download for Apple silicon</a> ·
  <a href="RELEASE_NOTES.md">Release notes</a> ·
  <a href="#keyboard-shortcuts">Keyboard shortcuts</a> ·
  <a href="#build-from-source">Build from source</a>
</p>

Hotline is an independent, unofficial Telegram client for Apple silicon Macs.
It renders the interface with [GPUI](https://www.gpui.rs) and connects directly
to Telegram through [TDLib](https://core.telegram.org/tdlib).

<p align="center">
  <img src="assets/screenshot.jpg" width="820" alt="Hotline showing a group chat">
</p>

## Install or update

Requires **macOS 12 or later on Apple silicon**. The release includes the call
engine and is signed with Developer ID and notarized by Apple.

1. Download the `.dmg` from the [latest release](https://github.com/rohanphw/hotline/releases/latest).
2. Open the disk image and drag Hotline into Applications.
3. Launch Hotline and sign in with a QR code or your phone number.

**Already using Hotline?** With automatic checks enabled, Hotline checks
GitHub shortly after launch and every 30 minutes while running. A new release
appears in a toast. Choose **Update** to download, verify, install and restart,
or **Later** to dismiss that version for this session. You can return to
**Settings → General** to install it, check manually or turn off automatic checks.

Hotline verifies the download checksum, signing identity, app identifier and
version before installing. If you tried a local preview with the same version
number, quit Hotline and replace the copy in Applications manually.

## Messaging

- **Accounts** — Open **Settings → Account** to add another Telegram account
  or switch between accounts. Chats, drafts and media stay separate. The
  Dock badge combines unread counts across accounts.
- **Chats and topics** — Organize chats in folders, pin or archive them, and
  search conversations and public usernames. Forum topics keep separate
  histories, drafts, unread counts and notifications. Recordings stay in
  the topic where you started them.
- **Messages** — Reply, edit, forward to a chat or topic, vote in polls and
  comment on channel posts. Press ↑ in an empty composer to edit your last
  message. Hover over a timestamp for the full date and time.
- **Message menu** — Right-click to see readers and reactions in a submenu,
  translate text, copy a message link or report spam where Telegram allows it.
  Telegram does not provide per-device delivery receipts.
- **Selection and forwarding** — Right-click and choose **Select**, then
  click more messages or Shift-click a range. Right-click the selection to
  copy, forward or delete. Review recipients, sender names and captions
  before forwarding to multiple chats or topics.
- **Scheduling** — Right-click Send to schedule a message or send silently.
  Eligible private chats also offer **Send when online**. Use the clock by
  the composer to reschedule, send now or cancel.
- **Quote a passage** — Drag over text in a message or caption and right-click
  the highlight. Choose **Quote** to reply to that passage, **Reply** for the
  entire message or **Copy Selected Text** (⌘C) to copy just the selection.
  Check the quote above the composer before sending. Escape clears a selection.
- **Attachments** — Drag files into a chat or use the paperclip. Review the
  destination, remove files or add a caption before sending. Right-click
  failed messages or uploads to retry when Telegram allows it. In the chat
  list, a small thumbnail appears next to the caption when available.
- **Bots** — Open the bot menu or type `/` to filter commands. Press Tab to
  complete a command. Type `@gif cats` to search inline, or open a Mini App
  from a bot button. Review login, sharing and Stars payment requests before
  confirming them.
- **Stickers and reactions** — Search sticker sets and GIFs, play animated
  stickers, use custom emoji and send message effects. The reaction picker
  shows choices available for the message. Some require Telegram Premium.
- **Groups and channels** — Create groups and channels, manage members and
  topics, pin messages and follow `t.me` links inside Hotline.

### Telegram links

**Settings → General → Telegram Links** shows which app macOS uses for
`tg://` links, the ones web pages use to open a Telegram app. Choose Hotline,
another installed Telegram app or **Ask Every Time**. Nothing changes until you
choose, and macOS may ask you to confirm.

Ask Every Time makes Hotline the default app, then lists your installed
Telegram apps for each link. The link goes only to the app you pick. If App
Lock is on, Hotline asks after you unlock it. If you switch accounts before
choosing, the link is dropped.

When Hotline receives a `tg://` link it can't open, it offers your other
installed Telegram apps, with Cancel first. The link goes nowhere unless you
pick one.

Links to `t.me` are ordinary web links. macOS opens them in your browser or an
associated app, and Hotline never changes your default browser. To open one in
Hotline, copy it and choose **Open** next to **Open a copied link**.
Pages on `t.me` also offer a button that uses a `tg://` link.

## Media and calls

- Right-click an open photo to save it, copy it, jump to the original message
  or send it as a sticker. Copy Subject requires macOS 14 or later. Protected
  content and secret chats restrict some actions.
- Record voice and video notes, play videos while they download and control
  the music queue with the Mac’s media keys. Premium users can transcribe
  voice messages. Custom emoji statuses appear alongside names.
- Post photo and video stories, see who viewed them, and reply or react to stories.
- Make voice and video calls, start group video chats, share a screen or
  window and watch live streams. Configure ringtones and call sounds in Settings.

## Privacy and security

Enable **App Lock** in **Settings → Privacy and Security** to unlock Hotline
with Touch ID or your Mac password. Press ⇧⌘L to lock immediately. Auto-Lock
defaults to one minute of inactivity. Choose 5 minutes, 15 minutes, 1 hour
or **Never** to change it. Never leaves manual locking and authentication
at launch enabled.

With App Lock enabled, notifications hide message previews and caller names.
Calls continue while locked. App Lock protects the interface. It does not
encrypt the local database in `~/Library/Application Support/Hotline`.

Start a **secret chat** from a profile or the new-chat dialog for end-to-end
encryption, key comparison and self-destruct timers. In Settings you can
also manage two-step verification, active devices, blocked users and storage.

## Keyboard shortcuts

| Action | Shortcut |
| --- | --- |
| Search / new chat | ⌘K / ⌘N |
| Find in chat (Enter older, ⇧Enter newer, Escape closes) | ⌘F |
| Chat info (outside the composer) | ⌘I |
| Focus chat list / composer | ⌘L / ⌘J |
| Previous / next chat, including read-only channels | ⌥↑ / ⌥↓ or ⌃⇧Tab / ⌃Tab |
| Reply to previous / next message (past the newest cancels) | ⌘↑ / ⌘↓ |
| Edit your last message (empty composer) | ↑ |
| Previous / next folder | ⇧⌘[ / ⇧⌘] |
| Open chat menu | ⇧F10 |
| Open settings | ⌘, |
| Zoom in / out / actual size | ⌘+ / ⌘− / ⌘0 |
| Lock Hotline when App Lock is enabled | ⇧⌘L |
| Close / reopen the window without quitting | ⌘W / ⌘0 |
| Quit Hotline | ⌘Q |

In the composer:

| Action | Shortcut |
| --- | --- |
| New line | ⇧Enter or ⌥Enter |
| Bold / italic / underline | ⌘B / ⌘I / ⌘U |
| Strikethrough / monospace / spoiler | ⇧⌘X / ⇧⌘M / ⇧⌘P |
| Quote | ⇧⌘. |
| Add, change or remove a link | ⇧⌘K |
| Clear formatting | ⇧⌘N |
| Undo / redo | ⌘Z / ⇧⌘Z |

You can also reopen the window from the Dock. Swipe left with two fingers
over a message to reply to it. In the composer, format text
with `**bold**`, `__italic__`, `` `code` ``, `~~strike~~`, `||spoiler||` and
`[label](url)`. When the text has links, the bar above the composer picks the
previewed link, places it above or below the text, sets its media size or
turns the preview off. Editing a message keeps its preview settings.

## Known limitations

Mini Apps do not yet support full screen or embedded checkout. Hotline
supports Stars invoices in bot chats. Other payment providers may require
a browser or an official Telegram app. Bot location requests use coordinates
you enter manually.

Hotline opens links to chats, posts, profiles and invitations. It does not open
bot start, sticker set, proxy, share or login links from other apps. While
locked it keeps only the latest link.

Hotline does not yet support music shuffle, editing published stories,
self-destructing photos in secret chats or changing the interface language.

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

### Tests

Run the default suite with the engine selected by your build environment.
To exercise the build without calls, point Cargo at an empty directory.

```bash
cargo test --locked
HOTLINE_CALLS_PREFIX="$(mktemp -d)" cargo test --locked
```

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
