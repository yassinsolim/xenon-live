//! Saves that follow a player from device to device. They are encrypted before
//! they come here, with a key that never does: all the server knows is their
//! size, and that they arrived whole.

use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    Json,
    extract::{FromRequest, Path, Request, State},
    http::StatusCode,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::{OptionalExtension, Result as DbResult, Row, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::time::timeout;

use crate::{
    ApiError, App,
    api::{Answer, Body},
    auth::Caller,
    db::{Db, key},
    models::{TitleId, Xuid, check_name, fixed_hex},
    now,
    titles::Titles,
};

const SAVE_MAX: usize = 2 << 20;
const USER_MAX: i64 = 16 << 20;
const SLOTS_MAX: i64 = 32;
/// A save in base64, with room for the rest of the request.
pub const BODY_MAX: usize = SAVE_MAX.div_ceil(3) * 4 + 4096;
/// The saves received at the same time, and how long one may take.
pub const UPLOADS: usize = 8;
const UPLOAD_TIME: Duration = Duration::from_secs(60);

#[derive(Debug, Serialize)]
pub struct SaveView {
    title_id: TitleId,
    title_name: Option<String>,
    slot: String,
    version: i64,
    size: i64,
    updated_at: i64,
    nonce: String,
    sha256: String,
}

struct Save<'a> {
    version: i64,
    nonce: &'a [u8],
    sha256: &'a [u8],
    data: &'a [u8],
}

/// What a player and everyone keep, without the slot that is asked about.
struct Usage {
    slots: i64,
    size: i64,
    everyone: i64,
}

const VIEW: &str = "title_id, slot, version, size, updated_at, nonce, sha256";

fn view(row: &Row, titles: &Titles) -> DbResult<SaveView> {
    let title_id = TitleId(row.get(0)?);
    Ok(SaveView {
        title_id,
        title_name: titles.name(title_id),
        slot: row.get(1)?,
        version: row.get(2)?,
        size: row.get(3)?,
        updated_at: row.get(4)?,
        nonce: hex::encode(row.get::<_, Vec<u8>>(5)?),
        sha256: hex::encode(row.get::<_, Vec<u8>>(6)?),
    })
}

impl Db {
    fn saves(&self, who: Xuid, titles: &Titles) -> DbResult<Vec<SaveView>> {
        self.conn
            .prepare_cached(&format!("SELECT {VIEW} FROM saves WHERE xuid = ?1 ORDER BY title_id, slot"))?
            .query_map([key(who)], |row| view(row, titles))?
            .collect()
    }

    fn save(&self, who: Xuid, title: TitleId, slot: &str, titles: &Titles) -> DbResult<Option<(SaveView, Vec<u8>)>> {
        self.conn
            .prepare_cached(&format!("SELECT {VIEW}, data FROM saves WHERE xuid = ?1 AND title_id = ?2 AND slot = ?3"))?
            .query_row(params![key(who), title.0, slot], |row| Ok((view(row, titles)?, row.get(7)?)))
            .optional()
    }

