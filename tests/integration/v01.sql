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
