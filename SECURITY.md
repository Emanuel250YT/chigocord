# Security policy

## Reporting a vulnerability

Please do not open a public issue for security problems. Report them privately through
[GitHub's private vulnerability reporting](https://github.com/Emanuel250YT/chigocord/security/advisories/new).
Include what is affected, how to reproduce it and what an attacker could do with it.

Never include a real token, password or `debug.log` lines that identify your account.

## What counts

- Anything that could expose a token, for example in logs, crash output or files on disk.
- Media sent in the clear when a call uses DAVE end-to-end encryption.
- Pictures or files fetched from hosts outside the allowlist, or decoding that a hostile file can
  use to exhaust memory or crash the client.
- Code execution through messages, embeds, links or uploads.

## Supported versions

Fixes go into the latest release only.
