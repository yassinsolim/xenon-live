//! Achievements of every title, and the gamerscore they add up to.
//!
//! What an achievement is worth is the title manifest's to say. Without one it
//! is the client's, within bounds that keep a made-up title from being worth more
//! than a game: more than is allowed is not refused but not counted either, so
//! that a player never loses the achievement itself.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use rusqlite::{OptionalExtension, Result as DbResult, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ApiError, App, Core,
    api::{Answer, Body, known},
    auth::Caller,
    db::{Db, key},
    models::{Push, TitleId, User, Xuid},
    now,
    profile::find,
    titles::{Title, Titles},
};

/// The achievements one request may unlock.
const BATCH_MAX: usize = 32;
/// Without a manifest: the most one achievement, one title and all such titles
/// of a player together are worth, and how many a title may have.
const DECLARED_MAX: i64 = 200;
const DECLARED_TITLE_MAX: i64 = 2000;
const DECLARED_ACCOUNT_MAX: i64 = 20_000;
const DECLARED_COUNT_MAX: i64 = 256;
/// The Xbox 360's first day: an earlier unlock is a clock that is not set.
const FIRST_DAY: i64 = 1_132_617_600;

/// An achievement as its own player is told of it.
#[derive(Clone, Debug, Serialize)]
pub struct Unlocked {
    pub title_id: TitleId,
    pub title_name: Option<String>,
    pub id: u16,
    pub name: Option<String>,
    pub description: Option<String>,
    pub gamerscore: i64,
    pub unlocked_at: i64,
    pub rarity_pct: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Earned {
    pub gamerscore: i64,
    pub unlocked_at: i64,
}

/// One player's achievements in one title, by ID.
pub type EarnedMap = BTreeMap<u16, Earned>;

impl Db {
    pub fn earned(&self, who: Xuid, title: TitleId) -> DbResult<EarnedMap> {
        self.conn
            .prepare_cached("SELECT id, gamerscore, unlocked_at FROM achievements WHERE xuid = ?1 AND title_id = ?2")?
            .query_map(params![key(who), title.0], |row| {
                Ok((row.get(0)?, Earned { gamerscore: row.get(1)?, unlocked_at: row.get(2)? }))
            })?
            .collect()
    }

    /// Of the titles others may know of, the last first.
    pub fn latest_achievements(&self, who: Xuid, limit: u32) -> DbResult<Vec<(TitleId, u16, Earned)>> {
        self.conn
            .prepare_cached(
                "SELECT title_id, id, gamerscore, unlocked_at FROM achievements JOIN user_titles USING (xuid, title_id)
                 WHERE xuid = ?1 AND last_played_at > 0 ORDER BY unlocked_at DESC, title_id, id LIMIT ?2",
            )?
            .query_map(params![key(who), limit], |row| {
                let earned = Earned { gamerscore: row.get(2)?, unlocked_at: row.get(3)? };
                Ok((TitleId(row.get(0)?), row.get(1)?, earned))
            })?
            .collect()
    }

    fn has_achievement(&self, who: Xuid, title: TitleId, id: u16) -> DbResult<bool> {
        self.conn
            .prepare_cached("SELECT 1 FROM achievements WHERE xuid = ?1 AND title_id = ?2 AND id = ?3")?
            .exists(params![key(who), title.0, id])
    }

    /// What clients declared for one player: in all titles, in this one, and how many in this one.
    fn declared(&self, who: Xuid, title: TitleId) -> DbResult<(i64, i64, i64)> {
        self.conn
            .prepare_cached(
                "SELECT coalesce(sum(gamerscore), 0), coalesce(sum(gamerscore) FILTER (WHERE title_id = ?2), 0),
                 count(*) FILTER (WHERE title_id = ?2) FROM achievements WHERE xuid = ?1 AND declared = 1",
            )?
            .query_row(params![key(who), title.0], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
    }

    fn add_achievement(&mut self, who: Xuid, title: TitleId, id: u16, earned: Earned, declared: bool) -> DbResult<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO achievements (xuid, title_id, id, gamerscore, declared, unlocked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![key(who), title.0, id, earned.gamerscore, declared, earned.unlocked_at],
        )?;
        tx.execute(
            "INSERT INTO achievement_stats (title_id, id, unlocks) VALUES (?1, ?2, 1)
             ON CONFLICT DO UPDATE SET unlocks = unlocks + 1",
            params![title.0, id],
        )?;
        tx.commit()
    }

