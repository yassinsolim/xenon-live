#!/usr/bin/env python3
"""Makes an xenon-live database out of one of mw2-social. See tools/README.md.

The source is only ever read, and may be in use. What is made of it is checked
row by row in a file of its own, which then takes the destination's place in
one step: an error at any point leaves the destination as it was.

Needs Python 3.9 and SQLite 3.37, and nothing else.
"""

import argparse
import contextlib
import hashlib
import os
import sqlite3
import sys
import time
from pathlib import Path

# What mw2-social's file has, which is also version 1 of xenon-live's.
TABLES = {
    "meta": ["key", "value"],
    "users": ["xuid", "public_key", "friend_code", "gamertag"],
    "friend_requests": ["sender", "recipient"],
    "friends": ["xuid", "friend"],
    "blocks": ["xuid", "blocked"],
    "parties": ["id", "leader", "open", "revision", "title_id", "network_version", "find_game", "xsession_info"],
    "party_members": ["joined", "party", "xuid"],
}

# Version 2, as in src/db.rs. A released version never changes, and
# tests/test_migrate_mw2_social.py compares the two.
V2 = """
ALTER TABLE users ADD COLUMN motto TEXT NOT NULL DEFAULT '';
ALTER TABLE users ADD COLUMN bio TEXT NOT NULL DEFAULT '';
ALTER TABLE users ADD COLUMN avatar_id INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN zone INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN appearance INTEGER NOT NULL DEFAULT 0;
-- NULL for a player from before this version: nobody wrote it down.
ALTER TABLE users ADD COLUMN created_at INTEGER;
-- The keys that sign in to an account. users.public_key stays the key its XUID
-- was made from, whether or not that one may still sign in.
CREATE TABLE user_keys (
    key_id     INTEGER PRIMARY KEY AUTOINCREMENT,
    xuid       INTEGER NOT NULL REFERENCES users,
    public_key BLOB NOT NULL UNIQUE,
    label      TEXT NOT NULL,
    added_at   INTEGER
) STRICT;
CREATE INDEX user_keys_xuid ON user_keys (xuid);
INSERT INTO user_keys (xuid, public_key, label) SELECT xuid, public_key, '' FROM users;
-- Counted as they grow: a rarity is two lookups and not two scans.
CREATE TABLE titles (title_id INTEGER PRIMARY KEY, players INTEGER NOT NULL) STRICT;
CREATE TABLE achievement_stats (
    title_id INTEGER NOT NULL,
    id       INTEGER NOT NULL,
    unlocks  INTEGER NOT NULL,
    PRIMARY KEY (title_id, id)
) STRICT, WITHOUT ROWID;
CREATE TABLE user_titles (
    xuid           INTEGER NOT NULL REFERENCES users,
    title_id       INTEGER NOT NULL,
    -- 0 when only ever played while appearing offline.
    last_played_at INTEGER NOT NULL,
    PRIMARY KEY (xuid, title_id)
) STRICT, WITHOUT ROWID;
CREATE TABLE achievements (
    xuid        INTEGER NOT NULL REFERENCES users,
    title_id    INTEGER NOT NULL,
    id          INTEGER NOT NULL,
    gamerscore  INTEGER NOT NULL,
    -- Whether the gamerscore is the client's own word: the title has no manifest.
    declared    INTEGER NOT NULL,
    unlocked_at INTEGER NOT NULL,
    PRIMARY KEY (xuid, title_id, id)
) STRICT, WITHOUT ROWID;
CREATE INDEX achievements_title ON achievements (title_id, id);
CREATE TABLE boards (
    board    INTEGER PRIMARY KEY,
    title_id INTEGER NOT NULL,
    name     TEXT NOT NULL,
    mode     INTEGER NOT NULL,
    UNIQUE (title_id, name)
) STRICT;
CREATE TABLE scores (
    board      INTEGER NOT NULL REFERENCES boards,
    xuid       INTEGER NOT NULL REFERENCES users,
    -- The score, negated where the highest is best: the best is always the least.
    place      INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    stats      TEXT,
    PRIMARY KEY (board, xuid)
) STRICT, WITHOUT ROWID;
CREATE INDEX scores_place ON scores (board, place, updated_at, xuid);
CREATE INDEX scores_xuid ON scores (xuid);
CREATE TABLE recent_players (
    xuid     INTEGER NOT NULL REFERENCES users,
    met      INTEGER NOT NULL REFERENCES users,
    title_id INTEGER NOT NULL,
    met_at   INTEGER NOT NULL,
    PRIMARY KEY (xuid, met)
) STRICT, WITHOUT ROWID;
CREATE TABLE messages (
    seq       INTEGER PRIMARY KEY AUTOINCREMENT,
    id        TEXT NOT NULL UNIQUE,
    sender    INTEGER NOT NULL REFERENCES users,
    recipient INTEGER NOT NULL REFERENCES users,
    text      TEXT NOT NULL,
    sent_at   INTEGER NOT NULL,
    read      INTEGER NOT NULL
) STRICT;
CREATE INDEX messages_recipient ON messages (recipient);
CREATE INDEX messages_sent ON messages (sent_at);
CREATE TABLE saves (
    save       INTEGER PRIMARY KEY,
    xuid       INTEGER NOT NULL REFERENCES users,
    title_id   INTEGER NOT NULL,
    slot       TEXT NOT NULL,
    version    INTEGER NOT NULL,
    size       INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    nonce      BLOB NOT NULL,
    sha256     BLOB NOT NULL,
    -- Last, so that a list of saves does not read through them.
    data       BLOB NOT NULL,
    UNIQUE (xuid, title_id, slot)
) STRICT;
CREATE INDEX saves_size ON saves (size);
"""

