# Changelog

All notable changes to Chigocord are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.6.0] - 2026-12-29

### Added

- What you are doing shows to others, as with Discord's own app: the game you are playing, found
  by its program with Discord's list of games, and what your programs say themselves (an editor,
  a music player) over Discord's local connection, with their details, pictures, buttons and
  time. It follows your account's "Display current activity as a status message", and Settings >
  Activity turns it on and off and hides games and programs one by one. With Discord's own app
  open too, what that app already tells is not told twice.
- A mini player: while you use another program, the stream you are watching, or the cameras in
  your call, go on in a small window in the bottom-right corner of the screen. It never takes the
  focus and stays out of what you share; drag it to move it, double-click it to come back, or
  close it until the next time you leave Chigocord. Settings > Overlay turns it off and sets its
  size.
- People's cameras: they show on their tiles in voice channels and in direct message calls. Only
  the cameras on screen are received. If one does not show, please report it with your `debug.log`.

### Changed

- Your own row in the member list shows your status and activity at once.

## [0.5.0] - 2026-12-22

### Added

- Mention people: type `@` in the message box for a list of the people and roles that match, with
  the arrows, Enter or Tab, or a click to pick one. The box shows the name, and the whole server
  is searched, not only who is on screen. Escape closes the list.
- Discord's sounds when someone comes into or leaves your call, and when you join or hang up.
  Settings > Notifications turns them off and sets their volume.
- What people are doing: under the name in the direct messages, as in the member list, and on
  profiles with the game, song or stream, its picture, details and the time it has been going on.
- Your status: online, idle, do not disturb or invisible from the menu over your name, and a
  custom status with an emoji that clears by itself when you say.
- Every option of your profile in Settings > Profiles: the name's style, banner color, profile
  colors, avatar decoration, nameplate and profile effect, besides what was there. Server
  Profiles has its own nickname, avatar, banner, pronouns and about me for each server. What
  needs Nitro says so.
- Profiles show their colors, name style and avatar decoration.
- Reply to messages: Reply in a message's menu, or the reply button over it, puts "Replying to"
  and the author's name over the message box. "@ ON" pings the author and a click turns it off;
  the X or Escape drops the reply. GIFs and stickers sent from the picker go as the reply too.
- Edit your messages in place: Edit Message in the menu, the pencil over the message, or Up in an
  empty message box. Enter saves, Shift+Enter starts a new line and Escape cancels; saving it
  empty asks to delete the message. The new text shows at once with "(edited)", and comes back
  as it was if Discord refuses the edit.
- Delete messages: Delete Message in the menu asks first, showing the message; Shift+click skips
  the question, and holding Shift over a message shows a red button that deletes it at once.
  With Manage Messages you can delete other people's messages in a server too.
- A reply whose message was deleted says "Original message was deleted", and the replies to an
  edited message show its new text.

### Fixed

- Streaming with AMD graphics cards could stop after the first pictures: the encoder's requests for
  more were lost and the stream waited for them forever. An encoder is now tried before the stream
  starts, and when one stops working the next one takes over without ending the stream.
- Streaming showed black in computers where Windows won't let a program duplicate the screen, such
  as those with two graphics cards, whatever the encoder: the screen is now read another way. A
  screen that was still when the stream began was black too, until something moved.
- Streams recover lost packets: the ones Discord's server asks for are sent again, and keyframes
  leave spread out instead of all at once.
- Your voice was cut at the quiet ends of words and in short pauses, and by a busy computer: the
  voice gate holds longer, and there is more audio ready to send. A microphone or speakers that
  are unplugged or stop answering are opened again.

### Changed

- The button over a hovered message is a small bar, as in Discord: add a reaction, reply, and
  edit your own messages. It stays up while the pointer is on it.

## [0.4.1] - 2026-12-12

### Fixed

- Starting Chigocord while it was already running, from the tray or another folder or version,
  opened a second copy. Now only one runs: starting it again brings the running one to the
  front, and Windows' start at sign-in leaves it where it is. Versions up to 0.4.0 are found
  by their window, so they are brought up too.

## [0.4.0] - 2026-12-11

### Added

- An overlay for playing on one screen, in Settings > Overlay: a small see-through window over
  the game shows who is in your call, lit while they talk, and new messages for a few seconds,
  without taking the focus or catching clicks. Its key (Ctrl+Shift+O, or one you choose) opens
  the chat in it to read and answer without leaving the game. It shows over games in
  borderless or windowed mode. Screen sharing and recordings leave it out, so the messages in
  it stay private.
- Chigocord in Spanish, Brazilian Portuguese, French, German, Italian, Polish, Russian and
  Turkish. It follows the language Windows is in, or the one chosen in Settings > Appearance,
  and switches without restarting. Dates and "5 minutes ago" times follow the language too.

### Fixed

- Code, mentions, links and emoji inside a spoiler showed uncovered, and a link right before a
  spoiler's closing `||` kept the spoiler open to the end of the message.

## [0.3.0] - 2026-12-11

