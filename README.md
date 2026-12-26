# xenon-live

Lightweight, self-hostable Xbox Live-style **friends, presence, invitations, and follow-the-leader parties** server in Rust, built for Xbox 360 static recompilations and homebrew ports.

`xenon-live` is completely **game-agnostic** and **transport-agnostic**. It never proxies gameplay packets—instead, it provides the cross-title social layer (`xuid`, `title_id`, and opaque 60-byte `XSESSION_INFO` blobs) that pairs naturally with [XenonRecomp](https://github.com/hedge-dev/XenonRecomp) / `XAM` online runtimes, custom UDP relays, LAN, or peer-to-peer transports.

## Features

- **`#![forbid(unsafe_code)]`** — Pure safe Rust (edition 2024, MSRV 1.88) over `axum`, `tokio`, `p256`, and bundled `rusqlite`.
- **Tiny footprint** — ~5–6.5 MiB RSS idle and ~21 MiB with 1,000 concurrent WebSocket clients (4 KiB per-socket buffers; ~4 MiB stripped release binary).
- **Zero passwords, emails, or PII** — Identity is an ECDSA P-256 keypair generated on the player's device, deriving a standard `0x0009...` online XUID and a human-friendly Crockford Base32 friend code (`XXXX-YYYY`).
- **Zero client IP logging** — Client addresses are held transiently in memory only for token-bucket rate limiting and evicted as soon as buckets refill. Nothing identifying a player's network address or play history is written to disk or stdout.
- **Single SQLite WAL file** — No external database, Redis, or message broker. Accounts, friend graphs, blocks, and active parties survive server restarts.
- **Live WebSocket hub** — Full state snapshot (`hello`) on connect, cross-title presence updates, join-in-progress session tokens, multi-device support (up to 3 sockets per player), 10-minute queued game/party invitations, and persistent 8-player follow-the-leader parties with a 15-minute offline grace period for switching titles.

## Quickstart

Requires Rust 1.88+ and a C compiler (for bundled SQLite).

```bash
cargo build --release --locked
```

Run locally:

```bash
XENON_LIVE_LISTEN=127.0.0.1:3078 \
XENON_LIVE_DB=./xenon-live.db \
XENON_LIVE_AUDIENCE=localhost \
./target/release/xenon-live
```

Check health:

```bash
curl -fsS http://127.0.0.1:3078/health
# {"online":0,"status":"ok"}
```

Run the test suite and linters:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
```

> **Windows note:** If your default Rust toolchain is `windows-gnu` without a MinGW C compiler, build and test with the MSVC toolchain (`cargo +stable-x86_64-pc-windows-msvc test`).

## Configuration

`xenon-live` is configured entirely through three environment variables:

| Variable | Default | Description |
|---|---|---|
| `XENON_LIVE_LISTEN` | `127.0.0.1:3078` | TCP bind address. Keep on loopback behind a TLS reverse proxy. |
| `XENON_LIVE_DB` | `xenon-live.db` | Path to the SQLite database file (created automatically in WAL mode). |
| `XENON_LIVE_AUDIENCE` | `localhost` | Public hostname clients sign during P-256 challenge-response authentication. Both client and server must agree on this string. |

## Deployment

`xenon-live` is designed to bind strictly to `127.0.0.1` behind a TLS-terminating reverse proxy that overwrites `X-Forwarded-For` with the true peer address and suppresses client-IP access logs.

Ready-to-use templates live in [`deploy/`](deploy/):

- [`deploy/xenon-live.service`](deploy/xenon-live.service) — Hardened `systemd` unit (`ProtectSystem=strict`, `IPAddressDeny=any` + `IPAddressAllow=localhost`, `AF_INET` only, `MemoryDenyWriteExecute=yes`, `SystemCallFilter=@system-service`, `StateDirectory=xenon-live` with `0700` / `UMask=0077`; scores `1.3 OK` under `systemd-analyze security`).
- [`deploy/Caddyfile.example`](deploy/Caddyfile.example) — Caddy v2 configuration serving `https://social.example.com/social/*` and `wss://social.example.com/social/ws` via `handle_path /social/*` with 8 KiB body cap and client-IP logging excluded.

### Backups

Because SQLite runs in WAL mode, back up the live database with SQLite's online backup rather than copying raw files:

```bash
sqlite3 /var/lib/xenon-live/xenon-live.db "VACUUM INTO '/path/to/backup.db'"
chmod 0600 /path/to/backup.db
```

Note that the `meta` table holds the HMAC `token_key`. Treat backups as secret (`0600`, encrypted off-host). Deleting `token_key` from `meta` and restarting invalidates all active session tokens globally.

## Protocol & Client Integration

See [`PROTOCOL.md`](PROTOCOL.md) for the complete HTTP and WebSocket specification, including:

- ECDSA P-256 challenge/verify authentication (raw 64-byte `r||s` and ASN.1 DER signatures)
- Online XUID (`0x0009...`) and Crockford Base32 friend code derivation
- Friends, friend requests, silent blocks, invitations, and follow-the-leader parties
- WebSocket frames, reconnection behavior, error codes, and rate limits

### Mapping to an Xbox 360 / XAM Runtime

In a static recompilation runtime, titles talk only to `XAM` exports while your platform layer maintains the HTTPS/WSS connection:

- **`XamShowFriendsUI`** — Render `friends` (live online status, `title_id`, `rich_presence`, joinability), `incoming`/`outgoing` requests, friend code lookup, blocks, and the active `party`.
- **Presence publishing** — Send a WebSocket `presence` frame whenever the title enters menus, opens a lobby, joins a match, or updates its joinable 60-byte `XSESSION_INFO`.
- **`XInviteSend` / `XInviteGetAcceptedInfo`** — Send invites with `POST /v1/invites`; when the player accepts an incoming `invite` push, feed the 60-byte `xsession_info` into your `XN_LIVE_INVITE_ACCEPTED` handler and dismiss it with `DELETE /v1/invites/{id}`.
- **Follow-the-leader parties** — When the party leader creates or joins a session, post it to `POST /v1/parties/{id}/session` (and `{ "session": null }` when returning to menus). Members receive a `party` push with `event: "session"` and join automatically when `title_id` and `network_version` match.

## License

Dual-licensed under either of:

- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option.