# In `meta` of the destination: the digest of the source it was made from.
MARK = "mw2_social_import"
# What xenon-live writes for itself, or this tool does.
OWN_META = ("schema_version", MARK)


class Refused(Exception):
    """Nothing was changed, and why."""


def connect(path, mode):
    connection = sqlite3.connect(f"{path.resolve().as_uri()}?{mode}", uri=True, isolation_level=None, timeout=5)
    connection.execute("PRAGMA foreign_keys = ON")
    return connection


def beside(path, suffix):
    return path.with_name(path.name + suffix)


@contextlib.contextmanager
def reading(path):
    """A connection that leaves nothing behind.

    Without a WAL nobody has the file open. Reading it the usual way would then
    make one, owned by whoever runs this, that the server could not write to.
    """
    if not path.is_file():
        raise Refused(f"{path} is not a file")
    closed = not beside(path, "-wal").exists()
    connection = connect(path, "immutable=1" if closed else "mode=ro")
    try:
        yield connection
    finally:
        connection.close()
    if closed and beside(path, "-wal").exists():
        raise Refused(f"{path} was opened by a server meanwhile: run this again")


def rows(connection, table, columns=None):
    names = ", ".join(columns or TABLES[table])
    found = connection.execute(f"SELECT {names} FROM {table}").fetchall()
    if table == "meta":
        found = [row for row in found if row[0] not in OWN_META]
    return sorted(found, key=repr)


def contents(connection):
    return {table: rows(connection, table) for table in TABLES}


def digest(found):
    return hashlib.sha256(repr(sorted(found.items())).encode()).hexdigest()


def check_file(connection, name):
    problems = [row[0] for row in connection.execute("PRAGMA integrity_check")]
    if problems != ["ok"]:
        raise Refused(f"{name} is damaged: {problems[0]}")
    if connection.execute("PRAGMA foreign_key_check").fetchone():
        raise Refused(f"{name} has rows that refer to players or parties it does not have")


def check_source(connection, name):
    version = connection.execute("PRAGMA user_version").fetchone()[0]
    if version != 1:
        raise Refused(f"{name} has version {version}, and mw2-social's is 1")
    for table, columns in TABLES.items():
        if [row[1] for row in connection.execute(f"PRAGMA table_info({table})")] != columns:
            raise Refused(f"{name} is not of mw2-social: its table {table} is another one")
    check_file(connection, name)
    for xuid, key in connection.execute("SELECT xuid, public_key FROM users"):
        if len(key) != 65 or key[0] != 4 or xuid != 0x0009 << 48 | int.from_bytes(hashlib.sha256(key).digest()[:6], "big"):
            raise Refused(f"{name} has a player whose XUID is not that of their key: {xuid:016x}")


def upgrade(connection, mark):
    connection.executescript(f"BEGIN IMMEDIATE;\n{V2}\nCOMMIT;")
    connection.execute("BEGIN IMMEDIATE")
    for key, value in (("schema_version", b"2"), (MARK, mark.encode())):
        connection.execute("INSERT OR REPLACE INTO meta (key, value) VALUES (?, ?)", (key, value))
    connection.execute("PRAGMA user_version = 2")
    connection.execute("COMMIT")


def check_made(connection, source):
    """Every row of the source, no others, and each player's key as their device."""
    check_file(connection, "the new database")
    made = contents(connection)
    for table, wanted in source.items():
        if made[table] != wanted:
            raise Refused(f"the table {table} did not arrive whole: {len(made[table])} rows of {len(wanted)}")
    if not unused(connection):
        raise Refused("the keys of the players did not arrive whole")


def unused(connection):
    """Whether no xenon-live has written to what this tool made."""
    players = sorted(connection.execute("SELECT xuid, public_key FROM users"))
    keys = sorted(connection.execute("SELECT xuid, public_key FROM user_keys WHERE label = '' AND added_at IS NULL"))
    if players != keys or connection.execute("SELECT count(*) FROM user_keys").fetchone()[0] != len(keys):
        return False
    changed = "motto <> '' OR bio <> '' OR avatar_id <> 0 OR zone <> 0 OR appearance <> 0 OR created_at IS NOT NULL"
    if connection.execute(f"SELECT 1 FROM users WHERE {changed}").fetchone():
        return False
    later = ("titles", "user_titles", "achievements", "boards", "scores", "recent_players", "messages", "saves")
    return not any(connection.execute(f"SELECT 1 FROM {table} LIMIT 1").fetchone() for table in later)


