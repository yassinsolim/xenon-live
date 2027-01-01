"""python -m unittest discover -s tests"""

import contextlib
import hashlib
import io
import random
import re
import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

import migrate_mw2_social as tool  # noqa: E402

PLAYERS = 40


def schema(name):
    """A step of src/db.rs. Its first is the schema of mw2-social as well."""
    text = (ROOT / "src" / "db.rs").read_text(encoding="utf-8")
    return re.search(rf'^const {name}: &str = "\n(.*?)^";', text, re.S | re.M).group(1)


def xuid_of(key):
    return 0x0009 << 48 | int.from_bytes(hashlib.sha256(key).digest()[:6], "big")


def make_source(path):
    """A file as mw2-social leaves it, with its connection still open."""
    some = random.Random(7)
    db = sqlite3.connect(path, isolation_level=None)
    db.execute("PRAGMA journal_mode = WAL")
    db.execute("PRAGMA foreign_keys = ON")
    db.executescript(schema("V1") + "PRAGMA user_version = 1;")
    db.execute("INSERT INTO meta VALUES ('token_key', ?)", (some.randbytes(32),))
    players = []
    for number in range(PLAYERS):
        key = b"\x04" + some.randbytes(64)
        players.append(xuid_of(key))
        # Codes are kept, not made again: xenon-live would derive others.
        db.execute("INSERT INTO users VALUES (?, ?, ?, ?)", (players[-1], key, f"{number:04d}-MW2X", f"Player {number}"))
    for one, other in zip(players, players[1:]):
        db.executemany("INSERT INTO friends VALUES (?, ?)", [(one, other), (other, one)])
    db.execute("INSERT INTO friend_requests VALUES (?, ?)", (players[0], players[5]))
    db.execute("INSERT INTO blocks VALUES (?, ?)", (players[3], players[9]))
    db.execute("INSERT INTO parties VALUES ('ab', ?, 1, 3, 1096157207, 2, 0, ?)", (players[0], some.randbytes(60)))
    db.execute("INSERT INTO parties VALUES ('cd', ?, 0, 1, NULL, NULL, NULL, NULL)", (players[4],))
    for party, member in (("ab", 0), ("ab", 1), ("cd", 4)):
        db.execute("INSERT INTO party_members (party, xuid) VALUES (?, ?)", (party, players[member]))
    return db, players


