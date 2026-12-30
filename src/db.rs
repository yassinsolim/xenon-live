//! What outlives a restart. The players, their keys, friends, requests, blocks
//! and parties are queried here; the tables of a later feature in that
//! feature's own module. Presence, invitations and lobbies are only ever in
//! memory, and nothing in the file holds an address.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

use crate::{
    models::{PartySession, SESSION_SIZE, SessionInfo, SessionKind, TitleId, User, Xuid},
    now,
};

type Result<T, E = rusqlite::Error> = std::result::Result<T, E>;

/// What each version adds to the one before it. A file is brought up to date in
/// one transaction when it is opened; a step that was released never changes.
const STEPS: [&str; 2] = [V1, V2];
const V1: &str = "
CREATE TABLE meta (key TEXT PRIMARY KEY, value BLOB NOT NULL) STRICT, WITHOUT ROWID;
CREATE TABLE users (
    xuid        INTEGER PRIMARY KEY,
    public_key  BLOB NOT NULL UNIQUE,
    friend_code TEXT NOT NULL UNIQUE,
    gamertag    TEXT NOT NULL
) STRICT;
CREATE TABLE friend_requests (
    sender    INTEGER NOT NULL REFERENCES users,
    recipient INTEGER NOT NULL REFERENCES users,
    PRIMARY KEY (sender, recipient)
) STRICT, WITHOUT ROWID;
CREATE INDEX friend_requests_recipient ON friend_requests (recipient);
-- Both directions of a friendship, so a player's friends are one range.
CREATE TABLE friends (
    xuid   INTEGER NOT NULL REFERENCES users,
    friend INTEGER NOT NULL REFERENCES users,
    PRIMARY KEY (xuid, friend)
) STRICT, WITHOUT ROWID;
CREATE TABLE blocks (
    xuid    INTEGER NOT NULL REFERENCES users,
    blocked INTEGER NOT NULL REFERENCES users,
    PRIMARY KEY (xuid, blocked)
) STRICT, WITHOUT ROWID;
CREATE TABLE parties (
    id              TEXT PRIMARY KEY,
    leader          INTEGER NOT NULL REFERENCES users,
    open            INTEGER NOT NULL,
    revision        INTEGER NOT NULL,
    title_id        INTEGER,
    network_version INTEGER,
    find_game       INTEGER,
    xsession_info   BLOB
) STRICT, WITHOUT ROWID;
CREATE TABLE party_members (
    joined INTEGER PRIMARY KEY AUTOINCREMENT,
    party  TEXT NOT NULL REFERENCES parties ON DELETE CASCADE,
    xuid   INTEGER NOT NULL UNIQUE REFERENCES users
) STRICT;
CREATE INDEX party_members_party ON party_members (party);
";
const V2: &str = "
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
";

pub const USER: &str = "users.xuid, users.gamertag, users.friend_code";

pub struct Db {
    pub(crate) conn: Connection,
}

/// A party as stored: who is online is the hub's to say.
#[derive(Debug)]
pub struct Party {
    pub id: String,
    pub leader: Xuid,
    pub open: bool,
    pub revision: i64,
    pub session: Option<PartySession>,
    pub members: Vec<User>,
}

