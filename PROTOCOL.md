# xenon-live Protocol Specification

This document specifies the HTTP and WebSocket API exposed by `xenon-live` 0.2 (protocol `v1`).

Everything of 0.1 is unchanged: paths, requests, signatures, tokens and frames. 0.2 adds paths, fields in answers and two push frames. Clients must ignore fields and frame types they do not know.

## 1. Conventions

- **Encoding:** All HTTP request/response bodies and WebSocket frames are UTF-8 JSON.
- **Body limit:** HTTP request bodies are capped at **8 KiB** (`8192` bytes), except for `PUT /v1/saves/…` (2 MiB of data, about 2.8 MB as Base64). Client-to-server WebSocket frames are capped at **4 KiB** (`4096` bytes).
- **Text:** Every free text (messages, mottos, labels, …) is limited in Unicode characters and may not contain control characters, line breaks included, or bidirectional overrides.
- **Times:** Unix time in seconds.
- **Identifiers as hex strings:** Fixed-width binary and 64-bit integer identifiers are serialized as lowercase hexadecimal strings (to avoid IEEE-754 precision loss in JSON parsers):
  - `xuid`: 16 hex digits (64-bit big-endian online XUID, always prefixed with `0009`).
  - `title_id`: 8 hex digits (32-bit big-endian Xbox 360 title ID). `00000000` is no title.
  - `xsession_info`: 120 hex digits (60-byte Xbox 360 `XSESSION_INFO`).
- **Authentication:** Every `/v1` endpoint except `POST /v1/auth/challenge`, `POST /v1/auth/verify`, and `POST /v1/devices/claim` requires `Authorization: Bearer <token>` in the HTTP header (including the WebSocket upgrade). Query-string tokens are never accepted.
- **Prefix routing:** All paths below are the server's internal paths. When deployed behind a reverse proxy using `handle_path /social/*`, clients prepend `/social` (e.g., `/social/v1/me`, `/social/ws`).

### `XSESSION_INFO` Layout (60 bytes)

| Offset | Size | Xbox 360 Field | Server Validation |
|---|---|---|---|
| `0` | `8` | `XNKID sessionID` | Must not be all zeroes |
| `8` | `36` | `XNADDR hostAddress` | Must not be all zeroes |
| `44` | `16` | `XNKEY keyExchangeKey` | Opaque (preserved byte-for-byte) |

`xenon-live` treats `xsession_info` as transport-agnostic: direct IP/port, LAN, or relay peer IDs stored inside `XNADDR` are forwarded byte-for-byte. Clients must always validate received `XSESSION_INFO` payloads as untrusted input before connecting.

---

## 2. Identity & Authentication

There are no passwords, emails, or account registrations separate from signing in. A player's account is an **ECDSA P-256** (`secp256r1`) keypair generated on their device.

### Key, XUID, and Friend Code Derivation

```text
point       = uncompressed SEC1 public key (65 bytes: 0x04 || X || Y)
xuid        = 0x0009_0000_0000_0000 | u48_be(SHA256(point)[0..6])
friend_code = crockford_base32(top_40_bits(
                SHA256("xenon-live-friend-code-v1" || u32_be(attempt) || point)
              )) formatted as "XXXX-YYYY"
```

- Clients may send either compressed (33-byte) or uncompressed (65-byte) SEC1 hex public keys; the server normalizes to the 65-byte uncompressed point before hashing and storing.
- `attempt` starts at `0` and increments on collision (up to 16 attempts). Clients should always read `friend_code` from the server response rather than deriving it locally.
- Friend codes use Crockford Base32 (`0-9`, `A-Z` excluding `I`, `L`, `O`, `U`). On lookup/request input, dashes and spaces are ignored, case is folded, `O` maps to `0`, and `I`/`L` map to `1`.
- **Gamertags:** 3–15 ASCII characters, starting with an ASCII letter, containing only letters, digits, single spaces (no trailing or double spaces), `-`, and `_`. Gamertags are display-only and not unique. New accounts default to `Player YYYY` (the last 4 characters of `friend_code`).

### Challenge-Response Sign-In

1. **Request a challenge:** `POST /v1/auth/challenge` returns a single-use 32-byte hex `nonce` valid for **60 seconds**:
   ```json
   { "nonce": "<64 hex chars>", "expires_in_s": 60 }
   ```
2. **Sign the challenge:** Compute an ECDSA P-256 + SHA-256 signature over the exact UTF-8 string (3 `\n` separators, no trailing newline):
   ```text
   xenon-live-auth-v1
   <audience>
   <nonce>
   <xuid as 16 lowercase hex chars>
   ```
   where `<audience>` matches the server's `XENON_LIVE_AUDIENCE` value.