    /// The share of a title's players who have an achievement, in percent.
    pub fn rarity(&self, title: TitleId, id: u16) -> DbResult<f64> {
        let unlocks: Option<i64> = self
            .conn
            .prepare_cached("SELECT unlocks FROM achievement_stats WHERE title_id = ?1 AND id = ?2")?
            .query_row(params![title.0, id], |row| row.get(0))
            .optional()?;
        // Whoever unlocks something has played the title, so there is a player for every unlock.
        let players = self.players(title)?.max(1);
        Ok((unlocks.unwrap_or(0) as f64 * 1000.0 / players as f64).round() / 10.0)
    }
}

// ---- unlocking ----

#[derive(Debug, Deserialize)]
pub struct UnlockRequest {
    pub(crate) title_id: TitleId,
    pub(crate) id: u32,
    /// Asked for only when the server has no manifest of the title.
    #[serde(default)]
    pub(crate) gamerscore: i64,
    /// When it happened, if that was before now: a client that was offline.
    pub(crate) unlocked_at: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum UnlockBody {
    Many(Vec<UnlockRequest>),
    One(UnlockRequest),
}

#[derive(Serialize)]
pub(crate) struct Outcome {
    title_id: TitleId,
    id: u32,
    already_unlocked: bool,
    /// The gamerscore this request added.
    awarded: i64,
    rarity_pct: f64,
}

pub(crate) fn unlock_one(
    core: &mut Core,
    titles: &Titles,
    who: Xuid,
    request: &UnlockRequest,
    fresh: &mut Vec<(TitleId, u16, Earned)>,
) -> Result<Outcome, ApiError> {
    let title = request.title_id.played()?;
    let id = u16::try_from(request.id)
        .map_err(|_| ApiError::bad("bad_achievement", "an achievement's id is at most 65535"))?;
    let already_unlocked = core.db.has_achievement(who, title, id)?;
    let mut awarded = 0;
    if !already_unlocked {
        let known = titles.get(title);
        awarded = match known {
            Some(known) => known.achievement(id).map(|a| i64::from(a.gamerscore)).ok_or_else(|| {
                ApiError::new(StatusCode::NOT_FOUND, "unknown_achievement", "the title has no such achievement")
            })?,
            None => {
                if !(0..=DECLARED_MAX).contains(&request.gamerscore) {
                    return Err(ApiError::bad("bad_achievement", "an achievement gives 0 to 200 G"));
                }
                let (account, in_title, count) = core.db.declared(who, title)?;
                if count >= DECLARED_COUNT_MAX {
                    return Err(ApiError::conflict("achievements_full", "a title has at most 256 achievements"));
                }
                request.gamerscore.min(DECLARED_TITLE_MAX - in_title).min(DECLARED_ACCOUNT_MAX - account).max(0)
            }
        };
        core.must_play(who, title)?;
        let now = now();
        let unlocked_at = request.unlocked_at.filter(|at| (FIRST_DAY..now).contains(at)).unwrap_or(now);
        let earned = Earned { gamerscore: awarded, unlocked_at };
        core.db.add_achievement(who, title, id, earned, known.is_none())?;
        fresh.push((title, id, earned));
    }
    let rarity_pct = core.db.rarity(title, id)?;
    Ok(Outcome { title_id: title, id: request.id, already_unlocked, awarded, rarity_pct })
}

/// One object, answered as one, or an array for a client that catches up: there
/// each achievement has its own outcome, and one that is refused does not keep
/// the others from being unlocked.
pub async fn unlock(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Body(request): Body<UnlockBody>,
) -> Answer<Value> {
    let titles = &app.config.titles;
    let mut core = app.core();
    let mut fresh = Vec::new();
    let mut answer = match request {
        UnlockBody::One(one) => json!(unlock_one(&mut core, titles, who, &one, &mut fresh)?),
        UnlockBody::Many(many) => {
            if many.is_empty() || many.len() > BATCH_MAX {
                return Err(ApiError::bad("bad_batch", "a batch is 1 to 32 achievements"));
            }
            let outcome = |one: &UnlockRequest| match unlock_one(&mut core, titles, who, one, &mut fresh) {
                Ok(outcome) => json!(outcome),
                Err(error) => json!({
                    "title_id": one.title_id, "id": one.id,
                    "error": { "code": error.code, "message": error.message },
                }),
            };
            json!({ "results": many.iter().map(outcome).collect::<Vec<_>>() })
        }
    };
    let gamerscore = core.db.gamerscore(who)?;
    answer["gamerscore"] = gamerscore.into();
    if !fresh.is_empty() {
        let unlocked = fresh
            .into_iter()
            .map(|(title, id, earned)| told(&core.db, titles, title, id, earned))
            .collect::<DbResult<_>>()?;
        core.hub.send(who, &Push::Achievement { unlocked, gamerscore });
    }
    Ok(Json(answer))
}

fn told(db: &Db, titles: &Titles, title: TitleId, id: u16, earned: Earned) -> DbResult<Unlocked> {
    let info = titles.get(title).and_then(|title| title.achievement(id));
    Ok(Unlocked {
        title_id: title,
        title_name: titles.name(title),
        id,
        name: info.map(|info| info.name.clone()),
        description: info.map(|info| info.description.clone()),
        gamerscore: earned.gamerscore,
        unlocked_at: earned.unlocked_at,
        rarity_pct: db.rarity(title, id)?,
    })
}

// ---- lists ----

/// An achievement as anyone may see it. Without a manifest nobody knows its
/// name; of a secret one it is kept from those who have not unlocked it.
#[derive(Debug, Serialize)]
pub struct Entry {
    pub id: u16,
    pub name: Option<String>,
    pub description: Option<String>,
    pub gamerscore: i64,
    pub secret: bool,
    pub rarity_pct: f64,
}

#[derive(Serialize)]
struct Theirs {
    #[serde(flatten)]
    entry: Entry,
    unlocked: bool,
    unlocked_at: Option<i64>,
}

#[derive(Serialize)]
pub struct TitleView {
    title_id: TitleId,
    title_name: Option<String>,
    /// Whether the server has the title's manifest. Without it the list is
    /// only of what was unlocked.
    registered: bool,
    /// How many have played it.
    players: i64,
    unlocked_count: usize,
    total_count: Option<usize>,
    gamerscore: i64,
    total_gamerscore: Option<i64>,
    achievements: Vec<Theirs>,
}

/// All achievements of a title that has a manifest, or those in `of` when it
/// has none, as `viewer` may see them.
pub fn entries(
    db: &Db,
    title_id: TitleId,
    title: Option<&Title>,
    of: &[&EarnedMap],
    viewer: Option<&EarnedMap>,
) -> DbResult<Vec<Entry>> {
    if let Some(title) = title {
        let entry = |info: &crate::titles::Achievement| {
            let shown = !info.secret || viewer.is_some_and(|viewer| viewer.contains_key(&info.id));
            Ok(Entry {
                id: info.id,
                name: shown.then(|| info.name.clone()),
                description: shown.then(|| info.description.clone()),
                gamerscore: info.gamerscore.into(),
                secret: info.secret,
                rarity_pct: db.rarity(title_id, info.id)?,
            })
        };
        return title.achievements.iter().map(entry).collect();
    }
    let mut worth = BTreeMap::new();
    for (id, earned) in of.iter().flat_map(|earned| earned.iter()) {
        let most: &mut i64 = worth.entry(*id).or_default();
        *most = earned.gamerscore.max(*most);
    }
    let entry = |(id, gamerscore)| {
        let rarity_pct = db.rarity(title_id, id)?;
        Ok(Entry { id, name: None, description: None, gamerscore, secret: false, rarity_pct })
    };
    worth.into_iter().map(entry).collect()
}

fn total(title: &Title) -> i64 {
    title.achievements.iter().map(|achievement| i64::from(achievement.gamerscore)).sum()
}

fn sum(earned: &EarnedMap) -> i64 {
    earned.values().map(|earned| earned.gamerscore).sum()
}

fn view(core: &Core, titles: &Titles, title_id: TitleId, of: &EarnedMap, viewer: &EarnedMap) -> DbResult<TitleView> {
    let title = titles.get(title_id);
    let achievements = entries(&core.db, title_id, title, &[of], Some(viewer))?
        .into_iter()
        .map(|entry| {
            let unlocked_at = of.get(&entry.id).map(|earned| earned.unlocked_at);
            Theirs { entry, unlocked: unlocked_at.is_some(), unlocked_at }
        })
        .collect();
    Ok(TitleView {
        title_id,
        title_name: titles.name(title_id),
        registered: title.is_some(),
        players: core.db.players(title_id)?,
        unlocked_count: of.len(),
        total_count: title.map(|title| title.achievements.len()),
        gamerscore: sum(of),
        total_gamerscore: title.map(total),
        achievements,
    })
}

pub async fn mine(State(app): State<Arc<App>>, Caller(who): Caller, Path(title): Path<String>) -> Answer<TitleView> {
    let title = TitleId::from_path(&title)?;
    let core = app.core();
    let earned = core.db.earned(who, title)?;
    Ok(Json(view(&core, &app.config.titles, title, &earned, &earned)?))
}

/// What `who` may see of another's: nothing, when that player blocked them.
fn earned_by(core: &Core, who: Xuid, other: Xuid, title: TitleId) -> DbResult<EarnedMap> {
    if core.db.has_blocked(other, who)? { Ok(EarnedMap::new()) } else { core.db.earned(other, title) }
}

pub async fn theirs(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path((typed, title)): Path<(String, String)>,
) -> Answer<TitleView> {
    let title = TitleId::from_path(&title)?;
    let core = app.core();
    let other = find(&core, &typed)?.xuid;
    let (of, viewer) = (earned_by(&core, who, other, title)?, core.db.earned(who, title)?);
    Ok(Json(view(&core, &app.config.titles, title, &of, &viewer)?))
}

#[derive(Serialize)]
struct Side {
    #[serde(flatten)]
    user: User,
    avatar_id: u8,
    unlocked_count: usize,
    gamerscore: i64,
}

#[derive(Serialize)]
struct Compared {
    #[serde(flatten)]
    entry: Entry,
    /// When each of the two unlocked it, or null.
    me: Option<i64>,
    other: Option<i64>,
}

#[derive(Serialize)]
pub struct Comparison {
    title_id: TitleId,
    title_name: Option<String>,
    total_count: Option<usize>,
    total_gamerscore: Option<i64>,
    me: Side,
    other: Side,
    achievements: Vec<Compared>,
}

pub async fn compare(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path((title_id, typed)): Path<(String, String)>,
) -> Answer<Comparison> {
    let title_id = TitleId::from_path(&title_id)?;
    let titles = &app.config.titles;
    let title = titles.get(title_id);
    let core = app.core();
    let (me, other) = (known(&core, who)?, find(&core, &typed)?);
    let (mine, others) = (core.db.earned(who, title_id)?, earned_by(&core, who, other.xuid, title_id)?);
    let achievements = entries(&core.db, title_id, title, &[&mine, &others], Some(&mine))?
        .into_iter()
        .map(|entry| {
            let at = |earned: &EarnedMap| earned.get(&entry.id).map(|earned| earned.unlocked_at);
            Compared { me: at(&mine), other: at(&others), entry }
        })
        .collect();
    let side = |user: User, earned: &EarnedMap| Side {
        avatar_id: core.hub.look(user.xuid).avatar_id,
        user,
        unlocked_count: earned.len(),
        gamerscore: sum(earned),
    };
    Ok(Json(Comparison {
        title_id,
        title_name: titles.name(title_id),
        total_count: title.map(|title| title.achievements.len()),
        total_gamerscore: title.map(total),
        me: side(me, &mine),
        other: side(other, &others),
        achievements,
    }))
}
