# Hotline 0.3.0

## New

- **Calls.** One-to-one voice and video calls with the phone and camera
  buttons in a chat's header, an incoming-call screen, mute, camera on and
  off, and a compact bar when you go back to your chats. Group video chats:
  join from the group's header, see everyone in a grid with speaking
  indicators and video tiles, mute, share your camera, leave.
- **Groups and channels.** A chat info panel (⌘I) with members, shared
  details and admin tools; create a new chat, group or channel (⌘N); join and
  leave; pinned messages with a bar at the top of the chat; forwarding;
  mentions; comments on channel posts; `t.me` links open inside the app; more
  options when deleting.
- **Voice and video messages.** Play voice messages and round video messages
  inside the app, with a now-playing bar. Record your own from the composer:
  press the microphone button, or press and hold it to switch to video.
- **Link previews.** Links in messages show the site, title, description and
  image.
- **Trackpad swipes.** Swipe with two fingers to back out of settings, photos
  and chats, and to step through folders.

## Permissions

macOS will ask for the microphone the first time you call or record, and for
the camera the first time you use video. Hotline only uses them while a call
or a recording is in progress.

## Not yet tested

This build passed the automated build and test suite, and is signed and
notarized. The following were **not** tested before release:

- No call has been made against a real Telegram account: one-to-one voice,
  one-to-one video and group video chats are untested end to end. The call
  engine was only checked by connecting two copies of itself on one Mac.
- Recording and playing voice and video messages with a real microphone,
  camera and speakers, and the macOS permission prompts.
- Groups and channels, pinned messages, link previews and the other additions
  above were not checked on screen in this final build or against a real
  account.
- Trackpad swipes were not tried on a real trackpad.

If something does not work, 0.2.0 remains available on the releases page.

## Updating

0.2.0 updates itself: accept the update when Hotline offers it, or use
Settings → General → Check for updates. From 0.1.0, download
`Hotline-0.3.0.dmg` below and drag it into Applications once.

Signed with a Developer ID and notarized by Apple.
Requires macOS 12 or later on Apple silicon.

## Known limitations

Starting a new video chat, screen sharing and live streams in calls, a
ringtone for incoming calls, secret chats, stories, sticker and GIF pickers,
animated stickers and custom emoji, message effects, in-app playback of
videos and music, forum topics, chat folder editing, two-step verification
settings and the blocked users list are not implemented yet.
