# Hotline 0.3.4

See who read or reacted to a message, recognize photos in the chat list
and choose when Hotline installs an update.

## Message Info

Right-click a message you sent and choose **Message Info**. On macOS 14.4
and later, the menu also shows a summary before you open the details.

- **Private chats** show whether the message was read and the time it was
  opened when Telegram shares it.
- **Groups** show who read the message and when, where available. Forum
  topics use their own read markers. Channel posts show view counts.
- **Reactions** show names, emoji and timestamps when available. Choose
  **Show more reactions** to load the next page.

Telegram limits reader and reaction lists by chat, message age and privacy
settings. A sent message has reached Telegram. [Telegram does not report
delivery to individual devices](https://telegram.org/faq#q-what-do-the-check-marks-mean).

## Attachment previews

A small thumbnail now appears beside the caption in the chat list. A photo
you send in a private chat gets up to two lines of caption without the
extra “You” line or “Photo,” prefix.

Previews also support videos, GIFs, video notes, stickers and documents
with thumbnails. Secret chats and spoiler media keep their images hidden
in the chat list.

## You decide when to update

Starting with 0.3.4, automatic checks run shortly after launch and every
30 minutes while Hotline is running. If a check is overdue when you return,
Hotline catches up. A new version appears in a notification inside the app.

- **Update** downloads and verifies the offered version, then installs it
  and restarts Hotline. Finish any active call before updating.
- **Later** hides that version’s notification for the rest of the session.
  You can still install it from **Settings → General**.

## Install 0.3.4

Requires macOS 12 or later on Apple silicon. Use **Settings → General →
Check for updates** in your current version. To install manually, quit
Hotline, open `Hotline-0.3.4.dmg` and drag Hotline into Applications.

[Full changelog from 0.3.3](https://github.com/rohanphw/hotline/compare/v0.3.3...v0.3.4)