3. **Verify:** `POST /v1/auth/verify` with:
   ```json
   {
     "nonce": "<64 hex chars>",
     "public_key": "<66 or 130 hex chars (SEC1 compressed or uncompressed)>",
     "signature": "<128 hex chars (raw r||s) or ASN.1 DER hex>"
   }
   ```
   The nonce is consumed immediately regardless of whether verification succeeds.
4. **Response (`200 OK`):**
   ```json
   {
     "token": "v1.<xuid>.<unix_expires>.<hmac_sha256_hex>",
     "expires_in_s": 86400,
     "new": true,
     "xuid": "0009...",
     "gamertag": "Player M0X1",
     "friend_code": "7K3Q-M0X1"
   }
   ```
   If the key is unknown, the server creates the player (`new: true`). Because an XUID carries 48 bits of the key hash, the server stores and compares the full 65-byte public key; a different key colliding with a registered XUID is rejected with `409 xuid_taken`.

   The XUID in the signed text is always the one derived from the **signing key**. The `xuid` in the response is the **account's**, which is another one on a linked device (below): use that everywhere else.

   A server that took over the players of mw2-social can set `XENON_LIVE_MW2_AUTH=1`. It then also accepts signatures over the same text with `mw2-social-auth-v1` as its first line. New clients never sign that one.

### Linking Another Device

A key never leaves its device, so a second device makes its own and links it to the account. XUID, friend code, friends, Gamerscore and saves are then the same on both. At most **8** devices per account.

1. A signed-in device asks for a code: `POST /v1/devices/link-code` → `{ "code": "7K3Q-M0X1", "expires_in_s": 300 }`. It works once; a new one replaces it.
2. The player types it into the new device, which requests a challenge as above and signs, with its own key (4 `\n` separators, no trailing newline):
   ```text
   xenon-live-link-v1
   <audience>
   <nonce>
   <xuid of the new key as 16 lowercase hex chars>
   <code as XXXX-YYYY, upper case>
   ```
3. The new device sends `POST /v1/devices/claim`, without a token:
   ```json
   {
     "nonce": "<64 hex chars>",
     "public_key": "<66 or 130 hex chars>",
     "signature": "<128 hex chars or DER hex>",
     "code": "7K3Q-M0X1",
     "device_label": "Living room"
   }
   ```
   The answer is that of `verify`, with the account's XUID and `new: false`. From then on the device signs in with `verify`. The label is 1–32 characters.

A key that has an account already is refused with `409 key_in_use`: accounts are never merged. A device should therefore claim before its first `verify`, or make a new key.

Removing a device (`DELETE /v1/devices/{key_id}`) ends its tokens and sockets at once. If the account's first key is removed, `verify` with it answers `403 device_revoked`. A removed *linked* key is forgotten: signing in with it makes a new, empty account.

### Session Tokens

Tokens have the form `v1.<xuid>.<expires_unix_s>.<hmac_sha256_hex>` for an account's first key and `v2.<xuid>.<key_id>.<expires_unix_s>.<hmac_sha256_hex>` for linked devices. Treat them as opaque. They expire after **24 hours**. The 32-byte HMAC signing key is generated on first start and stored in SQLite (`meta.token_key`) so restarts do not sign players out. Deleting `token_key` and restarting revokes all issued tokens.

---

## 3. HTTP Endpoints

### Common Object Shapes

- **`User`**: `{ "xuid": "...", "gamertag": "...", "friend_code": "XXXX-YYYY" }`
- **`Presence`**:
  ```json
  {
    "title_id": "fffe0001",
    "network_version": 65539,
    "state": "lobby",
    "rich_presence": "Co-op Lobby - Round 12",
    "joinable": true,
    "xsession_info": "<120 hex chars or null>"
  }
  ```
- **`Player`**: `{ "xuid": "...", "gamertag": "...", "friend_code": "...", "online": true, "status": "online", "avatar_id": 7, "presence": <Presence | null> }`. `status` is `"online"`, `"away"`, `"busy"` or `"offline"`. `avatar_id` (0–255) is a number the clients give a picture to; the server has none.
- **`FriendsView`**: `{ "friends": [Player], "incoming": [User], "outgoing": [User], "blocked": [User] }`
- **`PartySession`**:
  ```json
  {
    "title_id": "fffe0001",
    "network_version": 65539,
    "kind": "private_match",
    "xsession_info": "<120 hex chars>"
  }
  ```
  `kind` is `"private_match"` or `"find_game"`.
