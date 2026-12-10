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

The header shows `open in N ms · live in M ms` (window on screen, and Discord's READY). Hover it
for the breakdown. `chigocord --bench` writes the same numbers to
`%LOCALAPPDATA%\Chigocord\startup.log` and exits.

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
- GIFs play: Tenor and Giphy embeds, GIF attachments, animated emojis and animated stickers
  (APNG and GIF; Lottie stickers show their name).
- Sending images and any file: the `+` button, drag and drop onto the window, or paste an image
  with Ctrl+V. Up to 10 files per message, uploaded straight to Discord's storage with a
  progress bar.
- Server folders: drag servers onto each other or into folders, rename and recolor them. The
  first run imports the folders from your Discord settings; after that they are kept locally
  (`folders.json`) and not synced back.
- Voice: join server voice channels, start calls in direct messages, answer or decline incoming
  calls, mute and deafen. The voice connection is end-to-end encrypted with DAVE, as Discord
  requires. A voice-activity gate sends audio only while you talk, and the people talking get a
  green ring. There is no echo cancellation, so use headphones.

Not yet: video and screen sharing, threads and forums, editing or deleting your own messages,
adding reactions, notifications.

## Build and run

```bash
cargo run --release              # the client
cargo run --release -- --demo    # made-up content, no network, no login
cargo run --release -- --bench   # measure startup and exit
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
- `src/uploads.rs`, `src/media.rs`, `src/folders.rs`: file uploads, GIF and sticker URLs, and
  the server folder layout.
- `src/captcha.rs`: the hCaptcha window Discord asks for at some logins, in a WebView2 child
  process.
- `src/state.rs`: servers, channels, read marks and messages; permission checks and sidebar order.
- `src/app.rs`, `src/ui.rs`, `src/ui/call.rs`, `src/markup.rs`, `src/theme.rs`: the interface.
- `src/cache.rs`, `src/images.rs`, `src/secrets.rs`: the startup snapshot, image disk cache and
  the token in Credential Manager.

Paths inside the crate are absolute (`crate::...`), never `super::`.
