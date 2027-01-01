# xenon-live

A small, self-hosted **Xbox Live-style service** for Xbox 360 static recompilations and homebrew ports, with a client SDK for **Android, Nintendo Switch, iOS, Windows, Linux and macOS**.

One account across all of a player's devices and all games: friends, presence, parties, invitations, achievements with Gamerscore, leaderboards, a lobby browser, messages and encrypted cloud saves. One Rust binary and one SQLite file on the server; one C file in the game.

![A player's card on the web pages of a server](docs/gamer-card.webp)

- **For any game.** The server knows title IDs and opaque 60-byte `XSESSION_INFO` blobs, no particular game. It carries no gameplay traffic: that stays with your relay, LAN or peer-to-peer code.
- **For [XenonRecomp](https://github.com/hedge-dev/XenonRecomp) ports.** A bridge header maps the social XAM and XUser calls of a title to the client.
- **Without personal data.** No passwords or e-mail addresses: an account is a P-256 key made on the device. Client IP addresses are neither stored nor logged.
- **Small.** 7 MiB of memory when idle and 18 MiB with 1,000 connected players (v0.2 on x86-64 Linux); a binary of less than 5 MiB. No Redis, message broker or database server.

xenon-live is not affiliated with Microsoft or Xbox. There is no code or art of theirs, or of any game, in here.

## Features

| | |
|---|---|
| **Accounts** | An XUID (`0x0009…`) and a friend code (`XXXX-YYYY`) derived from the key. Up to 8 devices per account, linked with a pairing code that lasts five minutes. |
| **Gamer cards** | Gamertag, motto, bio, picture number, zone, Gamerscore and recent games. Players can appear offline. |
| **Friends and presence** | Requests, silent blocks, and live presence across games with rich presence text and join in progress. |
| **Parties and invitations** | Parties of 8 that follow their leader from game to game, and invitations that wait ten minutes. |
| **Achievements** | Unlocks that survive being offline, rarity, and comparison with friends. Names and Gamerscore come from an optional [title manifest](examples/titles/README.md). |
| **Leaderboards** | Highest, lowest (lap times), latest or summed scores. Global, friends, and around the player. |
| **Lobbies** | A browser with filters, and 8-character codes for private lobbies. Kept in memory and gone 45 seconds after the host is. |
| **Recent players and messages** | The last 50 players met, and short messages between friends that are deleted after 7 days. |
| **Cloud saves** | Encrypted by the game before they leave the device. Up to 2 MiB per slot and 16 MiB per player, with conflict detection. |
| **Web pages** | Optional: gamer cards to share, two players' achievements side by side, open lobbies, recent players and leaderboards. No cookies, nothing loaded from elsewhere. |
| **SDK** | C11 and C++20 without dependencies, the XAM bridge, libraries for [Kotlin](sdk/kotlin), [Swift](sdk/swift) and [Switch](sdk/switch), and working transports for the six platforms. |

## Have a look

The web pages with made-up games and players, in memory and read-only:

```bash
docker build -t xenon-live . && docker run --rm -p 127.0.0.1:3078:3078 xenon-live --demo
# or, with Rust: cargo run --release --locked -- --demo
```

Then open <http://127.0.0.1:3078/>.

## Quickstart

With Docker:

```bash
XENON_LIVE_AUDIENCE=localhost XENON_LIVE_PUBLIC_WEB=1 docker compose up -d --build
```

Or with Rust 1.88 or newer and a C compiler (for the bundled SQLite):

```bash
cargo build --release --locked
XENON_LIVE_PUBLIC_WEB=1 XENON_LIVE_TITLES_DIR=examples/titles ./target/release/xenon-live
```

Then:

```bash
curl -fsS http://127.0.0.1:3078/health
# {"online":0,"status":"ok"}
```

The web pages are on <http://127.0.0.1:3078/>. To see a client sign in, unlock an achievement and open a lobby, build the desktop demo (needs libcurl and OpenSSL 3):

```bash
cmake -S sdk -B build -DXENON_LIVE_DESKTOP_EXAMPLE=ON
cmake --build build
./build/examples/desktop/xenon_live_demo http://127.0.0.1:3078 localhost
```

## In your game in ten minutes

```cmake
add_subdirectory(xenon-live/sdk)
target_link_libraries(my_game PRIVATE xenon_live::xenon_live)
```

The SDK does the protocol, and your port lends it HTTP, a WebSocket and a key. [`sdk/examples`](sdk/examples) has that part for PC and Android, [`sdk/switch`](sdk/switch) for Switch and [`sdk/swift`](sdk/swift) for iOS and macOS. On a PC, where it uses libcurl and OpenSSL:

```cpp
#include "curl_transport.hpp"

example::PlayerKey key(folder / "player.pem"); // the account, made on first use
example::Transport transport(key, folder);
xenon_live::Client client({"https://social.example.com/social", "social.example.com", key.public_key()},
                          transport, on_event);
client.start();

// Whenever it happens. Offline it is kept, and sent later.
client.unlock(0x58455042, 1);
client.set_presence({0x58455042, 1, "in_match", "Racing at the harbor", false, nullptr});
client.submit_score(0x58455042, "lap.harbor", 83'214, "", "", [](const auto& score) {
    if (score) {
        std::printf("place %lld of %lld\n", (long long)score.value.rank, (long long)score.value.total);
    }
});

// Once a frame. Callbacks run in here.
transport.pump(client);
client.poll();
```

[`docs/INTEGRATION.md`](docs/INTEGRATION.md) goes through it step by step for XenonRecomp, Android, Switch, iOS and PC. A client in another language needs only [`PROTOCOL.md`](PROTOCOL.md): JSON over HTTPS and a WebSocket.

## Configuration

Environment variables, all optional. The on/off ones take `1` or `0`.

| Variable | Default | |
|---|---|---|
| `XENON_LIVE_LISTEN` | `127.0.0.1:3078` | The address to listen on. Keep it on loopback behind a reverse proxy with TLS. |
| `XENON_LIVE_DB` | `xenon-live.db` | The SQLite file, made if there is none. |
| `XENON_LIVE_AUDIENCE` | `localhost` | The public host name, which clients sign when they sign in. Clients must be given the same one. |
| `XENON_LIVE_TITLES_DIR` | none | The folder of [title manifests](examples/titles/README.md). |
| `XENON_LIVE_PUBLIC_WEB` | `0` | `1` turns on the web pages. Anyone with a friend code can then see that player's card. |
| `XENON_LIVE_SAVES_ENABLED` | `1` | `0` turns off cloud saves. |
| `XENON_LIVE_MW2_AUTH` | `0` | `1` also accepts the sign-ins of mw2-social clients, for a server that [took over its players](tools/README.md). |
| `XENON_LIVE_SAVES_TOTAL_MB` | `4096` | Disk space for the saves of all players together. |

## Hosting it

The server speaks plain HTTP and belongs behind a reverse proxy that does TLS. It uses the last address in `X-Forwarded-For` for its rate limits and believes what is there, so nothing but the proxy may reach its port.

1. **Run the server**, in one of two ways:
   - **Docker:** put `XENON_LIVE_AUDIENCE=social.example.com` in a file `.env` next to [`docker-compose.yml`](docker-compose.yml) and run `docker compose up -d --build`. The port is published on `127.0.0.1` only, and the data is in the volume `data`.
   - **systemd:** copy the binary to `/usr/local/bin` and [`deploy/xenon-live.service`](deploy/xenon-live.service) to `/etc/systemd/system`, set your host name in it, then `sudo useradd --system --no-create-home --shell /usr/sbin/nologin xenon-live` and `sudo systemctl enable --now xenon-live`. The unit is sandboxed: no capabilities, a read-only file system, and loopback only.
2. **Put Caddy in front** with [`deploy/Caddyfile.example`](deploy/Caddyfile.example). It serves `https://social.example.com/social`, gets the certificate itself, and logs no client addresses. It allows bodies of 3 MB for cloud saves and 8 KB for everything else. With another proxy, do the same: overwrite `X-Forwarded-For`, pass WebSocket upgrades on, and turn the access log off.
3. **Check it** with `curl https://social.example.com/social/health`.

### Backups

SQLite is in WAL mode, so do not copy the file of a running server. Have SQLite write a copy:

```bash
sudo sqlite3 /var/lib/xenon-live/xenon-live.db "VACUUM INTO '/root/xenon-live-backup.db'"
sudo chmod 0600 /root/xenon-live-backup.db
```

Keep it secret: the table `meta` has the `token_key` that session tokens are signed with. To end all sessions, delete that row and restart.

### Upgrading from 0.1

Make a backup, replace the binary, and start it. The database is upgraded at the first start in one transaction, with every account, friendship, block and party kept; 0.1 clients go on working. It is one-way: a 0.1 binary refuses an upgraded database, so going back means restoring the backup. If you use Caddy, also take over the new body limits, or cloud saves will not get through.

## What to know before you announce a server

- **Scores and achievements are what clients say.** The server checks limits and manifests, not whether somebody really drove that lap.
- **Messages are readable by the operator.** They are stored as text until they are deleted. Only cloud saves are encrypted by the client.
- **What is stored** is listed in [PROTOCOL.md](PROTOCOL.md#9-security--privacy-model): among it friendships, the time a game was last played, and the times of achievements and scores. Presence and lobbies are never written to disk.
- **A lost key is a lost account**, unless another device is linked. There is no e-mail address to recover it with.

## Development

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --locked

cmake -S sdk -B build && cmake --build build --config Release
ctest --test-dir build -C Release --output-on-failure
```

The server is `#![forbid(unsafe_code)]`, Rust edition 2024, with 1.88 as the oldest supported version.

> **Windows:** if your default toolchain is `windows-gnu` and there is no MinGW C compiler, use `cargo +stable-x86_64-pc-windows-msvc`.

## License

Dual-licensed under either of:

- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option.
