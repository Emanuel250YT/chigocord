<div align="center">

<img src="assets/icon.png" width="104" alt="Chigocord logo">

# Chigocord

**A native Discord client for Windows, written in Rust.**<br>
No Electron, no Chromium, no JavaScript: one executable that opens in milliseconds.

[![CI](https://github.com/Emanuel250YT/chigocord/actions/workflows/ci.yml/badge.svg)](https://github.com/Emanuel250YT/chigocord/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/Emanuel250YT/chigocord?label=release&color=2ea043)](https://github.com/Emanuel250YT/chigocord/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Emanuel250YT/chigocord/total?color=2ea043)](https://github.com/Emanuel250YT/chigocord/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Windows 10 and 11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4?logo=windows&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-1.95%2B-CE422B?logo=rust&logoColor=white)

[**Download for Windows**](https://github.com/Emanuel250YT/chigocord/releases/latest) ·
[Website](https://chigocord.dev.ar/) ·
[Build from source](#build-from-source) ·
[Changelog](CHANGELOG.md)

<img src="docs/screenshots/chat.png" width="920" alt="Chigocord showing a server channel with an embed, a code block, mentions and a GIF, next to the member list">

</div>

> [!WARNING]
> **Unofficial.** Chigocord is not made or endorsed by Discord. Third-party clients are against
> Discord's Terms of Service and an account that uses one can be suspended. Use it at your own risk.

## Highlights

|  |  |
|---|---|
| **Native and fast** | egui on OpenGL, no browser engine. The window opens with your last session from disk while the gateway connects. |
| **Voice with end-to-end encryption** | Server voice channels and DM calls over DAVE, a voice gate, device pickers and RNNoise noise suppression. |
| **Go Live, several screens at once** | DXGI capture laid out in a grid and encoded to H.264 on the graphics card (NVENC, AMF, Quick Sync) or the CPU. |
| **Light on memory** | Only what is on screen is loaded; about 10 MB of the app's own data, and about 15 MB in the background. |
| **The chat you expect** | Discord markdown, replying, editing and deleting, embeds, GIFs, stickers, reactions, uploads with drag and drop, server folders. |

## Next to the Discord app

Measured on one Windows 11 PC (RTX 3080 Ti) with the same account logged in to both:

**21× less memory and 21× less disk space than the Discord app.**

|  | Chigocord | Discord app | Chigocord uses |
|---|---:|---:|---:|
| Memory with the window open | **82 MB** | 1,690 MB | **21× less** (−95%) |
| Size on disk | **25 MB** | 524 MB | **21× less** (−95%) |
| Processes | **1** | 6 | **6× fewer** (−83%) |
| Threads | **14** | 254 | **18× fewer** (−94%) |
| Window on screen with your last session | **0.27 s** | not measured | |
| Connected to Discord (READY) | **1.4 s** | not measured | |

Memory is the private memory summed over each app's processes: Chigocord a minute after it opened
with a channel on screen, the Discord app (1.0.9272) after four days open. Size on disk compares
`chigocord.exe` with Discord's `app-1.0.9272` folder. Chigocord's startup is the median of seven
`chigocord --bench` runs.

## Screenshots

<table>
  <tr>
    <td><img src="docs/screenshots/call.png" alt="A voice channel with four tiles and a live stream"></td>
    <td><img src="docs/screenshots/screen-share.png" alt="Choosing two screens and the stream quality before going live"></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/profile.png" alt="A profile card with status, activity and roles"></td>
    <td><img src="docs/screenshots/settings.png" alt="The settings page: categories at the left, Voice &amp; Video with device pickers, input sensitivity and noise suppression"></td>
  </tr>
</table>

## Download

1. Download `Chigocord-<version>-windows-x64.zip` from the
   [latest release](https://github.com/Emanuel250YT/chigocord/releases/latest) and extract it.
2. Run `chigocord.exe`. The executable is not signed, so Windows SmartScreen may warn you:
   choose **More info**, then **Run anyway**.
3. Log in by scanning the QR code with the Discord phone app (**Settings > Scan QR Code**), or
   paste a token.

Needs 64-bit Windows 10 or 11. The Visual C++ runtime is in the zip, so nothing else has to be
installed. Your login is kept in Windows Credential Manager and the cache in
`%LOCALAPPDATA%\Chigocord`; closing the window keeps Chigocord in the notification area.

From 0.2.0 on, Chigocord updates itself: it checks the GitHub releases, downloads a newer zip,
installs it only if it carries a valid ed25519 signature by the release key built into Chigocord
(and matches its SHA-256), and puts the new `chigocord.exe` in place for the next start. A toast
shows the download's percentage and then offers to restart (so does a green mark in the server
rail), and the first start of a new version lists what changed. It can be
turned off in **Settings > Updates**. The folder has to be writable, so keep it out of
`Program Files`.

## Features

### Chat

- Log in with email or phone and password (with Discord's captcha and two-factor
  authentication: authenticator app, text message or backup code), or with the QR code (scan
  with the Discord phone app), the same handshakes discord.com uses; the token is stored in
  Windows Credential Manager. Logging in with a pasted token also works.
- Up to five accounts, switched from your name at the bottom left; only the one in use is
  connected.
- Profile settings with a live preview: status and custom status, display name and its style,
  pronouns, avatar, banner, colors, avatar decoration, nameplate, profile effect and about me,
  and a separate profile for each server.
- Servers, categories and channels with permission-aware visibility, unread markers and mention
  badges; direct messages and group DMs.
- Message history with infinite "load older", live messages, edits, deletions, reactions and
  typing indicators; sending messages with optimistic display.
- Replying, editing and deleting, as in Discord. Reply (in a message's menu or the buttons over
  it) shows "Replying to" over the message box, with "@ ON" to ping the author or not; Escape
  drops it. Edit Message, or Up in an empty message box, edits your message in place: Enter
  saves, Escape cancels, and saving it empty asks to delete it. Delete Message asks first
  (Shift+click, or the red button over a message while Shift is held, skips the question); with
  Manage Messages it deletes other people's messages in a server too. A reply whose message was
  deleted says so.
- Discord markdown: bold, italics, underline, strikethrough, spoilers (click to show), inline
  code, code blocks with syntax colors, quotes and `>>>` quotes, headings, `-#` subtext, lists,
  links and masked links, user/role/channel mentions, custom emojis (jumbo when alone),
  timestamps. Replies, image attachments, files, embeds and stickers.
- Files and pictures download to the Downloads folder from a button on them, with progress.
- GIFs play: Tenor, Giphy, Imgur and Klipy links (Klipy through its animated WebP), GIF
  attachments, animated emojis and animated stickers (APNG and GIF; Lottie stickers show their
  name). Pictures are fetched only from Discord's CDN and proxy and the GIF hosts, with size and
  decoding limits.
- Clicking a picture or GIF opens it large over the chat, with copy, save and open in browser.
- Right-click menus on messages, links, pictures, channels, servers and people (copy text, link,
  ID); copy, cut, paste and select all in every text box.
- Mentions: `@` in the message box lists the people and roles that match, across the whole server.
- The member list of server channels and groups, grouped by role with online and offline
  sections, and everyone's status (online, idle, do not disturb) and activity.
- Names in the chat take the color of the person's highest colored role, as in Discord; the roles
  of authors seen only in history are asked for over the gateway.
- Clicking a name or picture (in the chat, the member list or a call) opens the person's profile
  card: banner, names, pronouns, what they are doing, about me, member since, roles, and Message, Call and More; the
  picture opens large, and View Full Profile shows mutual servers and friends and connected
  accounts. Right-clicking opens their menu (Message, Call, Mention, add or remove as a friend,
  Block, their volume or mute in a call, Copy ID).
- Reactions: click one to add or take back yours, or open the emoji picker (every server's
  emojis and the common ones, with search) from a message's hover button, its reactions or its
  menu.
- GIFs, stickers and emojis from the message box, as in Discord: the GIF picker searches KLIPY
  (what Discord's own picker uses since Google shut down Tenor's API), Giphy with your own key,
  and image boards for animated posts: Danbooru, Safebooru, e926, Konachan, and in
  age-restricted channels and direct messages Rule34.xxx and Gelbooru (with your account's API
  key), e621 and Xbooru. Any other Gelbooru, Danbooru, e621 or Moebooru site can be added in the
  settings. Outside age-restricted channels boards only return general-rated posts, and posts
  tagged with anything sexualizing minors are always left out. Stickers come from your servers
  and Discord's own packs; emojis from every server. Without Nitro, other servers' stickers and
  emojis and animated emojis show dimmed, as Discord does.
- Join servers from an invite link or code, leave them, and mute servers, channels and direct
  messages.
- Friends: the home screen lists friends online or all of them, pending requests (accept,
  ignore, cancel) and blocked people, and adds friends by username.
- Group DMs: add friends to a group from its header; the owner removes people from their menu.
- Sending images and any file: the `+` button, drag and drop onto the window, or Ctrl+V of a
  picture (a screenshot, an image copied in a browser) or of files copied in File Explorer. Up
  to 10 files per message, uploaded straight to Discord's storage with a progress bar.
- Ctrl+C, Ctrl+X and Ctrl+V work with the Windows clipboard everywhere: in text boxes, on
  selected message text, and Ctrl+C copies the picture open in the viewer. A paste with no box
  focused goes to the message box, as in Discord. A paste takes the clipboard's latest thing
  (files, else a picture, else text; Ctrl+Shift+V for just the text), and replaces the previous
  paste of the other kind if nothing was typed in between.
- Server folders: drag servers onto each other or into folders, rename and recolor them. The
  first run imports the folders from your Discord settings; after that they are kept locally
  (`folders.json`) and not synced back.

### Voice and screen sharing

- Join server voice channels, start calls in direct messages, answer or decline incoming calls,
  mute and deafen. The voice connection is end-to-end encrypted with DAVE, as Discord requires.
  A voice-activity gate sends audio only while you talk, and the people talking get a green ring.
  There is no echo cancellation, so use headphones. Settings pick the microphone and the
  speakers and set the input sensitivity against a live meter of your voice.
- Noise suppression (on by default): RNNoise, through the pure Rust `nnnoiseless`, takes steady
  noise such as a fan out of the microphone, and with it on the voice gate opens only for speech.
  Automatic gain control (on by default) evens out quiet and loud microphones.
- Each person in a call has their own volume, 0 to 200%, from their right-click menu.
- The microphone never holds up the voice sender: a small jitter buffer absorbs devices that
  deliver audio unevenly, rates are converted with `rubato`, and the voice thread runs at high
  priority. `debug.log` notes the microphone's format and any gaps.
- Clicking a voice channel joins it and shows its view: a tile for everyone in it (talking, muted,
  deafened, live) and the call's buttons.
- Discord's sounds play when someone comes into or leaves your call (fetched once from Discord's
  site; they are not part of this project).
- Incoming calls ring (a synthesized ringtone on the chosen speakers, and a soft ring back while
  you call someone), flash the taskbar button, and while Chigocord is not in front show a small
  card in the bottom-right corner of the screen, over other windows but without taking the focus,
  to accept or decline. Full-screen games and presentations are left alone. Each part can be
  turned off in Settings > Notifications.
- In a group call, the members who are not in it show faded with a ring button that calls them.
- Soundboard: the server's sounds and Discord's defaults from the call's buttons, with a preview
  you hear alone. Sounds played by others are mixed into the call on your speakers, and voice
  reactions (an emoji floating up over the person who sent it) show on everyone's tile. Both can
  be turned off, have their own volume, and follow the people you muted.
- Screen sharing (Go Live) in voice channels and calls, of one screen or several at once: the
  chosen monitors are captured with DXGI Desktop Duplication, laid out in a grid (two side by
  side, three or four in two rows) with the mouse pointer drawn in, and encoded to H.264 by the
  graphics card through Media Foundation: NVIDIA NVENC, AMD AMF or Intel Quick Sync, or the CPU
  when there is none. 720p30 to 1440p60. The stream has its own voice-gateway connection with
  DAVE end-to-end encryption of every frame, and never sends a frame in the clear when the call
  uses DAVE. A preview of what goes out shows in the voice channel's view, the call and the
  stream panel, made at the size it is drawn (on its own thread, 30 frames a second when big),
  and none is made while nothing shows it. It pops out into a window of its own or full screen.
  Full-screen games are captured too.
- Watch other people's streams: a Watch Stream button on their tile puts the stream on the
  stage, with everyone else in a strip under it, and it pops out into a window of its own or
  full screen. The viewer connection joins the stream's DAVE group, puts the RTP packets back
  into frames (out-of-order packets are waited for, lost frames ask for a keyframe), decodes
  H.264 with Windows' own Media Foundation decoder on a thread of its own and plays the
  stream's sound (Opus) over the call at the streamer's volume. Pictures are converted only at
  the size they are drawn, and none while nothing shows the stream.
- See people's cameras in voice channels and calls, over the call's own connection. The voice
  server is asked only for the cameras on screen, and pictures are made at the size they are drawn.
- Streams follow the network: lost packets in the server's reports, or frames backing up, lower
  the bitrate (never under 30%) so frames keep arriving whole at the same size and frame rate;
  it climbs back when the network is clean.

### Desktop and performance

- Runs in the notification area: closing the window keeps it connected (optional), and it can
  start with Windows, minimized. Settings live in `settings.json`.
- Settings as a full page in categories, as in Discord.
- One Chigocord at a time, whatever its version or folder: starting it again brings the running
  one to the front.
- In English, Spanish, Brazilian Portuguese, French, German, Italian, Polish, Russian and
  Turkish. It follows the language Windows is in, or the one chosen in Settings > Appearance,
  and switches at once. Only the language in use is read, the first time it is needed.
- An overlay for playing on one screen (Settings > Overlay, off by default): a small
  see-through window over the game shows who is in your call, lit while they talk, and new
  messages for a few seconds. It never takes the focus, lets clicks through, stays out of screen
  sharing and recordings, and only shows over full-screen programs if you like. A key
  (Ctrl+Shift+O, or your own) opens the chat in it to read and answer without leaving the game;
  the key again or Escape goes back. It is a
  window of its own, never injected into the game, so it shows over borderless and windowed
  games but not over exclusive full screen. While it is off nothing of it runs, and while it
  has nothing to show it has no window.
- What you are doing, for others to see (Settings > Activity): games are recognized by their
  program with Discord's own list, and programs that speak Discord's local RPC (named pipes
  `discord-ipc-0` to `9`) tell their details, pictures and buttons. It follows the account's
  option to share its activity: turned off, no program is looked at and no pipe is open.
- A mini player (Settings > Overlay): the stream you are watching, or the cameras in your call,
  in a small window over the others while Chigocord is not in front. It never takes the focus,
  stays out of what is captured, and can be dragged anywhere.
- Zoom from 50% to 200%, at Discord's levels: Ctrl+mouse wheel or Ctrl+Plus and Ctrl+Minus,
  Ctrl+0 to reset, or the settings; it is remembered.
- Light on memory: only the pictures on screen are loaded, and those not drawn for 20 seconds
  leave memory (the disk cache keeps them); animations are decoded at the size they are drawn
  with one texture each, and big GIFs a frame at a time as they play; messages far off screen
  are not laid out; only the 12 channels opened last keep their messages; screens are scaled
  straight from the graphics card's staging texture; and the segment heap hands freed memory
  back to Windows. Hidden in the notification area, or 30 seconds in the background (outside
  calls), unused memory goes back to Windows. On the author's PC: 82 MB a minute after opening
  and about 120 MB after browsing two dozen channels, most of it the OpenGL driver (Chigocord's
  own data is about 10 MB), and about 15 MB in the background.

## Status

Not yet: sending your camera, threads and forums, favorite GIFs, Lottie stickers, message notifications.

Screen sharing was tested locally (capture, layout and encoding with `--probe-stream`, NVENC and
the CPU encoder) but the Go Live protocol is written from the desktop client's behavior and other
open source clients; it is the part most likely to need fixes against Discord's servers.
`debug.log` (next to `settings.json`) records each stream connection, the DAVE transitions and
whether Discord's server reports receiving the video; it never holds tokens or keys. Attach it to
[bug reports](https://github.com/Emanuel250YT/chigocord/issues/new/choose).

Receiving cameras was tested against a simulated voice server, without end-to-end encryption, so
it may need fixes against Discord's too. Spotify's own integration (which goes through a linked
Spotify account) and programs that speak RPC over a WebSocket are not covered by the activity.

## Why it starts fast

- The window is native (egui on OpenGL), so there is no browser engine to boot.
- At launch, three things run in parallel: the window opens, the last session (servers,
  channels and recent messages) is read from disk, and the saved login is read and the gateway
  dialed on a background tokio runtime. The first frame already has content.
- The gateway speaks zlib-stream compressed JSON. Payloads are parsed into typed structs on the
  network threads, so the UI thread never parses JSON.
- Avatars, server icons and emojis are cached on disk and painted on the first frame of the
  next launch.

`chigocord --bench` measures the startup (window on screen, Discord's READY), writes the numbers
to `%LOCALAPPDATA%\Chigocord\startup.log` and exits.

## Build from source

You need Rust 1.95 or newer, Visual Studio 2022 with the C++ tools, and CMake (voice builds Opus
with it).

```bash
cargo run --release              # the client
cargo run --release -- --demo    # made-up content, no network, no login
cargo run --release -- --demo --demo-stage   # also --demo-share, --demo-live, --demo-settings [--settings-page voice], --demo-profile, --demo-mention, --demo-whats-new, --demo-update 42, --demo-login, --demo-mfa, --demo-switcher, --demo-unsaved, --demo-call-window, --demo-group-call, --demo-soundboard, --demo-voice-reactions, --demo-stream-window, --demo-watch, --demo-watch-window, --demo-cameras, --demo-mini, --demo-mini-cameras, --demo-mini-window (the real one, while another program is in front), --demo-overlay, --demo-overlay-chat, --demo-overlay-window (the real see-through window), --demo-reply, --demo-edit, --demo-delete, --demo-message-menu, --demo-message-actions, --demo-quiet, --language es, --probe-instance [secs] (would this start run or hand over?)
cargo run --release -- --bench   # measure startup and exit
cargo run --release -- --probe-stream out.h264 5 --all-screens   # capture and encode, no Discord
cargo run --release -- --probe-screen shot.png   # what screen capture sees on the main monitor
cargo run --release -- --probe-watch watched.png 3   # capture, encode, send and receive, decode: no Discord
cargo test
```

Release builds use fat LTO and are stripped; the executable is in `target/release/`.
`.cargo/config.toml` pins the Visual Studio 2022 CMake generator, because CMake 4.0 does not know
Visual Studio 2026. `build.rs` embeds the app manifest that turns on the segment heap.

Every push and pull request runs Clippy, the tests and a build on Windows
([CI](.github/workflows/ci.yml)); pushing a `v*` tag builds the release zip and publishes it
([Release](.github/workflows/release.yml)).

## Layout

- `src/discord/`: the protocol. `gateway.rs` (connection, zlib-stream, heartbeats, resume,
  voice states), `rest.rs` (messages, replies, edits and deletions, uploads, typing, read acks,
  call ringing),
  `remote_auth.rs` (QR login), `model.rs` (lenient serde models), `props.rs` (client
  properties).
- `src/session.rs`: the network side; the UI sends commands and receives events.
- `src/voice.rs`, `src/audio.rs`: calls. songbird runs the voice connection (voice gateway, UDP,
  DAVE, Opus); cpal opens the microphone and speakers and converts to and from 48 kHz; RNNoise
  cleans the microphone. `src/soundboard.rs` decodes soundboard sounds (symphonia) for the
  speakers' mix, `src/ringer.rs` synthesizes the ringtones, `src/chimes.rs`
  plays the sounds of people coming and going, and `src/attention.rs` flashes the
  taskbar button and places the incoming-call window.
- `vendor/songbird/`: songbird 0.6.1 with what receiving video needs (a call has one connection
  for both); `CHANGES.md` there lists every change.
- `src/activity/`: what the account is doing. `games.rs` (Discord's list of games, matched
  against the programs running, which `processes.rs` lists), `rpc.rs` (the local RPC server),
  `apps.rs` (the names and pictures of applications), `mod.rs` (what is told to Discord, and when).
- `src/instance.rs`: one Chigocord at a time (a named mutex, and an event a second start sets
  to bring the first to the front).
- `src/i18n.rs`, `locales/`: the languages. The interface's English text is the key
  (`t!("Mute")`, `t!("{name}'s stream", name = …)`), and each `locales/*.json` maps it to a
  translation; a test checks that every language has every text with the same blanks.
- `src/overlay.rs`, `src/ui/overlay.rs`: the overlay. The first holds its key
  (`RegisterHotKey`) and a hook on the window in front (`SetWinEventHook`) on one sleeping
  thread, tells full-screen programs apart, and places the window; the second draws the call,
  the new messages and the chat. `src/ui/mini.rs` is the mini player, placed by the first too.
- `src/stream/`: screen sharing. `capture.rs` (DXGI duplication, grid, scaling to NV12, pointer),
  `encoder.rs` (Media Foundation H.264 on NVENC, AMF, Quick Sync or the CPU), `rate.rs` (the
  bitrate against packet loss), `rtp.rs` (H.264
  RTP packets, RTCP sender reports and feedback, and the `_rtpsize` transport encryption),
  `connection.rs` (the stream's voice gateway, UDP and DAVE transitions), `mod.rs` (Go Live
  signalling, the capture thread and the preview). Watching: `watch.rs` (the viewer
  connection), `cameras.rs` (cameras, over the call's connection), `incoming.rs` (what both share),
  `receive.rs` (RTP back into H.264 frames, RTCP feedback), `decoder.rs` (Media Foundation H.264
  decoding).
- `src/settings.rs`, `src/tray.rs`: options, start with Windows, the notification-area icon.
- `src/accounts.rs`: the accounts kept on this PC (`accounts.json`; their tokens are in Credential
  Manager).
- `src/update.rs`: automatic updates from the GitHub releases (ed25519 signature and SHA-256
  checks, executable swap).
- `src/uploads.rs`, `src/downloads.rs`, `src/media.rs`, `src/folders.rs`: file uploads, downloads
  to the Downloads folder, GIF and sticker URLs, and the server folder layout.
- `src/captcha.rs`: the hCaptcha window Discord asks for at some logins, in a WebView2 child
  process.
- `src/state.rs`: servers, channels, read marks and messages; permission checks and sidebar order.
- `src/app.rs`, `src/ui.rs`, `src/markup.rs`, `src/highlight.rs`, `src/theme.rs`: the interface
  (`theme.rs` holds the colors and the spacing and radius scales); `src/ui/` holds calls and voice
  channel views, the member list, friends, profile cards, menus, replying, editing and deleting
  messages (`compose.rs`), the picture viewer, settings, the update toast, "What's new" and the
  screen picker.
- `src/cache.rs`, `src/images.rs`, `src/secrets.rs`: the startup snapshot, pictures (disk cache,
  texture cache, GIF player) and the token in Credential Manager.

Paths inside the crate are absolute (`crate::...`), never `super::`.

## Contributing

Issues and pull requests are welcome; read [CONTRIBUTING.md](CONTRIBUTING.md) first. Report
security problems privately, as [SECURITY.md](SECURITY.md) explains, and never paste a token
anywhere.

## License

[MIT](LICENSE). Discord is a trademark of Discord Inc.; this project is not affiliated with it.