### Added

- Log in with your email or phone number and password, as on discord.com, including the captcha
  Discord may ask for and two-factor authentication (authenticator app, text message or backup
  code). The QR code and a pasted token still work.
- Several accounts: add up to five and switch between them from your name at the bottom left or
  in Settings > My Account. Each token stays in the Windows Credential Manager, only the account
  in use is connected, and each keeps its own server folders.
- Settings > Profiles: change your display name, pronouns, avatar, banner (with Nitro) and about
  me with a live preview, and your nickname in each server. Pictures are cropped from the middle
  to their shape and scaled down before they are sent.
- Call notifications: incoming calls ring, flash the taskbar button, and while Chigocord is not
  in front show a small card in the bottom-right corner of the screen to accept or decline,
  without taking the focus or covering full-screen games. Calls you start ring back softly.
  Settings > Notifications turns each part off and sets the ringtone's volume.
- Ring the members of a group who are not in its call, one by one, from the call's view.
- Soundboard and voice reactions in calls: play your server's sounds or Discord's defaults,
  preview them alone, and send an emoji that floats up over your tile. Others' sounds and
  reactions show too; Settings > Voice & Video turns them off and sets the sounds' volume, and
  the people you muted stay silent.
- Your stream's preview pops out into a window of its own or full screen (double-click or F11).
- Watch other people's streams, with their sound, from the Watch Stream button on their tile in
  a voice channel or the LIVE mark in a call. The stream takes the stage and pops out into its
  own window or full screen.
- Files in messages can be downloaded: a file card with a download button, and a button over
  pictures and GIFs on hover. Downloads go to the Windows Downloads folder with their progress
  shown, and the finished file can be shown in Explorer.
- Discord's markdown in full: lists (`-`, `*` and numbered, nested), `-#` subtext, `>>>` quotes
  to the end of the message, masked links (`[text](https://…)`), spoilers that open on a click,
  and syntax colors in code blocks for the common languages.
- After an update, a "What's new" window lists the changes since the version last opened.
- While an update downloads, a toast at the bottom right shows "Updating Chigocord" with its
  percentage, then offers to restart into it.

### Changed

- Settings are a full page with categories (My Account, Profiles, Appearance, Voice & Video,
  Chat & GIFs, Notifications, Windows Settings, Updates) instead of a window over the chat;
  Escape or the X goes back.
- Your stream's preview is made at the size it is drawn instead of a 480-pixel thumbnail, 30
  times a second when it is big, on a thread of its own so the stream never waits for it, and
  shrinking averages the picture so small text stays readable. Nothing is made while no view
  shows it.
- A consistent spacing scale across the app: the chat, its header and the message box keep the
  same margin on both sides, and right-click menus, dialogs, reactions and the reaction picker
  have more room and one look.
- Lists (direct messages, friends) have faint alternating row colors.
- Banners fill the profile's frame at any shape, and a server profile's own banner is used.
- If GitHub's API is rate limited for the network, the updater reads the latest release from
  its page instead.

### Fixed

- The message box ran 24 points past the chat's right edge.

## [0.2.2] - 2026-12-11

### Added

