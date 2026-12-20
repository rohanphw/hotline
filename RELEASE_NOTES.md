# Hotline 0.1.0

The first public release of Hotline, a fast, native Telegram client for macOS
written in Rust.

## Highlights

- **Fast by construction.** GPU-rendered interface, virtualized chat and
  message lists, and Telegram's TDLib linked directly into a single
  self-contained app. No web view, no helper process.
- **Normal Telegram sign-in.** QR code or phone number, login code with
  resend, two-step verification with e-mail recovery, login e-mail, and
  sign-up for new numbers.
- **Chats.** Folders with unread counters, archive, pinned chats, drafts,
  typing indicators, online status, and search across chats and public
  usernames.
- **Messages.** Formatted text, replies, forwards, edits, deletes, reactions,
  polls, photos with an in-app viewer, videos, GIFs, stickers, files, voice
  and audio messages.
- **Markdown as you type**, with formatting shortcuts, and formatting
  preserved when you edit a sent message.
- **Premium.** Premium and verified badges, custom-emoji reactions and voice
  message transcription.
- **Notifications done properly.** Banners for unmuted chats and mentions,
  click to open the chat, cleared automatically once read, plus a Dock badge
  with your unread count.
- **True-black theme** and keyboard navigation.

## Install

Open `Hotline-0.1.0.dmg` and drag Hotline into Applications.
Requires macOS 12 or later on Apple silicon.

## Known limitations

Calls, secret chats, stories, sticker and GIF pickers, animated stickers and
custom emoji, message effects, in-app media playback, forum topics and
settings screens are not implemented yet.
