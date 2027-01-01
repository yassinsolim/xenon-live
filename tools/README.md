# Moving from mw2-social to xenon-live

`migrate_mw2_social.py` makes an xenon-live database out of one of mw2-social, the server xenon-live grew out of. Players keep their XUID, friend code, gamertag, friends, requests, blocks and party, and stay signed in. It needs Python 3.9 with SQLite 3.37 or newer, and nothing else.

```bash
python3 tools/migrate_mw2_social.py --source social.db --dest xenon-live.db --dry-run
python3 tools/migrate_mw2_social.py --source social.db --dest xenon-live.db
```

| Option | |
|---|---|
| `--source` | mw2-social's database. Only read, and may be in use. |
| `--dest` | The database to make. |
| `--backup-dir` | Where the backups go. Without it, the folder of `--dest`. |
| `--dry-run` | Checks the source and the destination, and writes nothing. |

What it does:

1. Checks the source: `PRAGMA integrity_check`, references, the schema, and that each XUID belongs to its key.
2. Writes a backup of it, `social.db.<UTC time>.backup`, also of what is still in the WAL.
3. Makes the new database beside the destination, and compares every row of every table with the source. Each player's key becomes their first device.
4. Puts it in the destination's place in one step. If anything fails before that, the destination is as it was and the exit code is 1.

Running it again is safe:

| The destination | Then |
|---|---|
| has all of the source | nothing is done |
| was not used yet, and the source has changed | it is made again, after a backup of it |
| is open in a server, and the source has changed | refused |
| was used, and the source has changed since | refused: one of the two would be lost |
| was not made by this tool | refused |

## Without the players noticing

The copy is made while mw2-social runs. Only the switch is an interruption, of a few seconds: clients reconnect by themselves. Both servers listen on port 3078 by default, so the proxy stays as it is.

Two settings of the new server matter:

- `XENON_LIVE_AUDIENCE` must be what `MW2_SOCIAL_AUDIENCE` was. Players sign it.
- `XENON_LIVE_MW2_AUTH=1`, for as long as there are games that were built for mw2-social. Those sign another first line, and could not sign in again without it.

As root, with the units and paths of a usual installation, and xenon-live [installed](../README.md#hosting-it) but not started:

```bash
OLD=/var/lib/mw2-social/social.db
NEW=/var/lib/xenon-live/xenon-live.db
install -d -o xenon-live -g xenon-live -m 700 /var/lib/xenon-live

# A rehearsal, with mw2-social still running.
python3 tools/migrate_mw2_social.py --source $OLD --dest $NEW

# The switch. The second run takes what has changed since the first.
systemctl stop mw2-social
python3 tools/migrate_mw2_social.py --source $OLD --dest $NEW \
  && systemctl disable mw2-social && systemctl enable --now xenon-live \
  || systemctl start mw2-social

curl -fsS http://127.0.0.1:3078/health
```

Files made by root are given to the owner of the folder they are in.

## Rollback

mw2-social's database was never written to, so going back is starting the old server again:

```bash
systemctl disable --now xenon-live
systemctl enable --now mw2-social
```

What players did on xenon-live in the meantime, new accounts included, is not in the old database. Keep the new one: move it away with `mv $NEW $NEW.rolled-back` before the next attempt, or the tool will refuse to replace it.

If the old database is lost as well, its backup takes its place while mw2-social is stopped:

```bash
install -o mw2-social -g mw2-social -m 600 /var/lib/xenon-live/social.db.<UTC time>.backup $OLD
rm -f $OLD-wal $OLD-shm
```

Delete the backups when you are done: they hold the key that session tokens are signed with.

## Tests

```bash
python3 -m unittest discover -s tests
```