- GIF, sticker and emoji picker in the message box. GIFs come from KLIPY (what Discord's own
  picker searches since Google shut down Tenor's API on 2026-06-30), Giphy with your own API key,
  and image boards searched by tags for animated posts: Danbooru, Safebooru, e926 and Konachan,
  plus Rule34.xxx and Gelbooru (with your account's API key), e621 and Xbooru, which are adult
  sites searched only in age-restricted channels and direct messages. Any other Gelbooru,
  Danbooru, e621 or Moebooru site can be added in Settings, under GIF search. Outside
  age-restricted channels boards return general-rated posts only, and posts with tags that
  sexualize minors are always dropped. Keys stay in the Windows Credential Manager.
- Stickers: your servers' stickers and Discord's own packs; a click sends one. Emojis from every
  server go into the message at the cursor. Without Nitro, other servers' stickers and emojis and
  animated emojis show dimmed and can't be picked; the reaction picker follows the same rules
  and now lists every server's emojis.
- Ctrl+Shift+V pastes only the text of the clipboard.

### Changed

- A paste takes one thing, the clipboard's latest: files, else a picture, else text (a copy from
  a spreadsheet arrives as its picture, as in Discord). Pasting a picture after some text, or
  text after a picture, replaces the earlier paste when nothing was typed in between, instead of
  sending both.

### Fixed

- Holding Ctrl+V on a picture attached it once per key repeat.

## [0.2.1] - 2026-12-11

### Added

- Zoom from 50% to 200% at Discord's levels: Ctrl+mouse wheel, Ctrl+Plus and Ctrl+Minus,
  Ctrl+0 to go back to 100%, or Zoom level in the settings. It is kept in `settings.json`, and a
  short note shows the new level.
- Ctrl+V of files copied in File Explorer attaches them, and Ctrl+C in the picture viewer copies
  the picture. A paste with no text box focused goes to the message box, as in Discord.

### Fixed

- Ctrl+C, Ctrl+X and Ctrl+V did nothing with the Windows clipboard, and neither did the menus'
  Copy Text, Copy Link and Copy ID: eframe was built without its clipboard support. Copying
  selected message text works too now.
- Links (in messages, Open in Browser) did not open: eframe was built without its links support.
- Pasting a picture with Ctrl+V into the message box.

### Security

- Only `http` and `https` links are opened; any other scheme in a message or embed (`file:`,
  `search-ms:` and the like) is ignored instead of being handed to Windows.

## [0.2.0] - 2026-12-10

### Added

- Friends: a Friends page on the home screen with Online, All, Pending and Blocked tabs, friend
  requests to accept, ignore or cancel, removing friends, unblocking, and Add Friend by username.
  The person menu adds, accepts and removes friends too.
- Per-person volume in calls, from 0 to 200%, in the person's right-click menu; kept in
  `settings.json`.
- Group DMs: add friends to a group from its header (up to 10 people), and the group's owner can
  remove people from the person menu.
- Automatic updates: Chigocord checks its GitHub releases, downloads a newer version, installs
  it only when it is signed by the release key built into Chigocord (ed25519) and matches its
  SHA-256, and runs it from the next start, with a button to restart now. It can be turned off
  in the settings. Versions before 0.2.0 have to be updated by hand once.
- Automatic gain control for the microphone (on by default).
- Reactions: click a reaction to add or take back yours, or pick any emoji (the server's own
  and the common ones, with search) from the button over a message, the chip after its
  reactions or its right-click menu, which also has six quick reactions.
- Profiles: the card shows the banner (or the profile color), pronouns, about me, member since
  and roles, with Message, Call and More; the picture opens large. View Full Profile adds the
  mutual servers and friends and the connected accounts.
- Blocking people (with a confirmation), calling them from their card or menu, and muting
  someone in a call for yourself only (kept in `settings.json`).
- Joining servers from an invite link or code (with a preview of the server) and leaving them
  (with a confirmation; not offered to the owner).
- Muting servers, channels and direct messages from their right-click menus, synced with
  Discord.
- Streams adapt to the network: when the server reports lost packets or frames back up, the
  bitrate goes down (to 30% at most) so the picture keeps its size and frame rate and stays
  whole, then climbs back once the network is clean.

### Fixed

- Microphone audio that came out choppy or robotic for others: the sender no longer waits on the
  microphone, a small jitter buffer absorbs uneven devices, sample rates are converted with a
  proper resampler, stereo microphones with one dead channel are handled, and the voice thread
  runs at high priority. The start of words is kept when the voice gate opens.
- Memory with many servers: text and picture textures are capped at 2048 pixels, only the open
  server's member list is kept and the server left is unsubscribed, the gateway's buffers shrink
  after big payloads, and messages arriving in channels in the background are trimmed sooner.
- Screen sharing with full-screen games: the capture duplicates the screen again after a
  full-screen switch or mode change, takes full-screen and HDR surfaces through
  `DuplicateOutput1`, recovers from graphics card resets, and logs what went wrong in
  `debug.log` instead of ending the stream or freezing silently.

## [0.1.0] - 2026-12-10

The first release.

### Added

- Native client on egui and OpenGL: servers, channels, direct messages and group DMs, with the
  last session painted from disk on the first frame while the gateway connects.
- QR login and token login; the token is kept in Windows Credential Manager; hCaptcha when
  Discord asks for it.
- Chat: history, live messages, edits, deletions, reactions, typing, replies, Discord markdown,
  embeds, stickers, GIFs (Tenor, Giphy, Imgur, Klipy), the picture viewer, uploads with drag and
  drop and paste, right-click menus, role colors, profile cards and the member list.
- Server folders, imported from Discord on the first run and kept locally.
- Voice in server channels and DM calls with DAVE end-to-end encryption, a voice gate, device
  pickers, an input sensitivity meter and RNNoise noise suppression.
- Go Live screen sharing of one or several screens, encoded to H.264 on NVENC, AMF, Quick Sync
  or the CPU, with DAVE encryption of every frame and a preview of what goes out.
- Voice channel view with a tile per person, and incoming call answers.
- Notification-area icon, start with Windows, and memory handed back to Windows when hidden or
  in the background.

[Unreleased]: https://github.com/Emanuel250YT/chigocord/compare/v0.6.0...HEAD
[0.6.0]: https://github.com/Emanuel250YT/chigocord/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/Emanuel250YT/chigocord/compare/v0.4.1...v0.5.0
[0.4.1]: https://github.com/Emanuel250YT/chigocord/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/Emanuel250YT/chigocord/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/Emanuel250YT/chigocord/compare/v0.2.2...v0.3.0
[0.2.2]: https://github.com/Emanuel250YT/chigocord/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/Emanuel250YT/chigocord/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/Emanuel250YT/chigocord/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Emanuel250YT/chigocord/releases/tag/v0.1.0
