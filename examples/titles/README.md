# Title manifests

A manifest tells the server what a game has: the names and Gamerscore of its achievements, and its leaderboards. It is optional. Without one, players still unlock achievements and set scores, but with numbers instead of names and with tighter limits (see below).

```bash
XENON_LIVE_TITLES_DIR=/etc/xenon-live/titles xenon-live
```

The folder has one file per game, named after its title ID in lower case: `58455042.json`. The server reads them when it starts, so restart it after a change. A manifest with a mistake stops the start and is named in the error. Files that end in `.schema.json` are skipped.

[`58455042.json`](58455042.json) is a complete example of a game that does not exist. [`title.schema.json`](title.schema.json) is a JSON Schema: with `"$schema": "./title.schema.json"` in the manifest, editors such as VS Code check it while you type.

## Fields

| Field | | |
|---|---|---|
| `title_id` | required | 8 hexadecimal digits, the same as the file name. |
| `title_name` | required | 1 to 64 characters. |
| `achievements` | optional | Up to 512, with 5000 G together at most. |
| `leaderboards` | optional | Up to 256. |

An achievement:

| Field | | |
|---|---|---|
| `id` | required | 0 to 65535, the number the game itself uses. |
| `name` | required | 1 to 64 characters. |
| `description` | optional | Up to 256 characters. |
| `gamerscore` | required | 0 to 1000. |
| `secret` | optional | `true` hides the name and description from players who have not unlocked it. |

A leaderboard:

| Field | | |
|---|---|---|
| `id` | required | 1 to 32 of `a-z 0-9 _ . -`: what the port sends as the board, such as `lap.harbor`. |
| `name` | required | 1 to 64 characters. |
| `mode` | optional | `best_high` (the default), `best_low` for lap times, `replace`, or `increment` for totals. |

Fields that are not listed here are refused, so that a typing error does not go unnoticed.

## With and without

| | With a manifest | Without |
|---|---|---|
| Gamerscore of an achievement | The manifest's. What the game sends is ignored. | What the game sends, up to 200 G each and 2000 G per game. |
| Achievements that are not listed | Refused | |
| Leaderboards that are not listed | Refused, if the manifest lists any | The first score of a board decides its mode. |

A manifest can be added later. Achievements that are already unlocked get its Gamerscore at the next start.

Write names and descriptions yourself. Those of a real game, and its pictures, belong to its publisher.