- **`PartyView`**:
  ```json
  {
    "id": "<32 hex chars>",
    "leader": "<xuid>",
    "open": false,
    "max_members": 8,
    "revision": 3,
    "members": [Player],
    "session": <PartySession | null>
  }
  ```
- **`InviteView`**:
  - Game invite: `{ "id": "...", "from": User, "kind": "game", "title_id": "...", "network_version": 65539, "xsession_info": "...", "expires_in_s": 599 }`
  - Party invite: `{ "id": "...", "from": User, "kind": "party", "party_id": "...", "expires_in_s": 599 }`

### Endpoint Reference

#### Health & Authentication (Unauthenticated)

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `GET /health` | — | `200` `{ "status": "ok", "online": <usize> }` | Checks DB readability and returns online user count. |
| `POST /v1/auth/challenge` | — | `200` `{ "nonce", "expires_in_s" }` | Rate-limited per IP. |
| `POST /v1/auth/verify` | `{ "nonce", "public_key", "signature" }` | `200` `{ "token", "expires_in_s", "new", ...User }` | Creates account on first sign-in. |

#### Account & Lookup

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `GET /v1/me` | — | `200` `{ ...User, "party_id": <string \| null> }` | Current player and active party ID. |
| `PATCH /v1/me` | `{ "gamertag": "..." }` | `200` `{ ...User, "party_id": <string \| null> }` | Updates gamertag and pushes `presence` to friends and party members. |
| `GET /v1/lookup?code=XXXX-YYYY` | — | `200` `User` | Resolves a friend code; never leaks presence or online status. |

#### Devices

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `POST /v1/devices/link-code` | — | `200` `{ "code", "expires_in_s" }` | See §2. `409 devices_full` when there are 8 already. |
| `POST /v1/devices/claim` | see §2 | `200` as `verify` | No token. Shares the per-IP limit of signing in. `403 bad_link_code`, `409 key_in_use`, `409 devices_full`. |
| `GET /v1/devices` | — | `200` `{ "devices": [{ "key_id": 3, "label": "Living room", "added_at": <int \| null>, "current": true }] }` | `added_at` is `null` for keys from before 0.2. |
| `DELETE /v1/devices/{key_id}` | — | `204 No Content` | The last key is refused with `409 last_device` unless `?confirm=1`: nobody can sign in to the account afterwards. |

#### Profiles

`{who}` is a XUID (16 hex digits, or the decimal form games print) or a friend code.

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `GET /v1/profile` | — | `200` `ProfileCard` | One's own, with `appearance`. |
| `PATCH /v1/profile` | any of `gamertag`, `motto` (≤64), `bio` (≤256), `avatar_id`, `zone`, `appearance` | `200` `ProfileCard` | Fields left out stay as they are. |
| `GET /v1/profiles/{who}` | — | `200` `ProfileCard` | Presence only for friends and party members. |

```json
{
  "xuid": "0009...", "gamertag": "Player M0X1", "friend_code": "7K3Q-M0X1",
  "online": true, "status": "online", "avatar_id": 7, "presence": null,
  "motto": "Sideways", "bio": "", "zone": "recreation",
  "created_at": 1798600000, "gamerscore": 50, "is_friend": false,
  "recent_games": [
    { "title_id": "58455042", "title_name": "Example Racer", "last_played_at": 1798600500, "unlocked_count": 2, "gamerscore": 50 }
  ]
}
```

- `zone`: `"recreation"` (default), `"pro"`, `"underground"` or `"family"`.
- `appearance`: `"online"` (default), `"away"`, `"busy"` or `"appear_offline"`. With the last, others see the player offline and without presence, and titles only played that way are left out of the card others get.
- `recent_games`: the newest 16. `created_at` is `null` for players from before 0.2.
- To a player its owner has blocked, a card shows an offline player without texts, games or Gamerscore. Nothing says why.

#### Achievements

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `POST /v1/achievements/unlock` | an `Unlock`, or an array of 1–32 | `200` `UnlockResult` + `gamerscore`, or `{ "results": [...], "gamerscore" }` | Repeating it changes nothing. |
| `GET /v1/achievements/{title_id}` | — | `200` `AchievementsView` | One's own. |
| `GET /v1/profiles/{who}/achievements/{title_id}` | — | `200` `AchievementsView` | Another player's. |
| `GET /v1/achievements/{title_id}/compare/{who}` | — | `200` comparison | `me` and `other` with `unlocked_count` and `gamerscore`; in each achievement, the unlock time of both or `null`. |

