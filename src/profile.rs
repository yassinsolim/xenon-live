//! Gamer cards: what a player says about themselves, their gamerscore and the
//! games they played last.

use std::{collections::HashMap, sync::Arc};

use axum::{
    Json,
    extract::{Path, State},
};
use rusqlite::{OptionalExtension, Result as DbResult, Row, params};
use serde::{Deserialize, Serialize};

use crate::{
    ApiError, App, Core,
    api::{Answer, Body, by_code, known},
    auth::Caller,
    db::{Db, key, xuid},
    models::{Appearance, Player, TitleId, User, Xuid, Zone, check_gamertag, check_text},
    now,
    titles::Titles,
    ws::Look,
};

const MOTTO_MAX: usize = 64;
const BIO_MAX: usize = 256;
/// The games a card shows.
pub const RECENT_GAMES: usize = 16;
/// The titles kept for one player.
const TITLES_MAX: i64 = 512;

#[derive(Clone, Debug, Default)]
pub struct Profile {
    pub motto: String,
    pub bio: String,
    pub zone: Zone,
    /// None for a player from before v0.2.
    pub created_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RecentGame {
    pub title_id: TitleId,
    pub title_name: Option<String>,
    /// None when only ever played while appearing offline.
    pub last_played_at: Option<i64>,
    pub unlocked_count: i64,
    pub gamerscore: i64,
}

#[derive(Serialize)]
pub struct Card {
    #[serde(flatten)]
    player: Player,
    motto: String,
    bio: String,
    zone: Zone,
    created_at: Option<i64>,
    gamerscore: i64,
    recent_games: Vec<RecentGame>,
    is_friend: bool,
    /// On the player's own card only: to others, one who appears offline is offline.
    #[serde(skip_serializing_if = "Option::is_none")]
    appearance: Option<Appearance>,
}

#[derive(Debug, Deserialize)]
pub struct ProfilePatch {
    gamertag: Option<String>,
    motto: Option<String>,
    bio: Option<String>,
    avatar_id: Option<u8>,
    zone: Option<Zone>,
    appearance: Option<Appearance>,
}

fn stored<T: Copy>(row: &Row, column: usize, all: &[T]) -> DbResult<T> {
    let place: i64 = row.get(column)?;
    usize::try_from(place)
        .ok()
        .and_then(|place| all.get(place).copied())
        .ok_or(rusqlite::Error::IntegralValueOutOfRange(column, place))
}

impl Db {
    pub fn profile(&self, who: Xuid) -> DbResult<Profile> {
        self.conn.prepare_cached("SELECT motto, bio, zone, created_at FROM users WHERE xuid = ?1")?.query_row(
            [key(who)],
            |row| {
                Ok(Profile {
                    motto: row.get(0)?,
                    bio: row.get(1)?,
                    zone: stored(row, 2, &Zone::ALL)?,
                    created_at: row.get(3)?,
                })
            },
        )
    }

    fn set_profile(&self, who: Xuid, patch: &ProfilePatch) -> DbResult<()> {
        self.conn
            .execute(
                "UPDATE users SET gamertag = coalesce(?2, gamertag), motto = coalesce(?3, motto),
                 bio = coalesce(?4, bio), avatar_id = coalesce(?5, avatar_id), zone = coalesce(?6, zone),
                 appearance = coalesce(?7, appearance) WHERE xuid = ?1",
                params![
                    key(who),
                    patch.gamertag,
                    patch.motto,
                    patch.bio,
                    patch.avatar_id,
                    patch.zone.map(|zone| zone as u8),
                    patch.appearance.map(|appearance| appearance as u8),
                ],
            )
            .map(drop)
    }

    /// Of every player who has changed theirs, for the hub to know without asking.
    pub fn looks(&self) -> DbResult<HashMap<Xuid, Look>> {
        self.conn
            .prepare("SELECT xuid, avatar_id, appearance FROM users WHERE avatar_id <> 0 OR appearance <> 0")?
            .query_map([], |row| {
                let look = Look { avatar_id: row.get(1)?, appearance: stored(row, 2, &Appearance::ALL)? };
                Ok((xuid(row, 0)?, look))
            })?
            .collect()
    }

    pub fn gamerscore(&self, who: Xuid) -> DbResult<i64> {
        self.conn
            .prepare_cached("SELECT coalesce(sum(gamerscore), 0) FROM achievements WHERE xuid = ?1")?
            .query_row([key(who)], |row| row.get(0))
    }

    /// The last first. What was only played while appearing offline comes at the
    /// end, and only when `all` of it is asked for.
    pub fn recent_games(&self, who: Xuid, titles: &Titles, all: bool) -> DbResult<Vec<RecentGame>> {
        self.conn
            .prepare_cached(
                "SELECT t.title_id, t.last_played_at,
                 (SELECT count(*) FROM achievements a WHERE a.xuid = t.xuid AND a.title_id = t.title_id),
                 (SELECT coalesce(sum(gamerscore), 0) FROM achievements a WHERE a.xuid = t.xuid AND a.title_id = t.title_id)
                 FROM user_titles t WHERE t.xuid = ?1 AND (?2 OR t.last_played_at > 0)
                 ORDER BY t.last_played_at DESC, t.title_id LIMIT ?3",
            )?
            .query_map(params![key(who), all, RECENT_GAMES as i64], |row| {
                let title_id = TitleId(row.get(0)?);
                Ok(RecentGame {
                    title_id,
                    title_name: titles.name(title_id),
                    last_played_at: Some(row.get(1)?).filter(|at| *at > 0),
                    unlocked_count: row.get(2)?,
                    gamerscore: row.get(3)?,
                })
            })?
            .collect()
    }

