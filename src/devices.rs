//! One player on several devices. No key ever leaves its device: a new one makes
//! its own, and a code from a device that is signed in links it to the account.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use rusqlite::{OptionalExtension, Result as DbResult, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ApiError, App,
    api::{Answer, Body, Client, Params, SignedIn, bad_signature, known, parse_key},
    auth::{self, Caller, Device},
    db::{Db, key, xuid},
    models::{Xuid, check_text},
    now,
};

const DEVICES_MAX: usize = 8;
const LABEL_MAX: usize = 32;

/// The pairing codes that are waiting for a device, one for each account.
pub struct Links {
    ttl: Duration,
    codes: HashMap<Xuid, (String, Instant)>,
}

impl Links {
    pub fn new(ttl: Duration) -> Self {
        Self { ttl, codes: HashMap::new() }
    }

    fn issue(&mut self, who: Xuid) -> String {
        self.sweep();
        loop {
            let code = auth::random_code();
            if self.owner(&code).is_none() {
                self.codes.insert(who, (code.clone(), Instant::now()));
                return code;
            }
        }
    }

    fn owner(&self, code: &str) -> Option<Xuid> {
        self.codes.iter().find(|(_, (kept, at))| kept == code && at.elapsed() < self.ttl).map(|(who, _)| *who)
    }

    pub fn sweep(&mut self) {
        let ttl = self.ttl;
        self.codes.retain(|_, (_, at)| at.elapsed() < ttl);
    }
}

struct Linked {
    key_id: i64,
    label: String,
    added_at: Option<i64>,
}

impl Db {
    /// Whose key this is, and its ID when it is not the one the account was made with.
    pub fn key_owner(&self, public_key: &[u8]) -> DbResult<Option<(Xuid, Option<i64>)>> {
        self.conn
            .prepare_cached(
                "SELECT k.xuid, k.key_id, k.public_key = users.public_key FROM user_keys k
                 JOIN users ON users.xuid = k.xuid WHERE k.public_key = ?1",
            )?
            .query_row([public_key], |row| {
                let first: bool = row.get(2)?;
                Ok((xuid(row, 0)?, if first { None } else { Some(row.get(1)?) }))
            })
            .optional()
    }

    /// The ID of a key that still signs in to an account: `linked`, or without
    /// it the one the account was made with.
    pub fn live_key(&self, who: Xuid, linked: Option<i64>) -> DbResult<Option<i64>> {
        self.conn
            .prepare_cached(
                "SELECT k.key_id FROM users JOIN user_keys k ON k.xuid = users.xuid
                 WHERE users.xuid = ?1 AND CASE WHEN ?2 IS NULL THEN k.public_key = users.public_key ELSE k.key_id = ?2 END",
            )?
            .query_row(params![key(who), linked], |row| row.get(0))
            .optional()
    }

    fn devices(&self, who: Xuid) -> DbResult<Vec<Linked>> {
        self.conn
            .prepare_cached("SELECT key_id, label, added_at FROM user_keys WHERE xuid = ?1 ORDER BY key_id")?
            .query_map([key(who)], |row| Ok(Linked { key_id: row.get(0)?, label: row.get(1)?, added_at: row.get(2)? }))?
            .collect()
    }

    fn add_device(&self, who: Xuid, public_key: &[u8], label: &str) -> DbResult<()> {
        self.conn
            .execute(
                "INSERT INTO user_keys (xuid, public_key, label, added_at) VALUES (?1, ?2, ?3, ?4)",
                params![key(who), public_key, label, now()],
            )
            .map(drop)
    }

    fn remove_device(&self, who: Xuid, key_id: i64) -> DbResult<()> {
        self.conn.execute("DELETE FROM user_keys WHERE xuid = ?1 AND key_id = ?2", [key(who), key_id]).map(drop)
    }
}

pub async fn link_code(State(app): State<Arc<App>>, Caller(who): Caller) -> Answer<Value> {
    let mut core = app.core();
    if core.db.devices(who)?.len() >= DEVICES_MAX {
        return Err(devices_full());
    }
    let code = core.links.issue(who);
    Ok(Json(json!({ "code": code, "expires_in_s": app.config.link_ttl.as_secs() })))
}

