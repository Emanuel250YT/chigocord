# Changelog

All notable changes to Chigocord are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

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

[Unreleased]: https://github.com/Emanuel250YT/chigocord/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/Emanuel250YT/chigocord/releases/tag/v0.1.0
