# Changes to songbird

This is [songbird](https://github.com/serenity-rs/songbird) 0.6.1 as published on crates.io (ISC license, see
`LICENSE.md`), changed to receive the cameras of a call: upstream never asks Discord for video and drops its packets.
Without a `VideoSink` in its `Config` it works as upstream does, except for the nonces.

- `src/driver/video.rs` is new (and declared in `src/driver/mod.rs`): the `VideoSink` that takes the video side of a connection and the `VideoLink` it answers
  through.
- `src/config.rs`: `Config::video` (and an `allow` for a function only bots use).
- `src/driver/connection/mod.rs`: IDENTIFY and SELECT_PROTOCOL ask for video, the sink gets its link, the socket's receive
  buffer grows, and an endpoint that starts with `ws://` is used as it is (a test's own server).
- `src/ws.rs`, `src/driver/tasks/ws.rs`, `src/driver/tasks/message/ws.rs`: messages about video go to the sink, and text
  can be sent as it is.
- `src/driver/tasks/udp_rx/mod.rs`: packets that are not the call's sound go to the sink.
- `src/driver/crypto.rs`: the driver's nonces start in the upper half of their range; the lower half is the sink's.
- `Cargo.toml`: without the benchmarks and the dependencies of upstream's tests.

To update it, copy the new version over this folder and make these changes again.