fn devices_full() -> ApiError {
    ApiError::conflict("devices_full", "an account has at most 8 devices")
}

#[derive(Debug, Deserialize)]
pub struct ClaimRequest {
    nonce: String,
    public_key: String,
    signature: String,
    code: String,
    device_label: String,
}

/// Links the key that signed this to the account whose code it brings, and
/// signs the device in.
pub async fn claim(
    State(app): State<Arc<App>>,
    Client(address): Client,
    Body(request): Body<ClaimRequest>,
) -> Answer<SignedIn> {
    // Also what keeps a code from being guessed: 40 bits, for five minutes.
    app.limits.auth.take(address)?;
    if !app.challenges().take(&request.nonce) {
        return Err(bad_signature());
    }
    let new = parse_key(&request.public_key)?;
    let bad_code = || ApiError::forbidden("bad_link_code", "the pairing code is wrong, used or expired");
    let code = auth::normal_code(&request.code).ok_or_else(bad_code)?;
    let message = auth::link_message(&app.config.audience, &request.nonce, new.xuid(), &code);
    if !new.verify(message.as_bytes(), &request.signature) {
        return Err(bad_signature());
    }
    check_text("device_label", &request.device_label, LABEL_MAX)?;
    if request.device_label.trim().is_empty() {
        return Err(ApiError::bad("bad_text", "device_label is empty"));
    }
    let mut core = app.core();
    let who = core.links.owner(&code).ok_or_else(bad_code)?;
    if core.db.key_owner(&new.bytes)?.is_some() {
        return Err(ApiError::conflict("key_in_use", "this key signs in to an account already: make a new one"));
    }
    if core.db.devices(who)?.len() >= DEVICES_MAX {
        return Err(devices_full());
    }
    core.db.add_device(who, &new.bytes, &request.device_label)?;
    core.links.codes.remove(&who);
    // Not Some(id) in every case: the account's first key may be coming back.
    let linked = core.db.key_owner(&new.bytes)?.and_then(|(_, linked)| linked);
    Ok(Json(SignedIn::new(&app, known(&core, who)?, linked, false)))
}

#[derive(Serialize)]
struct DeviceView {
    key_id: i64,
    /// Empty for the device the account was made on.
    label: String,
    /// Null for a key from before v0.2.
    added_at: Option<i64>,
    /// Whether this is the device that asks.
    current: bool,
}

#[derive(Serialize)]
pub struct DeviceList {
    devices: Vec<DeviceView>,
}

pub async fn list(State(app): State<Arc<App>>, device: Device) -> Answer<DeviceList> {
    let view = |linked: Linked| DeviceView {
        key_id: linked.key_id,
        label: linked.label,
        added_at: linked.added_at,
        current: linked.key_id == device.key,
    };
    let devices = app.core().db.devices(device.who)?.into_iter().map(view).collect();
    Ok(Json(DeviceList { devices }))
}

#[derive(Debug, Deserialize)]
pub struct RevokeQuery {
    confirm: Option<String>,
}

/// Takes a device off the account: its tokens end, and its connections.
pub async fn revoke(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path(key_id): Path<String>,
    Params(query): Params<RevokeQuery>,
) -> Result<StatusCode, ApiError> {
    let mut core = app.core();
    let devices = core.db.devices(who)?;
    let key_id = key_id.parse().ok().filter(|id| devices.iter().any(|device| device.key_id == *id));
    let key_id = key_id.ok_or_else(|| ApiError::not_found("no such device"))?;
    if devices.len() == 1 && query.confirm.as_deref() != Some("1") {
        return Err(ApiError::conflict(
            "last_device",
            "nobody could sign in to the account again; add ?confirm=1 if that is meant",
        ));
    }
    core.db.remove_device(who, key_id)?;
    core.hub.cut(who, key_id);
    // It may be the revoked device that made the code.
    core.links.codes.remove(&who);
    Ok(StatusCode::NO_CONTENT)
}