class Migration(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.source, self.dest = self.folder / "social.db", self.folder / "xenon-live.db"
        self.live, self.players = make_source(self.source)
        self.addCleanup(self.live.close)

    def run_tool(self, **options):
        return tool.migrate(self.source, self.dest, say=lambda _: None, **options)

    def refused(self, why, **options):
        with self.assertRaisesRegex(tool.Refused, why):
            self.run_tool(**options)

    @contextlib.contextmanager
    def open(self, path):
        db = sqlite3.connect(path, isolation_level=None)
        try:
            yield db
        finally:
            db.close()

    def names(self):
        return sorted(path.name for path in self.folder.iterdir())

    def test_the_schema_is_the_servers(self):
        self.assertEqual(tool.V2.strip(), schema("V2").strip())
        with self.open(":memory:") as fresh:
            fresh.executescript(schema("V1") + schema("V2"))
            wanted = fresh.execute("SELECT type, name, sql FROM sqlite_schema ORDER BY name").fetchall()
        self.run_tool()
        with self.open(self.dest) as made:
            self.assertEqual(made.execute("SELECT type, name, sql FROM sqlite_schema ORDER BY name").fetchall(), wanted)

    def test_everything_arrives_while_the_server_runs(self):
        # Still in the WAL: a copy of the file alone would miss it.
        self.assertGreater((self.folder / "social.db-wal").stat().st_size, 0)
        before = list(self.live.iterdump())
        self.assertEqual(self.run_tool(), "made")
        self.assertEqual(list(self.live.iterdump()), before)
        with self.open(self.dest) as made:
            for table, columns in tool.TABLES.items():
                query = f"SELECT {', '.join(columns)} FROM {table} ORDER BY 1, 2"
                kept = [row for row in made.execute(query) if row[0] not in tool.OWN_META]
                self.assertEqual(kept, self.live.execute(query).fetchall(), table)
            keys = made.execute("SELECT xuid, public_key, label, added_at FROM user_keys ORDER BY xuid").fetchall()
            users = self.live.execute("SELECT xuid, public_key, '', NULL FROM users ORDER BY xuid").fetchall()
            self.assertEqual(len(users), PLAYERS)
            self.assertEqual(keys, users)
            self.assertEqual(made.execute("PRAGMA user_version").fetchone(), (2,))
            # The next to join a party still comes after those who are in it.
            made.execute("DELETE FROM party_members")
            made.execute("INSERT INTO party_members (party, xuid) VALUES ('ab', ?)", (self.players[7],))
            self.assertEqual(made.execute("SELECT joined FROM party_members").fetchone(), (4,))

    def test_the_backup_is_a_whole_source(self):
        before = list(self.live.iterdump())
        self.run_tool()
        backup, = self.folder.glob("social.db.*.backup")
        with self.open(backup) as saved:
            self.assertEqual(list(saved.iterdump()), before)
            self.assertEqual(saved.execute("PRAGMA user_version").fetchone(), (1,))

    def test_a_stopped_source_is_left_without_new_files(self):
        self.live.close()
        self.assertEqual(self.names(), ["social.db"])
        whole = self.source.read_bytes()
        self.assertEqual(self.run_tool(dry_run=True), "make")
        self.assertEqual(self.names(), ["social.db"])
        self.run_tool()
        self.assertEqual(self.source.read_bytes(), whole)
        self.assertEqual(len(self.names()), 3)

    def test_a_dry_run_writes_nothing(self):
        before = self.names()
        self.assertEqual(self.run_tool(dry_run=True), "make")
        self.assertEqual(self.names(), before)

    def test_again_changes_nothing(self):
        self.run_tool()
        names, whole = self.names(), self.dest.read_bytes()
        self.assertEqual(self.run_tool(), "kept")
        self.assertEqual((self.names(), self.dest.read_bytes()), (names, whole))
        # Nor does it once players have used the new server.
        with self.open(self.dest) as new:
            new.execute("UPDATE users SET motto = 'Sideways'")
        self.assertEqual(self.run_tool(), "kept")
        with self.open(self.dest) as new:
            self.assertEqual(new.execute("SELECT DISTINCT motto FROM users").fetchall(), [("Sideways",)])

    def test_a_second_run_takes_what_came_in_between(self):
        self.run_tool()
        self.live.execute("DELETE FROM friends WHERE ? IN (xuid, friend)", (self.players[1],))
        self.live.execute("UPDATE users SET gamertag = 'Renamed' WHERE xuid = ?", (self.players[2],))
        self.assertEqual(self.run_tool(dry_run=True), "renew")
        with mock.patch.object(tool.time, "strftime", return_value="later"):
            self.assertEqual(self.run_tool(), "renewed")
        self.assertIn("xenon-live.db.later.backup", self.names())
        with self.open(self.dest) as new:
            count = new.execute("SELECT count(*) FROM friends").fetchone()
            self.assertEqual(count, self.live.execute("SELECT count(*) FROM friends").fetchone())
            self.assertEqual(new.execute("SELECT count(*) FROM users WHERE gamertag = 'Renamed'").fetchone(), (1,))

    def test_what_players_did_on_the_new_server_is_never_replaced(self):
        for change in (
            "UPDATE users SET bio = 'Hi'",
            "DELETE FROM blocks",
            "INSERT INTO titles VALUES (1, 1)",
            "INSERT INTO user_keys (xuid, public_key, label) SELECT xuid, x'04', 'Phone' FROM users LIMIT 1",
        ):
            with self.subTest(change):
                self.dest.unlink(missing_ok=True)
                with mock.patch.object(tool.time, "strftime", return_value=str(hash(change))):
                    self.run_tool()
                with self.open(self.dest) as new:
                    new.execute(change)
                self.live.execute("UPDATE users SET gamertag = ? WHERE xuid = ?", (change, self.players[0]))
                whole = self.dest.read_bytes()
                self.refused("in use since")
                self.assertEqual(self.dest.read_bytes(), whole)

    def test_a_destination_that_is_open_is_not_replaced(self):
        self.run_tool()
        with self.open(self.dest) as server:
            server.execute("PRAGMA journal_mode = WAL")
            server.execute("SELECT count(*) FROM users").fetchone()
            self.live.execute("DELETE FROM blocks")
            with mock.patch.object(tool.time, "strftime", return_value="later"):
                self.refused("stop xenon-live first")
            self.assertEqual(server.execute("SELECT count(*) FROM blocks").fetchone(), (1,))
        self.assertFalse([name for name in self.names() if name.endswith(".new")])

    def test_someone_elses_destination_is_left_alone(self):
        for version in (0, 1, 2, 3):
            with self.subTest(version):
                self.dest.unlink(missing_ok=True)
                with self.open(self.dest) as other:
                    other.executescript(schema("V1") + schema("V2") + f"PRAGMA user_version = {version};")
                whole = self.dest.read_bytes()
                self.refused("not made by this tool")
                self.assertEqual(self.dest.read_bytes(), whole)

    def test_a_source_that_is_not_right_makes_nothing(self):
        for change, why in (
            ("PRAGMA user_version = 2", "version 2"),
            ("UPDATE users SET public_key = x'04' WHERE friend_code = '0007-MW2X'", "not that of their key"),
            ("PRAGMA foreign_keys = OFF; DELETE FROM parties WHERE id = 'cd'", "refer to players or parties"),
            ("ALTER TABLE users ADD COLUMN email TEXT", "table users is another one"),
        ):
            with self.subTest(change):
                self.live.close()
                self.source.unlink()
                self.live, _ = make_source(self.source)
                self.live.executescript(change)
                self.refused(why)
                self.assertFalse(self.dest.exists())
                self.assertFalse(list(self.folder.glob("*.backup")))
        self.live.close()

    def test_a_damaged_source_makes_nothing(self):
        self.live.close()
        whole = bytearray(self.source.read_bytes())
        whole[4096 * 2 : 4096 * 6] = b"\xff" * 4096 * 4
        self.source.write_bytes(whole)
        with contextlib.redirect_stderr(io.StringIO()) as said, contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(tool.main(["--source", str(self.source), "--dest", str(self.dest)]), 1)
        self.assertIn("Not migrated", said.getvalue())
        self.assertFalse(self.dest.exists())

    def test_a_copy_that_is_not_whole_is_thrown_away(self):
        upgrade = tool.upgrade

        def lose_one(connection, mark):
            upgrade(connection, mark)
            connection.execute("DELETE FROM blocks")

        with mock.patch.object(tool, "upgrade", lose_one):
            self.refused("blocks did not arrive whole: 0 rows of 1")
        self.assertFalse(self.dest.exists())
        self.assertFalse([name for name in self.names() if ".new" in name])

    def test_paths_that_cannot_be_right(self):
        with self.assertRaisesRegex(tool.Refused, "same file"):
            tool.migrate(self.source, self.source, say=lambda _: None)
        with self.assertRaisesRegex(tool.Refused, "not a file"):
            tool.migrate(self.folder / "none.db", self.dest, say=lambda _: None)
        with self.assertRaisesRegex(tool.Refused, "not a folder"):
            tool.migrate(self.source, self.folder / "none" / "x.db", say=lambda _: None)


if __name__ == "__main__":
    unittest.main()
