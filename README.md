# Chigocord

A native Discord client written in Rust. No Electron, no Chromium, no JavaScript: one small
executable that opens in milliseconds.

> **Unofficial.** Chigocord is not made or endorsed by Discord. Third-party clients are against
> Discord's Terms of Service and an account that uses one can be suspended. Use it at your own risk.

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

## Features

- QR login (scan with the Discord phone app), the same handshake discord.com uses; the token is
  stored in Windows Credential Manager. Logging in with a pasted token also works.
- Servers, categories and channels with permission-aware visibility, unread markers and mention
  badges; direct messages and group DMs.
- Message history with infinite "load older", live messages, edits, deletions, reactions and
  typing indicators; sending messages with optimistic display.
- Discord markdown: bold, italics, underline, strikethrough, spoilers, inline code, code
  blocks, quotes, headings, links, user/role/channel mentions, custom emojis (jumbo when alone),
  timestamps. Replies, image attachments, files, embeds and stickers.
- GIFs play: Tenor, Giphy, Imgur and Klipy links (Klipy through its animated WebP), GIF
  attachments, animated emojis and animated stickers (APNG and GIF; Lottie stickers show their
  name). Pictures are fetched only from Discord's CDN and proxy and the GIF hosts, with size and
  decoding limits.
- Clicking a picture or GIF opens it large over the chat, with copy, save and open in browser.
- Right-click menus on messages, links, pictures, channels, servers and people (copy text, link,
  ID); copy, cut, paste and select all in every text box.
- The member list of server channels and groups, grouped by role with online and offline
  sections, and everyone's status (online, idle, do not disturb) and activity.
- Names in the chat take the color of the person's highest colored role, as in Discord; the roles
  of authors seen only in history are asked for over the gateway.
- Clicking a name or picture (in the chat, the member list or a call) opens the person's profile
  card: names, status, activity, roles and a Message button. Right-clicking opens their menu
  (Message, Mention, Copy ID).
- Sending images and any file: the `+` button, drag and drop onto the window, or paste an image
  with Ctrl+V. Up to 10 files per message, uploaded straight to Discord's storage with a
  progress bar.
- Server folders: drag servers onto each other or into folders, rename and recolor them. The
  first run imports the folders from your Discord settings; after that they are kept locally
  (`folders.json`) and not synced back.
- Voice: join server voice channels, start calls in direct messages, answer or decline incoming
  calls, mute and deafen. The voice connection is end-to-end encrypted with DAVE, as Discord
  requires. A voice-activity gate sends audio only while you talk, and the people talking get a
  green ring. There is no echo cancellation, so use headphones. Settings pick the microphone and
  the speakers and set the input sensitivity against a live meter of your voice.
- Noise suppression (on by default): RNNoise, through the pure Rust `nnnoiseless`, takes steady
  noise such as a fan out of the microphone, and with it on the voice gate opens only for speech.
- Clicking a voice channel joins it and shows its view: a tile for everyone in it (talking, muted,
  deafened, live) and the call's buttons.
- Screen sharing (Go Live) in voice channels and calls, of one screen or several at once: the
  chosen monitors are captured with DXGI Desktop Duplication, laid out in a grid (two side by
  side, three or four in two rows) with the mouse pointer drawn in, and encoded to H.264 by the
  graphics card through Media Foundation: NVIDIA NVENC, AMD AMF or Intel Quick Sync, or the CPU
  when there is none. 720p30 to 1440p60. The stream has its own voice-gateway connection with
  DAVE end-to-end encryption of every frame. A preview of what goes out shows in the voice
  channel's view, the call and the stream panel.
- Runs in the notification area: closing the window keeps it connected (optional), and it can
  start with Windows, minimized. Settings live in `settings.json`.
- Light on memory: only the pictures on screen are loaded, and those not drawn for 20 seconds
  leave memory (the disk cache keeps them); animations are decoded at the size they are drawn
  with one texture each, and big GIFs a frame at a time as they play; messages far off screen
  are not laid out; only the 12 channels opened last keep their messages; screens are scaled
  straight from the graphics card's staging texture; and the segment heap hands freed memory
  back to Windows. Hidden in the notification area, or 30 seconds in the background (outside
  calls), unused memory goes back to Windows. On the author's PC: about 100 MB with the window
  open, most of it the OpenGL driver (Chigocord's own data is about 10 MB), and about 15 MB in
  the background.

Not yet: watching other people's streams, camera video, threads and forums, editing or deleting
your own messages, adding reactions, notifications.

Screen sharing was tested locally (capture, layout and encoding with `--probe-stream`, NVENC and
the CPU encoder) but the Go Live protocol is written from the desktop client's behavior and other
open source clients; it is the part most likely to need fixes against Discord's servers.
`debug.log` (next to `settings.json`) records each stream connection, the DAVE transitions and
whether Discord's server reports receiving the video; it never holds tokens or keys.

## Build and run

```bash
cargo run --release              # the client
cargo run --release -- --demo    # made-up content, no network, no login
cargo run --release -- --demo --demo-stage   # also --demo-share, --demo-live, --demo-settings, --demo-profile
cargo run --release -- --bench   # measure startup and exit
cargo run --release -- --probe-stream out.h264 5 --all-screens   # capture and encode, no Discord
cargo test
```

Release builds use fat LTO and are stripped; the executable is in `target/release/`.

Voice needs CMake to build Opus. `.cargo/config.toml` pins the Visual Studio 2022 generator,
because CMake 4.0 does not know Visual Studio 2026.

## Layout

- `src/discord/`: the protocol. `gateway.rs` (connection, zlib-stream, heartbeats, resume,
  voice states), `rest.rs` (messages, uploads, typing, read acks, call ringing),
  `remote_auth.rs` (QR login), `model.rs` (lenient serde models), `props.rs` (client
  properties).
- `src/session.rs`: the network side; the UI sends commands and receives events.
- `src/voice.rs`, `src/audio.rs`: calls. songbird runs the voice connection (voice gateway, UDP,
  DAVE, Opus); cpal opens the microphone and speakers and converts to and from 48 kHz.
- `src/stream/`: screen sharing. `capture.rs` (DXGI duplication, grid, scaling to NV12, pointer),
  `encoder.rs` (Media Foundation H.264 on NVENC, AMF, Quick Sync or the CPU), `rtp.rs` (H.264
  RTP packets, RTCP sender reports and feedback, and the `_rtpsize` transport encryption),
  `connection.rs` (the stream's voice gateway, UDP and DAVE transitions), `mod.rs` (Go Live
  signalling, the capture thread and the preview).
- `src/settings.rs`, `src/tray.rs`: options, start with Windows, the notification-area icon.
- `src/uploads.rs`, `src/media.rs`, `src/folders.rs`: file uploads, GIF and sticker URLs, and
  the server folder layout.
- `src/captcha.rs`: the hCaptcha window Discord asks for at some logins, in a WebView2 child
  process.
- `src/state.rs`: servers, channels, read marks and messages; permission checks and sidebar order.
- `src/app.rs`, `src/ui.rs`, `src/markup.rs`, `src/theme.rs`: the interface; `src/ui/` holds
  calls and voice channel views, the member list, profile cards, menus, the picture viewer,
  settings and the screen picker.
- `src/cache.rs`, `src/images.rs`, `src/secrets.rs`: the startup snapshot, image disk cache and
  the token in Credential Manager.

Paths inside the crate are absolute (`crate::...`), never `super::`.