def look_at_destination(path, mark):
    """What to do about it: "make" it, "renew" it, or "keep" it."""
    if not path.exists():
        return "make"
    with reading(path) as connection:
        if connection.execute("PRAGMA user_version").fetchone()[0] != 2:
            raise Refused(f"{path} exists and was not made by this tool")
        found = connection.execute("SELECT value FROM meta WHERE key = ?", (MARK,)).fetchone()
        if found is None:
            raise Refused(f"{path} exists and was not made by this tool")
        check_file(connection, str(path))
        if found[0] == mark.encode():
            return "keep"
        if digest(contents(connection)) == found[0].decode() and unused(connection):
            return "renew"
    raise Refused(
        f"{path} is in use since it was made, and the source has changed since: one of the two would be lost. "
        "Only one of the servers may take players at a time; see Rollback in tools/README.md"
    )


def copy(source, path):
    """A whole copy, also of what is still in the WAL, readable by its owner only."""
    os.close(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600))
    target = sqlite3.connect(path, isolation_level=None)
    try:
        source.backup(target)
        # Of one file, until a server opens it.
        target.execute("PRAGMA journal_mode = DELETE")
    finally:
        target.close()
    give_to_owner(path)


def give_to_owner(path):
    """Root makes files for the account that the folder belongs to."""
    if hasattr(os, "geteuid") and os.geteuid() == 0:
        folder = os.stat(path.parent)
        os.chown(path, folder.st_uid, folder.st_gid)


def set_aside(path, backup):
    """A backup of a destination that no server has open."""
    connection = connect(path, "mode=rw")
    try:
        # Only works, and folds the WAL in, when nobody else has it open.
        if connection.execute("PRAGMA journal_mode = DELETE").fetchone()[0] != "delete":
            raise Refused(f"{path} is open in a server: stop xenon-live first")
        copy(connection, backup)
    except sqlite3.OperationalError as error:
        if "locked" not in str(error):
            raise
        raise Refused(f"{path} is open in a server: stop xenon-live first") from error
    finally:
        connection.close()


def sync(path):
    with open(path, "rb+") as file:
        os.fsync(file.fileno())


def migrate(source, destination, backups=None, dry_run=False, say=print):
    """Returns what was done: "made", "renewed" or "kept" ("make", "renew", "keep" of a dry run)."""
    source, destination = Path(source), Path(destination)
    backups = Path(backups) if backups else destination.parent
    if sqlite3.sqlite_version_info < (3, 37):
        raise Refused(f"SQLite 3.37 or newer is needed, and this Python has {sqlite3.sqlite_version}")
    for folder in (destination.parent, backups):
        if not folder.is_dir():
            raise Refused(f"{folder} is not a folder")
    if destination.exists() and source.exists() and source.samefile(destination):
        raise Refused("the source and the destination are the same file")

    with reading(source) as connection:
        # One moment of it, however much is written meanwhile.
        connection.execute("BEGIN")
        check_source(connection, str(source))
        players = contents(connection)
        mark = digest(players)
        for table, found in players.items():
            say(f"{table:16} {len(found):8} rows")
        todo = look_at_destination(destination, mark)
        if todo == "keep":
            say(f"{destination} already has all of it. Nothing to do.")
            return "keep" if dry_run else "kept"
        if dry_run:
            say(f"Dry run: would {todo} {destination}. Nothing was written.")
            return todo

        stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
        saved = backups / f"{source.name}.{stamp}.backup"
        new = beside(destination, f".{os.getpid()}.new")
        try:
            copy(connection, saved)
            copy(connection, new)
            made = sqlite3.connect(new, isolation_level=None)
            try:
                upgrade(made, mark)
                check_made(made, players)
            finally:
                made.close()
            sync(saved)
            sync(new)
            say(f"Backup of the source: {saved}")
            if todo == "renew":
                old = backups / f"{destination.name}.{stamp}.backup"
                set_aside(destination, old)
                say(f"Backup of the destination: {old}")
            os.replace(new, destination)
        finally:
            for left in (new, beside(new, "-journal")):
                left.unlink(missing_ok=True)
    say(f"Checked, and {todo == 'make' and 'made' or 'renewed'}: {destination}")
    return "made" if todo == "make" else "renewed"


def main(arguments=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--source", required=True, type=Path, help="mw2-social's database; only read")
    parser.add_argument("--dest", required=True, type=Path, help="xenon-live's database, to be made")
    parser.add_argument("--backup-dir", type=Path, help="where the backups go (default: the folder of --dest)")
    parser.add_argument("--dry-run", action="store_true", help="check everything and write nothing")
    options = parser.parse_args(arguments)
    try:
        migrate(options.source, options.dest, options.backup_dir, options.dry_run)
    except (Refused, sqlite3.Error, OSError) as error:
        print(f"Not migrated: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
