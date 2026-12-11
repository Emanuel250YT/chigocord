# Contributing to Chigocord

Thanks for helping. Bug reports, fixes and features are all welcome.

## Before you start

- For anything bigger than a small fix, open an issue first so we can agree on the approach.
- Chigocord talks to Discord as a user client. Do not add anything that automates accounts,
  scrapes servers or sends messages on its own.
- Never commit, paste or log a token, a password or encryption keys. `debug.log` must never hold
  them either.

## Setting up

You need Windows 10 or 11, Rust 1.95 or newer, Visual Studio 2022 with the C++ tools, and CMake.

```bash
cargo run -- --demo        # made-up content: no network and no login
cargo run -- --demo --demo-stage    # also --demo-share, --demo-live, --demo-settings, --demo-profile
cargo test
cargo clippy --all-targets -- -D warnings
```

The demo mode is the quickest way to work on the interface. `--screenshot <file.png>` saves the
window a few seconds after startup and exits, which is handy for before-and-after pictures.

## Code style

- Code, comments, logs, commit messages and pull requests are in English.
- Paths inside the crate are absolute (`crate::...`), never `super::`.
- Comments explain why, in plain sentences; names say what things are.
- Add a test with every fix or feature that can be tested without Discord's servers.
- Keep memory in mind: load what is on screen, drop what is not used, and measure before and
  after when a change touches pictures, the chat or the stream.

## Translations

- Interface text is written in English inside `t!(...)`: `t!("Mute")`, or with named blanks,
  `t!("{name}'s stream", name = name)`, since other languages put words in another order. Write
  whole sentences, never pieces glued together, so each language can word them its own way.
- Each language is a file in `locales/` that maps the English text to its translation. A fix to
  a translation only touches that file.
- `cargo test` fails when a language lacks a text, keeps one the code no longer uses, or changes
  a blank. After adding or changing text in `t!`, add it to every file in `locales/`.
- To see a language without changing Windows: `cargo run -- --demo --language es`.

## Pull requests

1. Branch from `main` and keep the pull request to one topic.
2. Make sure `cargo clippy --all-targets -- -D warnings` and `cargo test` pass; CI runs both on
   Windows.
3. Describe what changed and how you checked it. Add a screenshot for interface changes.

By contributing, you agree that your contributions are licensed under the [MIT License](LICENSE).