    /// Notes that a player is in a title, and when unless `hidden`. False when
    /// it is new to them and they have too many already.
    fn played(&mut self, who: Xuid, title: TitleId, hidden: bool) -> DbResult<bool> {
        let at = if hidden { 0 } else { now() };
        let again = self
            .conn
            .prepare_cached(
                "UPDATE user_titles SET last_played_at = max(last_played_at, ?3) WHERE xuid = ?1 AND title_id = ?2",
            )?
            .execute(params![key(who), title.0, at])?;
        if again > 0 {
            return Ok(true);
        }
        let kept: i64 =
            self.conn.query_row("SELECT count(*) FROM user_titles WHERE xuid = ?1", [key(who)], |row| row.get(0))?;
        if kept >= TITLES_MAX {
            return Ok(false);
        }
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO user_titles (xuid, title_id, last_played_at) VALUES (?1, ?2, ?3)",
            params![key(who), title.0, at],
        )?;
        tx.execute(
            "INSERT INTO titles (title_id, players) VALUES (?1, 1) ON CONFLICT DO UPDATE SET players = players + 1",
            [title.0],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// How many have played a title.
    pub fn players(&self, title: TitleId) -> DbResult<i64> {
        self.conn
            .prepare_cached("SELECT players FROM titles WHERE title_id = ?1")?
            .query_row([title.0], |row| row.get(0))
            .optional()
            .map(Option::unwrap_or_default)
    }
}

impl Core {
    pub fn played(&mut self, who: Xuid, title: TitleId) -> DbResult<bool> {
        let hidden = self.hub.hides(who);
        if title.0 == 0 { Ok(false) } else { self.db.played(who, title, hidden) }
    }

    /// For what is only stored together with the title it is of.
    pub fn must_play(&mut self, who: Xuid, title: TitleId) -> Result<(), ApiError> {
        if self.played(who, title)? {
            Ok(())
        } else {
            Err(ApiError::conflict("titles_full", "you have played 512 titles: there is no room for another"))
        }
    }
}

/// The player named in a path: an XUID in hexadecimal, as every answer has it,
/// or in decimal, as some titles print it, or a friend code. All XUIDs begin
/// with 0009, so none of these can be taken for another.
pub fn find(core: &Core, typed: &str) -> Result<User, ApiError> {
    let decimal = || typed.parse().ok().filter(|_| typed.len() == 16).map(Xuid);
    match Xuid::parse(typed).or_else(decimal) {
        Some(xuid) => known(core, xuid),
        None => by_code(core, typed),
    }
}

fn own(core: &Core, titles: &Titles, who: Xuid) -> Result<Card, ApiError> {
    let Profile { motto, bio, zone, created_at } = core.db.profile(who)?;
    Ok(Card {
        player: core.hub.player(known(core, who)?),
        motto,
        bio,
        zone,
        created_at,
        gamerscore: core.db.gamerscore(who)?,
        recent_games: core.db.recent_games(who, titles, true)?,
        is_friend: false,
        appearance: Some(core.hub.look(who).appearance),
    })
}

pub async fn mine(State(app): State<Arc<App>>, Caller(who): Caller) -> Answer<Card> {
    own(&app.core(), &app.config.titles, who).map(Json)
}

pub async fn change(State(app): State<Arc<App>>, Caller(who): Caller, Body(patch): Body<ProfilePatch>) -> Answer<Card> {
    if let Some(gamertag) = &patch.gamertag {
        check_gamertag(gamertag)?;
    }
    check_text("motto", patch.motto.as_deref().unwrap_or_default(), MOTTO_MAX)?;
    check_text("bio", patch.bio.as_deref().unwrap_or_default(), BIO_MAX)?;
    let mut core = app.core();
    core.db.set_profile(who, &patch)?;
    let before = core.hub.look(who);
    let look = Look {
        avatar_id: patch.avatar_id.unwrap_or(before.avatar_id),
        appearance: patch.appearance.unwrap_or(before.appearance),
    };
    if look != before {
        core.hub.set_look(who, look);
    }
    if look != before || patch.gamertag.is_some() {
        core.announce(who)?;
    }
    own(&core, &app.config.titles, who).map(Json)
}

/// Anyone's card. Presence is for friends; a player who was blocked by this one
/// gets what a player who never did anything would show.
pub async fn card(State(app): State<Arc<App>>, Caller(who): Caller, Path(typed): Path<String>) -> Answer<Card> {
    let core = app.core();
    let titles = &app.config.titles;
    let user = find(&core, &typed)?;
    let other = user.xuid;
    if other == who {
        return own(&core, titles, who).map(Json);
    }
    if core.db.has_blocked(other, who)? {
        return Ok(Json(Card {
            player: core.hub.stranger(user),
            motto: String::new(),
            bio: String::new(),
            zone: Zone::default(),
            created_at: None,
            gamerscore: 0,
            recent_games: Vec::new(),
            is_friend: false,
            appearance: None,
        }));
    }
    let is_friend = core.db.are_friends(who, other)?;
    let Profile { motto, bio, zone, created_at } = core.db.profile(other)?;
    Ok(Json(Card {
        player: if is_friend { core.hub.player(user) } else { core.hub.stranger(user) },
        motto,
        bio,
        zone,
        created_at,
        gamerscore: core.db.gamerscore(other)?,
        recent_games: core.db.recent_games(other, titles, false)?,
        is_friend,
        appearance: None,
    }))
}