- **`Unlock`**: `{ "title_id": "58455042", "id": 1, "gamerscore": 10, "unlocked_at": 1798600000 }`. The last two are optional. `unlocked_at` is for unlocks made offline; a time in the future or before November 2005 counts as now.
- **`UnlockResult`**: `{ "title_id", "id", "already_unlocked": false, "awarded": 10, "rarity_pct": 100.0 }`. In a batch, one that was refused has `"error": { "code", "message" }` instead, and the others still count. The top-level `gamerscore` is the player's new total.
- **`AchievementsView`**:
  ```json
  {
    "title_id": "58455042", "title_name": "Example Racer", "registered": true, "players": 12,
    "unlocked_count": 1, "total_count": 4, "gamerscore": 10, "total_gamerscore": 175,
    "achievements": [
      { "id": 1, "name": "Green Light", "description": "Finish your first race.", "gamerscore": 10,
        "secret": false, "rarity_pct": 75.0, "unlocked": true, "unlocked_at": 1798600000 }
    ]
  }
  ```
  `rarity_pct` is the share of the title's players on this server. A secret achievement has `null` for name and description until the viewer has unlocked it.
- **Registered titles** (the server has a [manifest](examples/titles/README.md)): the manifest's `gamerscore` counts, whatever the client says, and an unknown ID is `404 unknown_achievement`.
- **Any other title** works too: the client's `gamerscore` (0–200) counts, up to 2,000 G per title and 20,000 G per account from such titles; names and totals are `null`.

The server cannot see the game. A modified client can unlock what it likes; the limits only bound the damage.

#### Leaderboards

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `POST /v1/leaderboards/{title_id}/{board_id}` | `{ "score": 83214, "mode": "best_low", "stats": { "car": 7 } }` | `200` `{ "title_id", "board_id", "mode", "updated", "score", "rank", "total_entries" }` | `score` is what now stands. |
| `GET /v1/leaderboards/{title_id}/{board_id}` | — | `200` `LeaderboardView` | Query below. |

- `board_id`: 1–32 of `a-z 0-9 _ - .`; `score`: a whole number within ±(2^53 − 1); `stats`: optional JSON object, at most 512 bytes, returned as it is.
- `mode`: `best_high` (default), `best_low`, `replace` or `increment` (adds). The first score, or the manifest, settles it; another one later is `409 mode_conflict`. Leave it out to use the leaderboard's own.
- If the manifest lists leaderboards, others are `404`. Without a list, the first score makes the leaderboard (at most 256 per title).
- `GET` query: `scope` = `global` (default), `friends`, `around` (the caller in the middle; empty without a score) or `players` with `xuids=<1–32 XUIDs, separated by commas>`; `limit` 1–100 (default 25); `offset` (not with `around`).
- Equal scores share a rank. `friends` ranks friends among themselves, the other scopes give global ranks. Players blocked in either direction are left out.
- Scores are what clients report, exactly as trustworthy as their players.

```json
{
  "title_id": "58455042", "title_name": "Example Racer", "board_id": "lap.harbor", "mode": "best_low",
  "scope": "global", "total_entries": 120, "my_rank": 2,
  "entries": [
    { "rank": 1, "xuid": "0009...", "gamertag": "...", "friend_code": "...", "avatar_id": 0,
      "score": 81007, "stats": { "car": 7 }, "updated_at": 1798600000 }
  ]
}
```

#### Lobbies

A public list of joinable games. Only in memory, one per host.

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `GET /v1/lobbies` | — | `200` `{ "lobbies": [LobbyView] }` | Newest first, at most 50. Query, all optional: `title_id`, `network_version`, `mode`, `region`, `joinable` (`1` or `0`). |
| `POST /v1/lobbies` | see below | `200` `LobbyView` | Replaces the lobby the caller had. `503 busy` beyond 2,000 lobbies. |
| `GET /v1/lobbies/code/{code}` | — | `200` `LobbyView` | The only way to find a private lobby. |
| `PATCH /v1/lobbies/{lobby_id}` | any field but `title_id` and `network_version` | `200` `LobbyView` | Host only. `{}` is the heartbeat. |
| `DELETE /v1/lobbies/{lobby_id}` | — | `204 No Content` | Host only. |

```json
{
  "title_id": "58455042", "network_version": 1, "mode": "race", "map": "harbor", "region": "eu", "label": "Beginners",
  "players": 1, "max_players": 8, "joinable": true, "private": false, "join_token": "..."
}
```

