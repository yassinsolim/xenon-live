# xenon-live Protocol Specification

This document specifies the HTTP and WebSocket API exposed by `xenon-live` (protocol `v1`).

## 1. Conventions

- **Encoding:** All HTTP request/response bodies and WebSocket frames are UTF-8 JSON.
- **Body limit:** HTTP request bodies are capped at **8 KiB** (`8192` bytes). Client-to-server WebSocket frames are capped at **4 KiB** (`4096` bytes).
- **Identifiers as hex strings:** Fixed-width binary and 64-bit integer identifiers are serialized as lowercase hexadecimal strings (to avoid IEEE-754 precision loss in JSON parsers):
  - `xuid`: 16 hex digits (64-bit big-endian online XUID, always prefixed with `0009`).
  - `title_id`: 8 hex digits (32-bit big-endian Xbox 360 title ID).
  - `xsession_info`: 120 hex digits (60-byte Xbox 360 `XSESSION_INFO`).
- **Authentication:** Every endpoint except `GET /health`, `POST /v1/auth/challenge`, and `POST /v1/auth/verify` requires `Authorization: Bearer <token>` in the HTTP header (including the WebSocket upgrade). Query-string tokens are never accepted.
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

### Session Tokens

Tokens have the form `v1.<xuid>.<expires_unix_s>.<hmac_sha256_hex>` and expire after **24 hours**. The 32-byte HMAC signing key is generated on first start and stored in SQLite (`meta.token_key`) so restarts do not sign players out. Deleting `token_key` and restarting revokes all issued tokens.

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
- **`Player`**: `{ "xuid": "...", "gamertag": "...", "friend_code": "...", "online": true, "presence": <Presence | null> }`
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

#### Profile & Discovery

| Method & Path | Request Body | Success Response | Notes |
|---|---|---|---|
| `GET /v1/me` | — | `200` `{ ...User, "party_id": <string \| null> }` | Current player profile and active party ID. |
| `PATCH /v1/me` | `{ "gamertag": "..." }` | `200` `{ ...User, "party_id": <string \| null> }` | Updates gamertag and pushes `presence` to friends and party members. |
| `GET /v1/lookup?code=XXXX-YYYY` | — | `200` `User` | Resolves a friend code; never leaks presence or online status. |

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
- **Multi-device:** Up to **3 concurrent sockets** per player. Connecting a 4th closes the oldest. A player's effective presence is the most recently updated socket's presence; disconnecting a socket falls back to the next newest remaining socket or marks the player offline when none remain.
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
| `presence` | `player` (`Player`) | A friend or fellow party member came online, went offline, renamed, or changed presence. |
| `friend_request` | `from` (`User`) | New incoming friend request. |
| `friend_added` | `friend` (`Player`) | Sent to both sides when a friendship is formed. |
| `friend_removed` | `xuid` | Sent to both sides when a friendship ends, a request is withdrawn, or a block removes a connection. |
| `invite` | `invite` (`InviteView`) | New game or party invitation (also delivered in `hello` while unexpired). |
| `party` | `event`, `xuid`, `party` (`PartyView`) | Full party snapshot after `event` ∈ `{"joined", "left", "kicked", "promoted", "session", "settings"}`. Ignore snapshots with `revision` older than your current copy. |
| `party_left` | `party_id`, `reason` | Caller exited `party_id`; `reason` ∈ `{"left", "kicked", "timed_out"}`. |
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
| `400` | `bad_key`, `bad_code`, `bad_gamertag`, `bad_session`, `yourself`, `too_many_recipients` | Invalid domain argument. |
| `400`, `413`, `415`, `422` | `bad_request` | Malformed JSON, wrong content type, oversized body, or missing/invalid field types. |
| `401` | `unauthorized` | Missing, invalid, or expired Bearer token; re-authenticate. |
| `401` | `bad_signature` | Unknown/expired/reused nonce or invalid P-256 signature; request a new challenge. |
| `403` | `not_leader`, `not_friends` | Action requires party leadership or a valid friend/party relationship. |
| `404` | `not_found` | Resource does not exist or caller is not authorized to know it exists (private parties). |
| `409` | `xuid_taken`, `in_party`, `party_full`, `no_party`, `friends_full`, `requests_full`, `blocked` | State conflict or capacity limit reached. |
| `429` | `rate_limited` | Token bucket exhausted (`Retry-After: 10`). |
| `500` | `internal` | Unexpected server/database error. |
| `503` | `busy` | Server capacity reached (`max_users`, `max_sockets`, or `MAX_CHALLENGES`; `Retry-After: 10`). |

WebSocket-only error codes (sent inside `{"type": "error", "code": ..., "message": ...}`):
- `bad_message` — Invalid JSON or unrecognized client frame type/field format.
- `bad_presence` — `rich_presence` > 64 chars or contains control chars, or `joinable: true` without `xsession_info`.
- `bad_session` — `xsession_info` has an all-zero session ID or host `XNADDR`.

---

## 7. Rate Limits & Default Caps

All rate limits use in-memory token buckets (`burst` + steady `per_minute` refill). Buckets are evicted by the background sweep (every 30 s) once full again.

| Scope | Limit / Cap | Default |
|---|---|---|
| Per IP — auth (`/v1/auth/challenge`, `/v1/auth/verify`) | Token bucket | `30` burst, `20 / min` |
| Per IP — new account registration | Token bucket | `10` burst, `0.2 / min` (1 per 5 min) |
| Per player — authenticated HTTP requests | Token bucket | `60` burst, `120 / min` |
| Per WebSocket — client frames | Token bucket (closes on overflow) | `20` burst, `60 / min` |
| Server-wide accounts (`max_users`) | Hard cap | `100,000` |
| Server-wide WebSockets (`max_sockets`) | Hard cap | `2,000` |
| Server-wide active auth challenges | Hard cap | `4,096` |
| WebSockets per player | Evicts oldest | `3` |
| Friends / Outgoing / Incoming requests | Per player | `100` / `50` / `100` |
| Party members | Per party | `8` |
| Pending invitations | Per recipient | `20` (10 min TTL) |
| Recipients per `POST /v1/invites` | Per request | `32` |

---

## 8. Security & Privacy Model

- **Persisted in SQLite:** `xuid`, 65-byte `public_key`, `friend_code`, `gamertag`; friendships, friend requests, blocks; parties and party memberships; `meta.token_key`.
- **In memory only:** Active WebSockets, live presence, pending invitations, auth nonces, rate-limit buckets.
- **Never stored or logged:** Real names, emails, passwords, client IP addresses on disk/logs, timestamps of activity, or play history.
- **Reverse-proxy trust assumption:** `xenon-live` reads the last address in `X-Forwarded-For` (falling back to the TCP peer address) for per-IP rate limiting. Deploy it strictly on loopback (`127.0.0.1`) behind a reverse proxy that overwrites any client-supplied `X-Forwarded-For` header.