    fn save_version(&self, who: Xuid, title: TitleId, slot: &str) -> DbResult<Option<(i64, i64)>> {
        self.conn
            .prepare_cached("SELECT version, size FROM saves WHERE xuid = ?1 AND title_id = ?2 AND slot = ?3")?
            .query_row(params![key(who), title.0, slot], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
    }

    fn save_usage(&self, who: Xuid, replaced: Option<i64>) -> DbResult<Usage> {
        let (slots, size): (i64, i64) = self
            .conn
            .prepare_cached("SELECT count(*), coalesce(sum(size), 0) FROM saves WHERE xuid = ?1")?
            .query_row([key(who)], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let everyone: i64 =
            self.conn.prepare_cached("SELECT coalesce(sum(size), 0) FROM saves")?.query_row([], |row| row.get(0))?;
        let old = replaced.unwrap_or(0);
        Ok(Usage { slots: slots - i64::from(replaced.is_some()), size: size - old, everyone: everyone - old })
    }

    fn set_save(&self, who: Xuid, title: TitleId, slot: &str, save: &Save) -> DbResult<()> {
        self.conn
            .execute(
                "INSERT INTO saves (xuid, title_id, slot, version, size, updated_at, nonce, sha256, data)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) ON CONFLICT DO UPDATE SET version = ?4, size = ?5,
                 updated_at = ?6, nonce = ?7, sha256 = ?8, data = ?9",
                params![
                    key(who),
                    title.0,
                    slot,
                    save.version,
                    save.data.len() as i64,
                    now(),
                    save.nonce,
                    save.sha256,
                    save.data
                ],
            )
            .map(drop)
    }

    fn delete_save(&self, who: Xuid, title: TitleId, slot: &str) -> DbResult<bool> {
        self.conn
            .execute(
                "DELETE FROM saves WHERE xuid = ?1 AND title_id = ?2 AND slot = ?3",
                params![key(who), title.0, slot],
            )
            .map(|rows| rows > 0)
    }
}

fn enabled(app: &App) -> Result<(), ApiError> {
    if app.config.saves { Ok(()) } else { Err(ApiError::forbidden("saves_disabled", "this server keeps no saves")) }
}

fn named(title: &str, slot: &str) -> Result<TitleId, ApiError> {
    check_name("a slot", slot)?;
    TitleId::from_path(title)
}

fn no_save() -> ApiError {
    ApiError::not_found("no such save")
}

#[derive(Serialize)]
pub struct SaveList {
    /// What the saves take, and may.
    used: i64,
    quota: i64,
    max_slots: i64,
    saves: Vec<SaveView>,
}

pub async fn list(State(app): State<Arc<App>>, Caller(who): Caller) -> Answer<SaveList> {
    enabled(&app)?;
    let saves = app.core().db.saves(who, &app.config.titles)?;
    Ok(Json(SaveList { used: saves.iter().map(|save| save.size).sum(), quota: USER_MAX, max_slots: SLOTS_MAX, saves }))
}

#[derive(Debug, Deserialize)]
struct SaveRequest {
    /// The ciphertext in base64.
    data: String,
    nonce: String,
    /// Of the ciphertext.
    sha256: String,
    /// The version this one was made from, 0 when there was none. Without it
    /// whatever is there is replaced.
    if_version: Option<i64>,
}

/// Greater than `before`, and than that of a save that was deleted: a device
/// that still knows the old one must not take this for it.
fn next_version(before: Option<i64>) -> i64 {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64);
    ms.max(before.unwrap_or(0) + 1)
}

pub async fn store(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path((title, slot)): Path<(String, String)>,
    request: Request,
) -> Answer<SaveView> {
    enabled(&app)?;
    let title = named(&title, &slot)?;
    app.limits.save.take(who)?;
    // Before the body is read, which is what takes the memory.
    let _permit = app.uploads.try_acquire().map_err(|_| ApiError::busy())?;
    let received = timeout(UPLOAD_TIME, Body::<SaveRequest>::from_request(request, &app)).await;
    let slow = |_| ApiError::new(StatusCode::REQUEST_TIMEOUT, "too_slow", "the save took over a minute to arrive");
    let Body(request) = received.map_err(slow)?.map_err(|error| match error.status {
        StatusCode::PAYLOAD_TOO_LARGE => too_large(),
        _ => error,
    })?;
    let data = STANDARD.decode(&request.data).map_err(|_| ApiError::bad("bad_save", "data is not base64"))?;
    drop(request.data);
    if data.is_empty() {
        return Err(ApiError::bad("bad_save", "data is empty"));
    }
    if data.len() > SAVE_MAX {
        return Err(too_large());
    }
    let nonce = hex::decode(&request.nonce).ok().filter(|nonce| (12..=24).contains(&nonce.len()));
    let nonce = nonce.ok_or_else(|| ApiError::bad("bad_save", "nonce is 12 to 24 bytes in hexadecimal"))?;
    let sha256: [u8; 32] = Sha256::digest(&data).into();
    if fixed_hex(&request.sha256) != Some(sha256) {
        return Err(ApiError::bad("bad_hash", "sha256 is not that of data"));
    }
    let mut core = app.core();
    let before = core.db.save_version(who, title, &slot)?;
    if request.if_version.is_some_and(|known| known != before.map_or(0, |(version, _)| version)) {
        return Err(ApiError::conflict("version_conflict", "another device has stored this save since"));
    }
    let size = data.len() as i64;
    let usage = core.db.save_usage(who, before.map(|(_, size)| size))?;
    if usage.slots >= SLOTS_MAX || usage.size + size > USER_MAX {
        return Err(ApiError::conflict("saves_full", "a player has at most 32 saves and 16 MiB of them"));
    }
    if usage.everyone + size > app.config.saves_total {
        return Err(ApiError::new(StatusCode::INSUFFICIENT_STORAGE, "storage_full", "the server has no more room"));
    }
    core.must_play(who, title)?;
    let version = next_version(before.map(|(version, _)| version));
    core.db.set_save(who, title, &slot, &Save { version, nonce: &nonce, sha256: &sha256, data: &data })?;
    Ok(Json(SaveView {
        title_id: title,
        title_name: app.config.titles.name(title),
        slot,
        version,
        size,
        updated_at: now(),
        nonce: hex::encode(nonce),
        sha256: hex::encode(sha256),
    }))
}

fn too_large() -> ApiError {
    ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "save_too_large", "a save is at most 2 MiB")
}

#[derive(Serialize)]
pub struct Fetched {
    #[serde(flatten)]
    save: SaveView,
    data: String,
}

pub async fn fetch(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path((title, slot)): Path<(String, String)>,
) -> Answer<Fetched> {
    enabled(&app)?;
    let title = named(&title, &slot)?;
    app.limits.save.take(who)?;
    let found = app.core().db.save(who, title, &slot, &app.config.titles)?;
    let (save, data) = found.ok_or_else(no_save)?;
    Ok(Json(Fetched { save, data: STANDARD.encode(data) }))
}

pub async fn remove(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path((title, slot)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    enabled(&app)?;
    let title = named(&title, &slot)?;
    if app.core().db.delete_save(who, title, &slot)? { Ok(StatusCode::NO_CONTENT) } else { Err(no_save()) }
}