- `title_id`, `network_version`, `players`, `max_players` (1–64) and **exactly one** of `xsession_info` and `join_token` (≤128 characters, whatever the port's network layer joins with) are required. Texts: `mode` ≤32, `map` ≤64, `region` ≤16, `label` ≤64.
- `LobbyView` adds `lobby_id`, `lobby_code` (`XXXX-YYYY`), `host` (`User`), `host_avatar_id`, `title_name` and `expires_in_s`.
- A lobby is dropped **45 seconds** after the host last sent something for it, and when the host's last WebSocket closes. Send `PATCH {}` every 15 seconds.
- **Anyone signed in can read a public lobby.** Use a relay ID in `xsession_info` or `join_token`; an IP address in there is an IP address told to strangers.

#### Recent Players

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `POST /v1/recent-players` | `{ "title_id": "...", "xuids": [1–32 XUIDs] }` | `204 No Content` | Whom the caller just played with. Unknown players are skipped. |
| `GET /v1/recent-players` | — | `200` `{ "players": [{ ...Player, "gamerscore", "is_friend", "title_id", "title_name", "met_at" }] }` | The newest 50. |

#### Messages

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `POST /v1/messages` | `{ "to": "<xuid>", "text": "..." }` | `200` `{ "id": "...", "sent_at": <int> }` | Friends only; 1–256 characters. `409 inbox_full` when 50 are unread. |
| `GET /v1/messages` | — | `200` `{ "unread": 1, "messages": [{ "id", "from": User, "text", "sent_at", "read" }] }` | Newest first. |
| `POST /v1/messages/{id}/read` | — | `204 No Content` | |
| `DELETE /v1/messages/{id}` | — | `204 No Content` | |

Messages are deleted after **7 days**, and the oldest read ones when there are more than 100. They are stored as plain text: whoever runs the server can read them.

#### Cloud Saves

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `GET /v1/saves` | — | `200` `{ "used", "quota", "max_slots", "saves": [SaveView] }` | |
| `PUT /v1/saves/{title_id}/{slot}` | `{ "data": "<Base64>", "nonce": "<24–48 hex chars>", "sha256": "<64 hex chars>", "if_version": 0 }` | `200` `SaveView` | |
| `GET /v1/saves/{title_id}/{slot}` | — | `200` `SaveView` + `data` | |
| `DELETE /v1/saves/{title_id}/{slot}` | — | `204 No Content` | |

- **`SaveView`**: `{ "title_id", "title_name", "slot", "version", "size", "updated_at", "nonce", "sha256" }`.
- `data` is **ciphertext**. Encrypt with an authenticated cipher such as AES-256-GCM and a new nonce each time. `sha256` is that of the ciphertext, and checked. The server has no key and no way to get one: carrying the save key to the player's other devices is up to the client (typed in, a QR code, a file). If it is lost, so are the saves.
- `if_version`: the version this one follows, `0` for a slot that should be empty; if another device was faster the answer is `409 version_conflict`. Without it, whatever is there is replaced. Versions grow but are not consecutive.
- `slot`: 1–32 of `a-z 0-9 _ - .`. At most 2 MiB per save, 32 saves and 16 MiB per player.
- `403 saves_disabled` when the server keeps none.

#### Friends, Requests & Blocks

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `GET /v1/friends` | — | `200` `FriendsView` | Lists friends (with presence), incoming/outgoing requests, and blocked users. |
| `POST /v1/friends/request` | `{ "xuid": "..." }` or `{ "code": "..." }` | `200` `{ "status": "sent" \| "friends", "player": User }` | Crossed requests immediately become `"friends"`. Requests to a player who blocked you return `"sent"` silently. |
| `POST /v1/friends/accept` | `{ "xuid": "..." }` | `200` `FriendsView` | Accepts an incoming friend request; pushes `friend_added` to both players. |
| `POST /v1/friends/decline` | `{ "xuid": "..." }` | `204 No Content` | Silently deletes an incoming request without notifying the sender. |
| `DELETE /v1/friends/{xuid}` | — | `204 No Content` | Unfriends a friend or cancels your own outgoing request; pushes `friend_removed` to both sides and clears pending invites between them. |
| `POST /v1/friends/block` | `{ "xuid": "..." }` | `204 No Content` | Blocks a player, removing any friendship or pending requests; pushes `friend_removed` if previously connected. |
| `POST /v1/friends/unblock` | `{ "xuid": "..." }` | `204 No Content` | Removes a block. |

#### Parties

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `POST /v1/parties` | `{ "open": <bool> }` (optional, default `false`) | `200` `PartyView` | Creates a party with caller as leader. Returns `409 in_party` if already in a party. |
| `GET /v1/parties/{id}` | — | `200` `PartyView` | Visible only to members, invited players, or friends of the leader if `open: true`; returns `404` otherwise. |
| `PATCH /v1/parties/{id}` | `{ "open": <bool> }` | `200` `PartyView` | Leader only. Pushes `party` (`event: "settings"`). |
| `POST /v1/parties/{id}/join` | — | `200` `PartyView` | Requires a party invite or `open: true` with leader as friend. Automatically leaves any previous party. Max 8 members. |
| `POST /v1/parties/{id}/leave` | — | `204 No Content` | Leaves the party. If leader leaves, longest-standing member becomes leader and `session` is cleared. Last member deletes the party. |
| `POST /v1/parties/{id}/kick` | `{ "xuid": "..." }` | `200` `PartyView` | Leader only. Sends `party_left` (`reason: "kicked"`) to target and `party` (`event: "kicked"`) to remaining members. |
| `POST /v1/parties/{id}/promote` | `{ "xuid": "..." }` | `200` `PartyView` | Leader only. Transfers leadership and clears `session`. Pushes `party` (`event: "promoted"`). |
| `POST /v1/parties/{id}/session` | `{ "session": PartySession \| null }` | `200` `PartyView` | Leader only. Publishes or clears the leader's game session for members to follow. No-op if unchanged. |

#### Invitations

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `POST /v1/invites` | Game: `{ "kind": "game", "to": [xuid], "title_id", "network_version", "xsession_info" }` <br> Party: `{ "kind": "party", "to": [xuid] }` | `200` `{ "sent": [{ "to", "id", "online" }], "refused": [xuid] }` | Up to 32 unique recipients per request. Game invites allow friends or fellow party members; party invites allow friends not already in the party. Returns `403 not_friends` if `sent` is empty. |
| `DELETE /v1/invites/{id}` | — | `204 No Content` | Dismisses an invitation addressed to the caller. |

#### WebSocket Upgrade

| Method & Path | Notes |
|---|---|
| `GET /v1/ws` | Primary WebSocket endpoint (requires `Authorization: Bearer <token>`). |
| `GET /ws` | Alias for prefix-stripping reverse proxies (e.g., `/social/ws` → `/ws`). |

---

## 4. WebSocket Protocol

Every frame is a single JSON text message (binary frames close the socket).

### Connection Lifecycle

- **Initial snapshot:** Immediately upon upgrade, the server queues a single `hello` message containing the player's complete state (`me`, `friends`, `incoming`, `outgoing`, `blocked`, `party`, `invites`). Every subsequent push reflects mutations ordered strictly after `hello`.
- **Keepalive:** The server sends a WebSocket Ping every **30 seconds** and disconnects sockets that produce no traffic (including Pong) for **75 seconds**.
- **Slow-reader protection:** Each socket has a 64-message outbound queue and a 10-second per-frame send timeout. Overflowing or timing out disconnects the socket; on reconnect, `hello` resynchronizes full state.
- **Multi-device:** Up to **3 concurrent sockets** per player. Connecting a 4th closes the oldest. A player's effective presence is the most recently updated socket's presence; disconnecting a socket falls back to the next newest remaining socket or marks the player offline when none remain. Pushes go to all of them.
- **Reconnection guidance:** Clients should reconnect with exponential backoff + jitter (e.g., 1, 2, 4, … 60 s) and re-authenticate only on `401 Unauthorized`.

### Client → Server Frames

Only one message type is sent by clients:

```json
{
  "type": "presence",
  "title_id": "fffe0001",
  "network_version": 65539,
  "state": "lobby",
  "rich_presence": "Arena - 4/8 Players",
  "joinable": true,
  "xsession_info": "<120 hex chars>"
}
```

- `state`: `"menus"`, `"lobby"`, or `"in_match"`.
- `rich_presence`: optional (default `""`), at most **64 Unicode characters**, no control characters.
- `joinable`: optional (default `false`). When `true`, `xsession_info` is required and validated; when `false`, any `xsession_info` is stripped to `null`.
- Unchanged presence updates are suppressed (not rebroadcast).
- Invalid frames return an `error` push without closing the socket. Exceeding the frame size limit (4096 bytes) or socket rate limit closes the socket.

### Server → Client Push Frames

| `type` | Payload Fields | Description |
|---|---|---|
| `hello` | `me`, `friends`, `incoming`, `outgoing`, `blocked`, `party`, `invites` | Initial full snapshot on connect. Replace all cached client state. |
| `presence` | `player` (`Player`) | A friend or fellow party member came online, went offline, or changed name, avatar, status or presence. |
| `friend_request` | `from` (`User`) | New incoming friend request. |
| `friend_added` | `friend` (`Player`) | Sent to both sides when a friendship is formed. |
| `friend_removed` | `xuid` | Sent to both sides when a friendship ends, a request is withdrawn, or a block removes a connection. |
| `invite` | `invite` (`InviteView`) | New game or party invitation (also delivered in `hello` while unexpired). |
| `party` | `event`, `xuid`, `party` (`PartyView`) | Full party snapshot after `event` ∈ `{"joined", "left", "kicked", "promoted", "session", "settings"}`. Ignore snapshots with `revision` older than your current copy. |
| `party_left` | `party_id`, `reason` | Caller exited `party_id`; `reason` ∈ `{"left", "kicked", "timed_out"}`. |
| `achievement` | `unlocked`, `gamerscore` | What the caller just unlocked, on every device: `unlocked` is `[{ "title_id", "title_name", "id", "name", "description", "gamerscore", "unlocked_at", "rarity_pct" }]`, `gamerscore` the new total. One frame per request. |
| `message` | `message` | A new message, as in `GET /v1/messages`. |
| `error` | `code`, `message` | Rejection of the client's last WebSocket frame. |

---

## 5. Behavior Summary

- **Friends:** Mutual only. Cap: **100** friends, **50** outgoing requests, **100** incoming requests. Blocking is invisible to the blocked player: requests and invites from a blocked player appear accepted/sent to the sender but are never delivered.
- **Presence:** Broadcast only to mutual friends and members of the caller's current party (deduplicated). Never persisted to disk.
- **Invitations:** Held in memory for **10 minutes**, max **20** per recipient (oldest dropped on overflow). A new invite from the same sender of the same `kind` (`game` or `party`) replaces the previous one. Delivered in `hello` if the recipient connects while it is still valid (useful when launching another title).
- **Parties:** Persisted in SQLite, max **8** members (`PARTY_MAX`). Disconnected members keep their slot for a **15-minute** grace period (`party_grace`) so switching titles or rebooting does not kick them; after the grace period, the sweep task removes them (`reason: "timed_out"`). On leader departure or promotion, `session` is cleared.

---

## 6. Error Format & Codes

Every HTTP error returns:

```json
{
  "error": {
    "code": "bad_gamertag",
    "message": "a gamertag is 3 to 15 letters, digits, single spaces, - or _, and starts with a letter"
  }
}
```

Clients should branch on `error.code`, not `error.message`. Responses with `429` or `503` include `Retry-After: 10`.

| HTTP Status | Error Codes | Meaning |
|---|---|---|
| `400` | `bad_key`, `bad_code`, `bad_gamertag`, `bad_session`, `yourself`, `too_many_recipients`, `bad_title`, `bad_name`, `bad_text`, `bad_achievement`, `bad_batch`, `bad_score`, `bad_stats`, `bad_lobby`, `bad_save`, `bad_hash` | Invalid domain argument. |
| `400`, `413`, `415`, `422` | `bad_request` | Malformed JSON, wrong content type, oversized body, or missing/invalid field types. |
| `401` | `unauthorized` | Missing, invalid, or expired Bearer token; re-authenticate. |
| `401` | `bad_signature` | Unknown/expired/reused nonce or invalid P-256 signature; request a new challenge. |
| `403` | `not_leader`, `not_friends`, `bad_link_code`, `device_revoked`, `saves_disabled`, `read_only` | Not allowed, or not possible here. |
| `404` | `not_found`, `unknown_achievement` | Resource does not exist or caller is not authorized to know it exists (private parties, blocked players). |
| `408` | `too_slow` | A save took over 60 seconds to arrive. |
| `409` | `xuid_taken`, `in_party`, `party_full`, `no_party`, `friends_full`, `requests_full`, `blocked`, `key_in_use`, `devices_full`, `last_device`, `titles_full`, `achievements_full`, `boards_full`, `scores_full`, `mode_conflict`, `inbox_full`, `version_conflict`, `saves_full` | State conflict or capacity limit reached. |
| `413` | `save_too_large` | More than 2 MiB. |
| `429` | `rate_limited` | Token bucket exhausted (`Retry-After: 10`). |
| `500` | `internal` | Unexpected server/database error. |
| `503` | `busy` | Server capacity reached (`max_users`, `max_sockets`, `MAX_CHALLENGES`, lobbies, or 8 saves being received at once; `Retry-After: 10`). |
| `507` | `storage_full` | The room for all players' saves (`XENON_LIVE_SAVES_TOTAL_MB`) is used up. |

WebSocket-only error codes (sent inside `{"type": "error", "code": ..., "message": ...}`):
- `bad_message` — Invalid JSON or unrecognized client frame type/field format.
- `bad_presence` — `rich_presence` > 64 chars or contains control chars, or `joinable: true` without `xsession_info`.
- `bad_session` — `xsession_info` has an all-zero session ID or host `XNADDR`.

---

## 7. Rate Limits & Default Caps

All rate limits use in-memory token buckets (`burst` + steady `per_minute` refill). Buckets are evicted by the background sweep (every 30 s) once full again. "Per IP" is one IPv4 address or one IPv6 `/64`.

| Scope | Limit / Cap | Default |
|---|---|---|
| Per IP — auth (`/v1/auth/challenge`, `/v1/auth/verify`, `/v1/devices/claim`) | Token bucket | `30` burst, `20 / min` |
| Per IP — new account registration | Token bucket | `10` burst, `0.2 / min` (1 per 5 min) |
| Per player — authenticated HTTP requests | Token bucket | `60` burst, `120 / min` |
| Per player — messages sent | Token bucket | `10` burst, `20 / min` |
| Per player — saves stored and fetched | Token bucket | `40` burst, `12 / min` |
| Per IP — web pages | Token bucket | `60` burst, `60 / min` |
| Per WebSocket — client frames | Token bucket (closes on overflow) | `20` burst, `60 / min` |
| Server-wide accounts (`max_users`) | Hard cap | `100,000` |
| Server-wide WebSockets (`max_sockets`) | Hard cap | `2,000` |
| Server-wide active auth challenges | Hard cap | `4,096` |
| WebSockets per player | Evicts oldest | `3` |
| Friends / Outgoing / Incoming requests | Per player | `100` / `50` / `100` |
| Party members | Per party | `8` |
| Pending invitations | Per recipient | `20` (10 min TTL) |
| Recipients per `POST /v1/invites` | Per request | `32` |
| Devices | Per player | `8` |
| Titles played / leaderboards with a score | Per player | `512` / `2,048` |
| Achievements per unlock request | Per request | `32` |
| Leaderboards | Per title | `256` |
| Lobbies | Server-wide / per host | `2,000` / `1` |
| Recent players | Per player | `50` |
| Messages: unread / read / age | Per player | `50` / `100` / 7 days |
| Saves: size / count / total | Per player | 2 MiB / `32` / 16 MiB |
| Saves of all players | Server-wide | 4 GiB |

---

## 8. Web Pages

Off unless `XENON_LIVE_PUBLIC_WEB=1`. Plain HTML from the same binary, without cookies, and nothing loaded from elsewhere.

| Path | Shows |
|---|---|
| `/` | Whether the server is up, players online, open lobbies, recent players, games, and a field for a friend code. |
| `/u/{friend_code}` | A player's public card: gamertag, zone, motto, bio, Gamerscore, recent games and achievements. |
| `/compare?a={friend_code}&b={friend_code}` | The achievements of two players side by side, in the games both have among their recent ones. |
| `/games/{title_id}` | A game's lobbies, achievements with rarity, and top 25 (`?board=` for another leaderboard). |

The pages show no presence, friends, private lobbies or join data. A player who appears offline is not betrayed by them. Turning them on makes cards readable by anyone who has the friend code, without signing in.

"Recent players" are the last ones whose score a leaderboard took since the server started, by name and with the day: no more than the leaderboard shows. Friend codes are in no list.

`xenon-live --demo` serves these pages with made-up players, from memory. It answers everything but `GET` and `HEAD` with `403 read_only`, and is the only server whose lists link to the cards.

---

## 9. Security & Privacy Model

- **Persisted in SQLite:** `xuid`, public keys with their device labels and the time they were added, `friend_code`, `gamertag`, motto, bio, avatar number, zone, appearance, and when the account was made; friendships, friend requests, blocks; parties and party memberships; per title, when it was last played; achievements and scores with their times; the last 50 players met; messages for up to 7 days, readable by the operator; saves, as ciphertext; `meta.token_key`.
- **In memory only:** Active WebSockets, live presence, lobbies, pairing codes, pending invitations, auth nonces, rate-limit buckets, and who last set a score.
- **Never stored or logged:** Real names, emails, passwords, client IP addresses, session blobs of presence and lobbies, or a history of when someone was online.
- **Blocks are silent and work both ways:** A blocked player is not told, and disappears from leaderboards, lobbies and recent players as the blocker does for them.
- **Reverse-proxy trust assumption:** `xenon-live` reads the last address in `X-Forwarded-For` (falling back to the TCP peer address) for per-IP rate limiting. Deploy it strictly on loopback (`127.0.0.1`) behind a reverse proxy that overwrites any client-supplied `X-Forwarded-For` header.
