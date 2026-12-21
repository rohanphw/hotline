# Hotline 0.3.2

## New

- **New logo**, in the app, the Dock and the installer.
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
  window, and hear a ringtone, a ringback tone and call sounds (switch in
  Settings → Notifications).

## Fixed

- **Hover and clicks feel immediate.** Rows in the chat list did not always
  redraw when the pointer moved over them, and every click, call frame,
  playing track or animation redrew the whole window. Each part of the window
  now redraws on its own.
- **⌘W closes the window** and leaves Hotline running, like other Mac apps.
  Click the Dock icon, press ⌘0 or click a notification to bring it back.
- Esc and swipes act on whatever is in front.
- Notifications arrive for other topics of the group you have open.

Everything from 0.3.1 is included.

## Not yet tested

This build passed the automated build and test suite and an independent code
review, and is signed and notarized. The following were **not** tested before
release:

- Nothing above was checked on screen in this build, and nothing was tried
  against a real Telegram account. That includes secret chats, posting
  stories, topics, screen sharing and the macOS screen-recording prompt.
- As before, no call has been made against a real account.

If something does not work, earlier versions remain available on the releases
page. To see slow frames, start Hotline from Terminal with
`HOTLINE_FRAME_LOG=4`.

## Updating

0.2.0 and later update themselves: accept the update when Hotline offers it,
or use Settings → General → Check for updates. From 0.1.0, download
`Hotline-0.3.2.dmg` below and drag it into Applications once.

Signed with a Developer ID and notarized by Apple.
Requires macOS 12 or later on Apple silicon.

## Known limitations

Watching live streams, shuffle for music, sending custom emoji and message
effects, emoji statuses, editing a posted story, and self-destructing photos
in secret chats are not implemented yet.
