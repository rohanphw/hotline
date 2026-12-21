# Hotline 0.3.2 (unreleased)

## New

- **App lock.** Enable Touch ID in Settings → Privacy and Security.
  Lock Hotline from the chat header or press ⇧⌘L. Auto-Lock defaults to
  one minute of inactivity. Choose 5 minutes, 15 minutes, 1 hour or Never.
  Never keeps launch and manual locking. Notification previews stay hidden
  while app lock is enabled. Calls continue while locked.

- **Winking ghost logo** in the app, the Dock and the installer.
- **Bot chats.** Use Start in an empty bot chat, open Menu or type `/` to
  find commands. Press Tab to complete a command or click it to send.
  Reply keyboards appear below the composer and inline buttons below messages.
- **Secret chats.** Start an end-to-end encrypted chat from someone's profile
  or the new-chat dialog. Compare the key picture, set a self-destruct timer,
  and end the chat for both sides when you delete it.
- **Stories.** A row of stories above the chat list, a full viewer with
  reactions, replies and sharing, and posting your own photo or video stories
  (they are converted to the size Telegram expects first).
- **Forum topics.** Groups with topics open as a topic list. Each topic has
  its own history, draft, unread count and typing line, and you can create,
  rename, close, pin and delete topics. Forwarding into such a group asks
  which topic.
- **Video and music in the app.** Videos open in a viewer and start playing
  while they download. Music plays in a bar above the chat with a playlist,
  seeking, playback speed and the Mac's media keys.
- **Animated stickers, custom emoji and effects.** Stickers and custom emoji
  move, GIFs play in place, and message effects play once. GIFs larger than
  3 MB wait for a click. Settings → General has a switch for looping stickers.
- **Calls.** Start or end a video chat in a group, share your screen or a
  window, watch live streams, and hear a ringtone and call sounds. Adjust
  sounds in Settings → Notifications.
- Insert custom emoji from the picker and send new private text messages
  with an effect. Some items require Telegram Premium.
- Press ⌘L for the chat list, ⌘J for the composer and ⇧⌘[ or ⇧⌘] to switch
  folders. Use ⇧F10 for the selected chat’s menu.

- Right-click an open photo to save it, show its message, copy it or send
  it as a sticker. Copy Subject uses on-device Vision on macOS 14 or later.
  Protected and secret chats only offer Show Message.
- Animated emoji statuses appear beside names when available.

- Review files before sending from the paperclip or a drag and drop. Edit
  the caption, check the destination or remove individual attachments.
- Right-click a failed text or media message and choose Resend when
  Telegram allows a retry.

## Fixed

- The reaction picker follows Telegram’s choices for each message. Expand
  the row to see more reactions, including available custom emoji stickers.
  Adding and removing a custom reaction preserves its Telegram ID.

- Forwarding keeps recipient rows spaced apart as the list scrolls.
  Screen sharing and story creation keep controls visible in small windows.
- Bot menus and reply keyboards use compact icons beside the paperclip.

- Photos and documents, including JSON files and PDFs, use the file format
  TDLib expects. Photo previews preserve their aspect ratio, including
  when older messages lack dimensions. Notices appear above message rows.
- Voice and video notes stay in the original conversation. Switching topics
  while a recording finishes cancels the send.
- Each forum topic has its own notification. Opening one topic leaves
  notifications for the others intact.
- Scroll back through history to see the date. Hover over a timestamp for
  the full date and time.
- Returning to the window preserves animation state. ⌘W hides Hotline and
  keeps your session running. The Dock icon and ⌘0 bring it back.
- Chat navigation keeps working in read-only channels. Escape dismisses
  the frontmost sheet or menu.
- Stalled videos offer a retry. Call frames and story progress no longer
  ask every chat column to redraw.
- Automatic updates check the GitHub release checksum and require the
  signed app version to match the release tag.

## Verification

This is a development build. Real-account calls, live streams, screen
sharing, posting stories and sending messages still need testing. No signed
or notarized installer has been prepared for this PR.

## Known limitations

Bot web apps open in the browser. Actions requiring Telegram mini app
integration, payments, login, contact or location sharing are unavailable.

Live streams play the first available video channel. Music shuffle, setting
your own emoji status, editing a posted story, self-destructing photos in secret chats
and changing the app language are unavailable.
