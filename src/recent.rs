//! The players someone was in a game with, for them to find again. Only the
//! player who recorded a meeting sees it.

use std::sync::Arc;

use axum::{Json, extract::State, http::StatusCode};
use rusqlite::{Result as DbResult, params};
use serde::{Deserialize, Serialize};

use crate::{
    ApiError, App,
    api::{Answer, Body},
    auth::Caller,
    db::{Db, USER, key, user},
    models::{Player, TitleId, User, Xuid},
    now,
};

/// The players one request may name, and those kept.
const BATCH_MAX: usize = 32;
const KEPT: u32 = 50;

impl Db {
    /// Notes who `who` met. Those who are not players here are passed over.
    fn meet(&mut self, who: Xuid, met: &[Xuid], title: TitleId) -> DbResult<()> {
        let tx = self.conn.transaction()?;
        for other in met.iter().filter(|other| **other != who) {
            tx.execute(
                "INSERT INTO recent_players (xuid, met, title_id, met_at) SELECT ?1, xuid, ?3, ?4 FROM users WHERE xuid = ?2
                 ON CONFLICT DO UPDATE SET title_id = ?3, met_at = ?4",
                params![key(who), key(*other), title.0, now()],
            )?;
        }
        tx.execute(
            "DELETE FROM recent_players WHERE xuid = ?1 AND met NOT IN
             (SELECT met FROM recent_players WHERE xuid = ?1 ORDER BY met_at DESC, met LIMIT ?2)",
            params![key(who), KEPT],
        )?;
        tx.commit()
    }

    /// The last first, without those either has blocked.
    fn met(&self, who: Xuid) -> DbResult<Vec<(User, TitleId, i64)>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {USER}, r.title_id, r.met_at FROM recent_players r JOIN users ON users.xuid = r.met
                 WHERE r.xuid = ?1 AND NOT EXISTS (SELECT 1 FROM blocks b
                 WHERE (b.xuid = r.xuid AND b.blocked = r.met) OR (b.xuid = r.met AND b.blocked = r.xuid))
                 ORDER BY r.met_at DESC, r.met"
            ))?
            .query_map([key(who)], |row| Ok((user(row)?, TitleId(row.get(3)?), row.get(4)?)))?
            .collect()
    }
}

#[derive(Debug, Deserialize)]
pub struct MetRequest {
    title_id: TitleId,
    xuids: Vec<Xuid>,
}

pub async fn record(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Body(request): Body<MetRequest>,
) -> Result<StatusCode, ApiError> {
    let title = request.title_id.played()?;
    if request.xuids.is_empty() || request.xuids.len() > BATCH_MAX {
        return Err(ApiError::bad("bad_batch", "xuids is 1 to 32 players"));
    }
    app.core().db.meet(who, &request.xuids, title)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct Met {
    #[serde(flatten)]
    player: Player,
    gamerscore: i64,
    is_friend: bool,
    title_id: TitleId,
    title_name: Option<String>,
    met_at: i64,
}

#[derive(Serialize)]
pub struct MetList {
    players: Vec<Met>,
}

pub async fn list(State(app): State<Arc<App>>, Caller(who): Caller) -> Answer<MetList> {
    let core = app.core();
    let mut players = Vec::new();
    for (user, title_id, met_at) in core.db.met(who)? {
        let is_friend = core.db.are_friends(who, user.xuid)?;
        players.push(Met {
            gamerscore: core.db.gamerscore(user.xuid)?,
            player: if is_friend { core.hub.player(user) } else { core.hub.stranger(user) },
            is_friend,
            title_id,
            title_name: app.config.titles.name(title_id),
            met_at,
        });
    }
    Ok(Json(MetList { players }))
}