/// A player's way out of a party.
#[derive(Debug)]
pub struct Left {
    pub id: String,
    /// None when he was the last.
    pub rest: Option<Party>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Requested {
    /// Shown to the other player.
    Sent,
    /// Already sent, or kept from a player who blocked the sender.
    Silent,
    /// The other player had asked too: they are friends now.
    Friends,
}

pub fn key(xuid: Xuid) -> i64 {
    xuid.0.cast_signed()
}

pub fn xuid(row: &Row, column: usize) -> Result<Xuid> {
    Ok(Xuid(row.get::<_, i64>(column)?.cast_unsigned()))
}

/// From the columns of [`USER`], which come first.
pub fn user(row: &Row) -> Result<User> {
    Ok(User { xuid: xuid(row, 0)?, gamertag: row.get(1)?, friend_code: row.get(2)? })
}

/// The version of a file, 0 for a new one. `user_version` is what v0.1 goes by,
/// and refuses a newer file for; since v0.2 it is in `meta` as well, because
/// what `.dump` writes leaves the former out.
fn version(conn: &Connection) -> Result<i64> {
    let version = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > 0 || !conn.table_exists(None, "meta")? {
        return Ok(version);
    }
    let kept = "SELECT CAST(CAST(value AS TEXT) AS INTEGER) FROM meta WHERE key = 'schema_version'";
    Ok(conn.query_row(kept, [], |row| row.get(0)).optional()?.unwrap_or(1))
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let done = version(&tx)?;
    // None for a newer release's file: running on it could lose what that release added.
    let steps = usize::try_from(done).ok().and_then(|done| STEPS.get(done..)).ok_or(rusqlite::Error::InvalidQuery)?;
    for step in steps {
        tx.execute_batch(step)?;
    }
    if !steps.is_empty() {
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('schema_version', CAST(?1 AS BLOB))",
            [STEPS.len().to_string()],
        )?;
    }
    tx.pragma_update(None, "user_version", STEPS.len() as i64)?;
    tx.commit()
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let mut conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "busy_timeout", 2000)?;
        // Saves make the WAL large at times; it does not stay so.
        conn.pragma_update(None, "journal_size_limit", 16 << 20)?;
        conn.set_prepared_statement_cache_capacity(64);
        migrate(&mut conn)?;
        Ok(Self { conn })
    }

    /// The key session tokens are signed with: made on the first run, and kept
    /// so that a restart signs nobody out.
    pub fn token_key(&self) -> Result<[u8; 32]> {
        let made = crate::random::<32>();
        self.conn.execute("INSERT OR IGNORE INTO meta (key, value) VALUES ('token_key', ?1)", [made])?;
        self.conn.query_row("SELECT value FROM meta WHERE key = 'token_key'", [], |row| row.get(0))
    }

    fn one(&self, filter: &str, value: impl rusqlite::ToSql) -> Result<Option<User>> {
        self.conn
            .prepare_cached(&format!("SELECT {USER} FROM users WHERE {filter} = ?1"))?
            .query_row([value], user)
            .optional()
    }

    fn many(&self, tail: &str, who: Xuid) -> Result<Vec<User>> {
        self.conn
            .prepare_cached(&format!("SELECT {USER} FROM {tail} ORDER BY users.gamertag COLLATE NOCASE, users.xuid"))?
            .query_map([key(who)], user)?
            .collect()
    }

    fn exists(&self, table: &str, left: &str, right: &str, a: Xuid, b: Xuid) -> Result<bool> {
        self.conn
            .prepare_cached(&format!("SELECT 1 FROM {table} WHERE {left} = ?1 AND {right} = ?2"))?
            .exists([key(a), key(b)])
    }

    // ---- players ----

    pub fn user(&self, who: Xuid) -> Result<Option<User>> {
        self.one("xuid", key(who))
    }

    pub fn user_by_code(&self, code: &str) -> Result<Option<User>> {
        self.one("friend_code", code)
    }

    /// The key a player's XUID was made from.
    pub fn public_key(&self, who: Xuid) -> Result<Option<Vec<u8>>> {
        self.conn.query_row("SELECT public_key FROM users WHERE xuid = ?1", [key(who)], |row| row.get(0)).optional()
    }

    pub fn users(&self) -> Result<u64> {
        self.conn.query_row("SELECT count(*) FROM users", [], |row| row.get::<_, i64>(0)).map(i64::cast_unsigned)
    }

    pub fn add_user(&mut self, user: &User, public_key: &[u8]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO users (xuid, public_key, friend_code, gamertag, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![key(user.xuid), public_key, user.friend_code, user.gamertag, now()],
        )?;
        tx.execute(
            "INSERT INTO user_keys (xuid, public_key, label, added_at) VALUES (?1, ?2, '', ?3)",
            params![key(user.xuid), public_key, now()],
        )?;
        tx.commit()
    }

    pub fn set_gamertag(&self, who: Xuid, gamertag: &str) -> Result<()> {
        self.conn.execute("UPDATE users SET gamertag = ?2 WHERE xuid = ?1", params![key(who), gamertag]).map(drop)
    }

    // ---- friends ----

    pub fn friends(&self, who: Xuid) -> Result<Vec<User>> {
        self.many("friends JOIN users ON users.xuid = friends.friend WHERE friends.xuid = ?1", who)
    }

    /// Without those of a player `who` has blocked.
    pub fn incoming(&self, who: Xuid) -> Result<Vec<User>> {
        self.many(
            "friend_requests r JOIN users ON users.xuid = r.sender WHERE r.recipient = ?1
             AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.xuid = r.recipient AND b.blocked = r.sender)",
            who,
        )
    }

    pub fn outgoing(&self, who: Xuid) -> Result<Vec<User>> {
        self.many("friend_requests r JOIN users ON users.xuid = r.recipient WHERE r.sender = ?1", who)
    }

    pub fn blocked(&self, who: Xuid) -> Result<Vec<User>> {
        self.many("blocks JOIN users ON users.xuid = blocks.blocked WHERE blocks.xuid = ?1", who)
    }

    pub fn are_friends(&self, a: Xuid, b: Xuid) -> Result<bool> {
        self.exists("friends", "xuid", "friend", a, b)
    }

    pub fn has_blocked(&self, who: Xuid, other: Xuid) -> Result<bool> {
        self.exists("blocks", "xuid", "blocked", who, other)
    }

    /// Whether either has blocked the other.
    pub fn apart(&self, a: Xuid, b: Xuid) -> Result<bool> {
        Ok(self.has_blocked(a, b)? || self.has_blocked(b, a)?)
    }

    pub fn has_request(&self, sender: Xuid, recipient: Xuid) -> Result<bool> {
        self.exists("friend_requests", "sender", "recipient", sender, recipient)
    }

    /// The caller has checked that they are not friends and that `from` has
    /// not blocked `to`.
    pub fn request(&mut self, from: Xuid, to: Xuid) -> Result<Requested> {
        if self.has_request(to, from)? {
            self.befriend(from, to)?;
            return Ok(Requested::Friends);
        }
        let new = self.conn.execute(
            "INSERT OR IGNORE INTO friend_requests (sender, recipient) VALUES (?1, ?2)",
            [key(from), key(to)],
        )? == 1;
        Ok(if new && !self.has_blocked(to, from)? { Requested::Sent } else { Requested::Silent })
    }

    pub fn befriend(&mut self, a: Xuid, b: Xuid) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM friend_requests WHERE (sender = ?1 AND recipient = ?2) OR (sender = ?2 AND recipient = ?1)",
            [key(a), key(b)],
        )?;
        tx.execute("INSERT OR IGNORE INTO friends (xuid, friend) VALUES (?1, ?2), (?2, ?1)", [key(a), key(b)])?;
        tx.commit()
    }

    pub fn decline(&self, who: Xuid, sender: Xuid) -> Result<bool> {
        self.conn
            .execute("DELETE FROM friend_requests WHERE sender = ?1 AND recipient = ?2", [key(sender), key(who)])
            .map(|rows| rows > 0)
    }

    /// Ends a friendship, or takes back `who`'s own request.
    pub fn unfriend(&mut self, who: Xuid, other: Xuid) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let rows = tx.execute(
            "DELETE FROM friends WHERE (xuid = ?1 AND friend = ?2) OR (xuid = ?2 AND friend = ?1)",
            [key(who), key(other)],
        )? + tx
            .execute("DELETE FROM friend_requests WHERE sender = ?1 AND recipient = ?2", [key(who), key(other)])?;
        tx.commit()?;
        Ok(rows > 0)
    }

    /// Returns whether they were friends or had asked.
    pub fn block(&mut self, who: Xuid, other: Xuid) -> Result<bool> {
        let known = self.unfriend(who, other)? | self.decline(who, other)?;
        self.conn.execute("INSERT OR IGNORE INTO blocks (xuid, blocked) VALUES (?1, ?2)", [key(who), key(other)])?;
        self.conn.execute("DELETE FROM messages WHERE recipient = ?1 AND sender = ?2", [key(who), key(other)])?;
        Ok(known)
    }

    pub fn unblock(&self, who: Xuid, other: Xuid) -> Result<bool> {
        self.conn
            .execute("DELETE FROM blocks WHERE xuid = ?1 AND blocked = ?2", [key(who), key(other)])
            .map(|rows| rows > 0)
    }

    // ---- parties ----

    pub fn party(&self, id: &str) -> Result<Option<Party>> {
        load_party(&self.conn, id)
    }

    pub fn party_of(&self, who: Xuid) -> Result<Option<Party>> {
        match membership(&self.conn, who)? {
            Some(id) => self.party(&id),
            None => Ok(None),
        }
    }

    /// Everyone in a party.
    pub fn party_members(&self) -> Result<Vec<Xuid>> {
        self.conn.prepare_cached("SELECT xuid FROM party_members")?.query_map([], |row| xuid(row, 0))?.collect()
    }

    pub fn create_party(&mut self, id: &str, leader: Xuid, open: bool) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO parties (id, leader, open, revision) VALUES (?1, ?2, ?3, 1)",
            params![id, key(leader), open],
        )?;
        tx.execute("INSERT INTO party_members (party, xuid) VALUES (?1, ?2)", params![id, key(leader)])?;
        tx.commit()
    }

    pub fn add_member(&mut self, id: &str, who: Xuid) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("INSERT INTO party_members (party, xuid) VALUES (?1, ?2)", params![id, key(who)])?;
        tx.execute("UPDATE parties SET revision = revision + 1 WHERE id = ?1", [id])?;
        tx.commit()
    }

    /// Takes a player out of his party. A leader's place goes to whoever has
    /// been there longest, and the session, which was the old leader's, goes.
    pub fn remove_member(&mut self, who: Xuid) -> Result<Option<Left>> {
        let tx = self.conn.transaction()?;
        let Some(id) = membership(&tx, who)? else { return Ok(None) };
        tx.execute("DELETE FROM party_members WHERE xuid = ?1", [key(who)])?;
        let next: Option<i64> = tx
            .query_row("SELECT xuid FROM party_members WHERE party = ?1 ORDER BY joined LIMIT 1", [&id], |row| {
                row.get(0)
            })
            .optional()?;
        match next {
            None => {
                tx.execute("DELETE FROM parties WHERE id = ?1", [&id])?;
            }
            Some(next) => {
                tx.execute("UPDATE parties SET revision = revision + 1 WHERE id = ?1", [&id])?;
                let led = tx.query_row("SELECT leader FROM parties WHERE id = ?1", [&id], |row| xuid(row, 0))?;
                if led == who {
                    set_leader(&tx, &id, next)?;
                }
            }
        }
        let rest = load_party(&tx, &id)?;
        tx.commit()?;
        Ok(Some(Left { id, rest }))
    }

    pub fn promote(&mut self, id: &str, who: Xuid) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE parties SET revision = revision + 1 WHERE id = ?1", [id])?;
        set_leader(&tx, id, key(who))?;
        tx.commit()
    }

    pub fn set_party_open(&self, id: &str, open: bool) -> Result<()> {
        self.conn
            .execute("UPDATE parties SET revision = revision + 1, open = ?2 WHERE id = ?1", params![id, open])
            .map(drop)
    }

    pub fn set_party_session(&self, id: &str, session: Option<&PartySession>) -> Result<()> {
        self.conn
            .execute(
                "UPDATE parties SET revision = revision + 1, title_id = ?2, network_version = ?3, find_game = ?4,
                 xsession_info = ?5 WHERE id = ?1",
                params![
                    id,
                    session.map(|s| s.title_id.0),
                    session.map(|s| s.network_version),
                    session.map(|s| s.kind == SessionKind::FindGame),
                    session.map(|s| s.xsession_info.0),
                ],
            )
            .map(drop)
    }
}

