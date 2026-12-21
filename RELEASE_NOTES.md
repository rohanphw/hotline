# Hotline 0.3.2

Hotline now supports forum topics, secret chats, stories, group video chats
and an optional Touch ID lock. Look for the new winking ghost in the Dock.

## Install or update

Requires macOS 12 or later on Apple silicon. On Hotline 0.2.0 or later, use
**Settings → General → Check for updates**. For a fresh install, or if you
tried a local 0.3.2 preview, quit Hotline, open `Hotline-0.3.2.dmg` and drag
Hotline into Applications. Replace the previous copy when prompted.

## Privacy and security

- **App lock** is off by default. Enable Touch ID in **Settings → Privacy
  and Security**. Click the lock in the chat header or press ⇧⌘L to lock
  immediately. Auto-Lock defaults to one minute of inactivity. You can
  also choose 5 minutes, 15 minutes, 1 hour or **Never**.
- **Never** keeps manual locking and authentication on launch. While app
  lock is enabled, notifications hide message previews and caller names.
  Calls continue while locked. You can unlock with your Mac password.
  App lock protects the interface and does not encrypt the local database.
- **Secret chats** support end-to-end encryption, key comparison and
  self-destruct timers. Start one from a profile or the new-chat dialog.

## Messaging and media

- **Forum topics** have separate histories, drafts, unread counts and
  notifications. Forward directly to a topic. Voice and video notes stay
  in the topic where recording started.
- **Attachments** open in a confirmation window. Check the destination,
  edit the caption or remove files before sending. Photo and document
  uploads now use the correct file format, including PDFs and JSON files.
  Right-click a failed message or attachment to resend it when Telegram allows.
- **Bots** now have Start and Menu controls, reply keyboards and inline
  buttons. Type `/` to filter commands, Tab to complete or click to send.
- **Reactions** reflect what Telegram allows on each message. Expand the
  picker for more choices, including custom emoji.
- **Photos** keep their proportions in chat. Right-click an open photo to
  save it, copy it, jump to its message or send it as a sticker. Copy Subject
  requires macOS 14 or later. Protected and secret chats limit these actions.
- **Stories** support viewing, replies, reactions, sharing and posting photos
  or videos. Animated stickers, custom emoji, Premium statuses and message
  effects now render in chats.
- **Video and music** play inside Hotline. Videos can start while downloading.
  Music supports a queue, seeking, speed controls and Mac media keys.
- **Calls** support starting group video chats, sharing a screen or window
  and watching live streams. Manage ringtones and call sounds in Settings.

## Mac improvements

- Close the window with ⌘W and return from the Dock or with ⌘0. ⌘Q quits. (#1)
- Keyboard navigation continues in read-only channels. Use ⌘L for the chat
  list, ⌘J for the composer and ⇧⌘[ or ⇧⌘] to switch folders. (#2)
- A floating date follows the conversation as you scroll. Hover over a
  timestamp for the full date and time. (#3)
- Returning focus to Hotline no longer restarts entrance animations. (#4)
- Notices appear above messages. Forwarding, screen sharing and story
  creation keep controls accessible in smaller windows.
- Automatic updates check the download checksum, signing identity and
  app version before replacing Hotline.

## Known limitations

The red heart reaction can appear as a white symbol in the message reaction button.

Bot web apps open in the browser. Embedded Mini Apps, bot payments, login
and contact or location sharing are unavailable. Live streams use the first
available video channel. Music shuffle, setting your own emoji status,
editing posted stories and self-destructing photos in secret chats are
not supported. Some emoji and effects require Telegram Premium.

## Verification

All 437 automated tests passed with the call engine and 434 passed without
it. The Touch ID capability check ran without a fingerprint prompt.
Fingerprint and password unlock, live calls, screen sharing, story posting
and the full keyboard-only workflow still need hands-on verification.
