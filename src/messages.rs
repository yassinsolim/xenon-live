//! Short messages between friends, kept for a week. The server can read them:
//! `PROTOCOL.md` says so to whoever writes a client.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use rusqlite::{Result as DbResult, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ApiError, App,
    api::{Answer, Body, known},
    auth::Caller,
    db::{Db, USER, key, user},
    models::{Push, User, Xuid, check_text},
    now,
};

const TEXT_MAX: usize = 256;
const UNREAD_MAX: i64 = 50;
/// The messages kept after they were read.
const READ_MAX: u32 = 100;
const KEPT_S: i64 = 7 * 24 * 3600;

#[derive(Clone, Debug, Serialize)]
pub struct MessageView {
    pub id: String,
    pub from: User,
    pub text: String,
    pub sent_at: i64,
    pub read: bool,
}

impl Db {
    pub fn drop_old_messages(&self) -> DbResult<()> {
        self.conn.execute("DELETE FROM messages WHERE sent_at <= ?1", [now() - KEPT_S]).map(drop)
    }

    fn unread(&self, who: Xuid) -> DbResult<i64> {
        self.conn
            .prepare_cached("SELECT count(*) FROM messages WHERE recipient = ?1 AND read = 0 AND sent_at > ?2")?
            .query_row([key(who), now() - KEPT_S], |row| row.get(0))
    }

    fn add_message(&self, to: Xuid, message: &MessageView) -> DbResult<()> {
        self.conn
            .execute(
                "INSERT INTO messages (id, sender, recipient, text, sent_at, read) VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                params![message.id, key(message.from.xuid), key(to), message.text, message.sent_at],
            )
            .map(drop)
    }

    /// The newest first.
    fn messages(&self, who: Xuid) -> DbResult<Vec<MessageView>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {USER}, m.id, m.text, m.sent_at, m.read FROM messages m JOIN users ON users.xuid = m.sender
                 WHERE m.recipient = ?1 AND m.sent_at > ?2 ORDER BY m.seq DESC"
            ))?
            .query_map([key(who), now() - KEPT_S], |row| {
                Ok(MessageView {
                    from: user(row)?,
                    id: row.get(3)?,
                    text: row.get(4)?,
                    sent_at: row.get(5)?,
                    read: row.get(6)?,
                })
            })?
            .collect()
    }

    fn read_message(&self, who: Xuid, id: &str) -> DbResult<bool> {
        let read = self
            .conn
            .execute("UPDATE messages SET read = 1 WHERE recipient = ?1 AND id = ?2", params![key(who), id])?;
        self.conn.execute(
            "DELETE FROM messages WHERE recipient = ?1 AND read = 1 AND seq NOT IN
             (SELECT seq FROM messages WHERE recipient = ?1 AND read = 1 ORDER BY seq DESC LIMIT ?2)",
            params![key(who), READ_MAX],
        )?;
        Ok(read > 0)
    }

    fn delete_message(&self, who: Xuid, id: &str) -> DbResult<bool> {
        self.conn
            .execute("DELETE FROM messages WHERE recipient = ?1 AND id = ?2", params![key(who), id])
            .map(|rows| rows > 0)
    }
}

#[derive(Debug, Deserialize)]
pub struct MessageRequest {
    to: Xuid,
    text: String,
}

/// To a friend: a block ends the friendship, so whoever was blocked is told the
/// same as one who was only removed.
pub async fn send(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Body(request): Body<MessageRequest>,
) -> Answer<Value> {
    app.limits.message.take(who)?;
    check_text("text", &request.text, TEXT_MAX)?;
    if request.text.trim().is_empty() {
        return Err(ApiError::bad("bad_text", "text is empty"));
    }
    let mut core = app.core();
    if !core.db.are_friends(who, request.to)? {
        return Err(ApiError::forbidden("not_friends", "messages are for friends"));
    }
    if core.db.unread(request.to)? >= UNREAD_MAX {
        return Err(ApiError::conflict("inbox_full", "this player has 50 messages to read"));
    }
    let message = MessageView {
        id: hex::encode(crate::random::<16>()),
        from: known(&core, who)?,
        text: request.text,
        sent_at: now(),
        read: false,
    };
    core.db.add_message(request.to, &message)?;
    let answer = json!({ "id": message.id, "sent_at": message.sent_at });
    core.hub.send(request.to, &Push::Message { message });
    Ok(Json(answer))
}

#[derive(Serialize)]
pub struct Inbox {
    unread: usize,
    messages: Vec<MessageView>,
}

pub async fn inbox(State(app): State<Arc<App>>, Caller(who): Caller) -> Answer<Inbox> {
    let messages = app.core().db.messages(who)?;
    Ok(Json(Inbox { unread: messages.iter().filter(|message| !message.read).count(), messages }))
}

fn done(found: bool) -> Result<StatusCode, ApiError> {
    if found { Ok(StatusCode::NO_CONTENT) } else { Err(ApiError::not_found("no such message")) }
}

pub async fn read(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    done(app.core().db.read_message(who, &id)?)
}

pub async fn remove(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    done(app.core().db.delete_message(who, &id)?)
}