fn membership(conn: &Connection, who: Xuid) -> Result<Option<String>> {
    conn.prepare_cached("SELECT party FROM party_members WHERE xuid = ?1")?
        .query_row([key(who)], |row| row.get(0))
        .optional()
}

fn set_leader(conn: &Connection, id: &str, leader: i64) -> Result<()> {
    conn.execute(
        "UPDATE parties SET leader = ?2, title_id = NULL, network_version = NULL, find_game = NULL,
         xsession_info = NULL WHERE id = ?1",
        params![id, leader],
    )
    .map(drop)
}

fn load_party(conn: &Connection, id: &str) -> Result<Option<Party>> {
    let party = conn
        .prepare_cached(
            "SELECT leader, open, revision, title_id, network_version, find_game, xsession_info FROM parties
             WHERE id = ?1",
        )?
        .query_row([id], |row| {
            let session = match row.get::<_, Option<u32>>(3)? {
                None => None,
                Some(title) => Some(PartySession {
                    title_id: TitleId(title),
                    network_version: row.get(4)?,
                    kind: if row.get(5)? { SessionKind::FindGame } else { SessionKind::PrivateMatch },
                    xsession_info: SessionInfo(row.get::<_, [u8; SESSION_SIZE]>(6)?),
                }),
            };
            Ok(Party {
                id: id.to_owned(),
                leader: xuid(row, 0)?,
                open: row.get(1)?,
                revision: row.get(2)?,
                session,
                members: Vec::new(),
            })
        })
        .optional()?;
    let Some(mut party) = party else { return Ok(None) };
    party.members = conn
        .prepare_cached(&format!(
            "SELECT {USER} FROM party_members m JOIN users ON users.xuid = m.xuid WHERE m.party = ?1 ORDER BY m.joined"
        ))?
        .query_map([id], user)?
        .collect::<Result<_>>()?;
    Ok(Some(party))
}
