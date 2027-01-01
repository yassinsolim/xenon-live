//! Leaderboards: as many as a title wants, each made by its first score. The
//! scores are the clients' word: the server cannot know how a match went.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, State},
};
use rusqlite::{OptionalExtension, Result as DbResult, Row, named_params, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    ApiError, App, Core,
    api::{Answer, Body, Params},
    auth::Caller,
    db::{Db, USER, key, user},
    models::{TitleId, User, Xuid, check_name},
    now,
    titles::Titles,
    ws::Scored,
};

/// 2^53 - 1: what a JSON number holds exactly in every client.
const SCORE_MAX: i64 = (1 << 53) - 1;
const STATS_MAX: usize = 512;
const PAGE_MAX: u32 = 100;
const PLAYERS_MAX: usize = 32;
/// The leaderboards of a title that has no manifest.
const BOARDS_MAX: i64 = 256;
/// The leaderboards one player is on.
const SCORES_MAX: i64 = 2048;

/// What a new score does to the one before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    BestHigh,
    /// For times: the lowest is first.
    BestLow,
    Replace,
    Increment,
}

impl Mode {
    /// Stored by its place in here.
    const ALL: [Self; 4] = [Self::BestHigh, Self::BestLow, Self::Replace, Self::Increment];

    /// A score as it is stored, so that the best is the least; and back.
    pub(crate) fn place(self, score: i64) -> i64 {
        if self == Self::BestLow { score } else { -score }
    }
}

#[derive(Clone, Copy)]
pub struct Board {
    id: i64,
    pub mode: Mode,
}

struct Score {
    place: i64,
    updated_at: i64,
}

#[derive(Serialize)]
pub struct Ranked {
    pub rank: i64,
    #[serde(flatten)]
    pub user: User,
    pub avatar_id: u8,
    pub score: i64,
    stats: Option<Value>,
    pub updated_at: i64,
}

/// A row before its rank is known.
struct Listed {
    user: User,
    place: i64,
    updated_at: i64,
    stats: Option<Value>,
}

fn listed(row: &Row) -> DbResult<Listed> {
    let stats: Option<String> = row.get(5)?;
    Ok(Listed {
        user: user(row)?,
        place: row.get(3)?,
        updated_at: row.get(4)?,
        stats: stats.and_then(|stats| serde_json::from_str(&stats).ok()),
    })
}

impl Db {
    pub fn board(&self, title: TitleId, name: &str) -> DbResult<Option<Board>> {
        self.conn
            .prepare_cached("SELECT board, mode FROM boards WHERE title_id = ?1 AND name = ?2")?
            .query_row(params![title.0, name], |row| {
                let mode = Mode::ALL.get(row.get::<_, u8>(1)? as usize).copied();
                Ok(Board { id: row.get(0)?, mode: mode.ok_or(rusqlite::Error::InvalidQuery)? })
            })
            .optional()
    }

    /// The names of a title's leaderboards.
    pub fn boards(&self, title: TitleId) -> DbResult<Vec<String>> {
        self.conn
            .prepare_cached("SELECT name FROM boards WHERE title_id = ?1 ORDER BY name")?
            .query_map([title.0], |row| row.get(0))?
            .collect()
    }

    pub(crate) fn add_board(&self, title: TitleId, name: &str, mode: Mode) -> DbResult<Board> {
        self.conn.execute(
            "INSERT INTO boards (title_id, name, mode) VALUES (?1, ?2, ?3)",
            params![title.0, name, mode as u8],
        )?;
        Ok(Board { id: self.conn.last_insert_rowid(), mode })
    }

    fn score(&self, board: Board, who: Xuid) -> DbResult<Option<Score>> {
        self.conn
            .prepare_cached("SELECT place, updated_at FROM scores WHERE board = ?1 AND xuid = ?2")?
            .query_row(params![board.id, key(who)], |row| Ok(Score { place: row.get(0)?, updated_at: row.get(1)? }))
            .optional()
    }

    pub(crate) fn set_score(
        &self,
        board: Board,
        who: Xuid,
        place: i64,
        updated_at: i64,
        stats: Option<&str>,
    ) -> DbResult<()> {
        self.conn
            .prepare_cached(
                "INSERT INTO scores (board, xuid, place, updated_at, stats) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT DO UPDATE SET place = ?3, updated_at = ?4, stats = ?5",
            )?
            .execute(params![board.id, key(who), place, updated_at, stats])
            .map(drop)
    }

    fn count(&self, sql: &str, value: i64) -> DbResult<i64> {
        self.conn.prepare_cached(sql)?.query_row([value], |row| row.get(0))
    }

    pub fn total(&self, board: Board) -> DbResult<i64> {
        self.count("SELECT count(*) FROM scores WHERE board = ?1", board.id)
    }

    /// Equal scores share the better rank.
    fn rank(&self, board: Board, place: i64) -> DbResult<i64> {
        self.conn
            .prepare_cached("SELECT 1 + count(*) FROM scores WHERE board = ?1 AND place < ?2")?
            .query_row([board.id, place], |row| row.get(0))
    }

    /// How many are listed before a score.
    fn before(&self, board: Board, who: Xuid, score: &Score) -> DbResult<i64> {
        self.conn
            .prepare_cached(
                "SELECT count(*) FROM scores WHERE board = ?1 AND (place, updated_at, xuid) < (?2, ?3, ?4)",
            )?
            .query_row(params![board.id, score.place, score.updated_at, key(who)], |row| row.get(0))
    }

    fn page(&self, board: Board, limit: u32, offset: i64) -> DbResult<Vec<Listed>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {USER}, s.place, s.updated_at, s.stats FROM scores s JOIN users ON users.xuid = s.xuid
                 WHERE s.board = :board ORDER BY s.place, s.updated_at, s.xuid LIMIT :limit OFFSET :offset"
            ))?
            .query_map(named_params! { ":board": board.id, ":limit": limit, ":offset": offset }, listed)?
            .collect()
    }

    fn friends_page(&self, board: Board, who: Xuid) -> DbResult<Vec<Listed>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {USER}, s.place, s.updated_at, s.stats
                 FROM (SELECT friend AS xuid FROM friends WHERE xuid = :who UNION SELECT :who) f
                 CROSS JOIN scores s ON s.board = :board AND s.xuid = f.xuid JOIN users ON users.xuid = f.xuid
                 ORDER BY s.place, s.updated_at, s.xuid"
            ))?
            .query_map(named_params! { ":board": board.id, ":who": key(who) }, listed)?
            .collect()
    }

    fn listing(&self, board: Board, who: Xuid) -> DbResult<Option<Listed>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {USER}, s.place, s.updated_at, s.stats FROM scores s JOIN users ON users.xuid = s.xuid
                 WHERE s.board = ?1 AND s.xuid = ?2"
            ))?
            .query_row(params![board.id, key(who)], listed)
            .optional()
    }
}

/// Gives each of a run of rows its rank; the first's is `rank`, and `offset`
/// rows are before it.
fn ranked(core: &Core, mode: Mode, rows: Vec<Listed>, mut rank: i64, offset: i64) -> Vec<Ranked> {
    let mut last = None;
    rows.into_iter()
        .zip(offset + 1..)
        .map(|(row, position)| {
            if last.is_some_and(|last| last != row.place) {
                rank = position;
            }
            last = Some(row.place);
            Ranked {
                rank,
                avatar_id: core.hub.look(row.user.xuid).avatar_id,
                user: row.user,
                score: mode.place(row.place),
                stats: row.stats,
                updated_at: row.updated_at,
            }
        })
        .collect()
}

pub fn global_page(core: &Core, board: Board, limit: u32, offset: i64) -> DbResult<Vec<Ranked>> {
    let rows = core.db.page(board, limit, offset)?;
    let first = match rows.first() {
        Some(row) => core.db.rank(board, row.place)?,
        None => 0,
    };
    Ok(ranked(core, board.mode, rows, first, offset))
}

// ---- requests ----

/// The path's title and board. A title whose manifest lists leaderboards has no others.
fn named(titles: &Titles, title: &str, board: &str) -> Result<(TitleId, Option<Mode>), ApiError> {
    let title_id = TitleId::from_path(title)?;
    check_name("a leaderboard's id", board)?;
    match titles.get(title_id).filter(|title| !title.leaderboards.is_empty()) {
        None => Ok((title_id, None)),
        Some(title) => match title.board(board) {
            Some(board) => Ok((title_id, Some(board.mode))),
            None => Err(ApiError::not_found("the title has no such leaderboard")),
        },
    }
}

#[derive(Debug, Deserialize)]
pub struct ScoreRequest {
    score: i64,
    stats: Option<Map<String, Value>>,
    mode: Option<Mode>,
}

#[derive(Serialize)]
pub struct Submitted {
    title_id: TitleId,
    board_id: String,
    mode: Mode,
    /// Whether the leaderboard changed.
    updated: bool,
    /// The score that stands.
    score: i64,
    rank: i64,
    total_entries: i64,
}

pub async fn submit(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path((title, board_id)): Path<(String, String)>,
    Body(request): Body<ScoreRequest>,
) -> Answer<Submitted> {
    let (title_id, fixed) = named(&app.config.titles, &title, &board_id)?;
    if !(-SCORE_MAX..=SCORE_MAX).contains(&request.score) {
        return Err(ApiError::bad("bad_score", "a score is within 2^53 - 1 of 0"));
    }
    let stats = request.stats.map(|stats| Value::Object(stats).to_string());
    if stats.as_ref().is_some_and(|stats| stats.len() > STATS_MAX) {
        return Err(ApiError::bad("bad_stats", "stats is a JSON object of at most 512 bytes"));
    }
    let mut core = app.core();
    let known = core.db.board(title_id, &board_id)?;
    let mode = known.map(|board| board.mode).or(fixed).or(request.mode).unwrap_or_default();
    if request.mode.is_some_and(|asked| asked != mode) {
        return Err(ApiError::conflict("mode_conflict", "the leaderboard has another mode"));
    }
    if known.is_none()
        && fixed.is_none()
        && core.db.count("SELECT count(*) FROM boards WHERE title_id = ?1", title_id.0.into())? >= BOARDS_MAX
    {
        return Err(ApiError::conflict("boards_full", "a title has at most 256 leaderboards"));
    }
    let before = match known {
        Some(board) => core.db.score(board, who)?,
        None => None,
    };
    if before.is_none() && core.db.count("SELECT count(*) FROM scores WHERE xuid = ?1", key(who))? >= SCORES_MAX {
        return Err(ApiError::conflict("scores_full", "you are on 2048 leaderboards: there is no room for another"));
    }
    core.must_play(who, title_id)?;
    let board = match known {
        Some(board) => board,
        None => core.db.add_board(title_id, &board_id, mode)?,
    };
    let old = before.map(|score| score.place);
    let score = match (mode, old) {
        (Mode::Increment, Some(old)) => (mode.place(old) + request.score).clamp(-SCORE_MAX, SCORE_MAX),
        _ => request.score,
    };
    let place = mode.place(score);
    let better = old.is_none_or(|old| place < old);
    let updated = better || matches!(mode, Mode::Replace | Mode::Increment);
    if updated {
        let at = now();
        core.db.set_score(board, who, place, at, stats.as_deref())?;
        core.hub.scored(Scored { who, title: title_id, at });
    }
    let stands = if updated { place } else { old.unwrap_or(place) };
    Ok(Json(Submitted {
        title_id,
        board_id,
        mode,
        updated,
        score: mode.place(stands),
        rank: core.db.rank(board, stands)?,
        total_entries: core.db.total(board)?,
    }))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    #[default]
    Global,
    /// The player and their friends, ranked among themselves.
    Friends,
    /// The page of the global list with the player in its middle.
    Around,
    /// The players `xuids` names, with their global ranks.
    Players,
}

#[derive(Debug, Deserialize)]
pub struct PageQuery {
    #[serde(default)]
    scope: Scope,
    limit: Option<u32>,
    #[serde(default)]
    offset: u32,
    xuids: Option<String>,
}

/// The players of `scope=players`, separated by commas.
fn asked(xuids: Option<&str>) -> Result<Vec<Xuid>, ApiError> {
    let xuids: Option<Vec<Xuid>> = xuids.unwrap_or_default().split(',').map(Xuid::parse).collect();
    xuids
        .filter(|xuids| xuids.len() <= PLAYERS_MAX)
        .ok_or_else(|| ApiError::bad("bad_batch", "xuids is 1 to 32 XUIDs separated by commas"))
}

#[derive(Serialize)]
pub struct BoardView {
    title_id: TitleId,
    title_name: Option<String>,
    board_id: String,
    mode: Mode,
    scope: Scope,
    total_entries: i64,
    my_rank: Option<i64>,
    entries: Vec<Ranked>,
}

impl BoardView {
    fn has(&self, who: Xuid) -> bool {
        self.entries.iter().any(|row| row.user.xuid == who)
    }
}

pub async fn read(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path((title, board_id)): Path<(String, String)>,
    Params(query): Params<PageQuery>,
) -> Answer<BoardView> {
    let titles = &app.config.titles;
    let (title_id, fixed) = named(titles, &title, &board_id)?;
    let limit = query.limit.unwrap_or(25).clamp(1, PAGE_MAX);
    let players = if query.scope == Scope::Players { asked(query.xuids.as_deref())? } else { Vec::new() };
    let mut view = BoardView {
        title_id,
        title_name: titles.name(title_id),
        board_id,
        mode: fixed.unwrap_or_default(),
        scope: query.scope,
        total_entries: 0,
        my_rank: None,
        entries: Vec::new(),
    };
    let core = app.core();
    // Nobody has a score yet: an empty list, not an error that every title would have to expect.
    let Some(board) = core.db.board(title_id, &view.board_id)? else { return Ok(Json(view)) };
    view.mode = board.mode;
    if query.scope == Scope::Friends {
        let mut rows = ranked(&core, board.mode, core.db.friends_page(board, who)?, 1, 0);
        view.total_entries = rows.len() as i64;
        view.my_rank = rows.iter().find(|row| row.user.xuid == who).map(|row| row.rank);
        rows.drain(..rows.len().min(query.offset as usize));
        rows.truncate(limit as usize);
        view.entries = rows;
        return Ok(Json(view));
    }
    let mine = core.db.score(board, who)?;
    view.total_entries = core.db.total(board)?;
    if let Some(mine) = &mine {
        view.my_rank = Some(core.db.rank(board, mine.place)?);
    }
    if query.scope == Scope::Players {
        for player in players {
            let Some(row) = core.db.listing(board, player)?.filter(|row| !view.has(row.user.xuid)) else { continue };
            if !core.db.apart(who, player)? {
                let rank = core.db.rank(board, row.place)?;
                view.entries.extend(ranked(&core, board.mode, vec![row], rank, 0));
            }
        }
        view.entries.sort_by_key(|row| row.rank);
        return Ok(Json(view));
    }
    let offset = match (query.scope, &mine) {
        (Scope::Around, None) => return Ok(Json(view)),
        (Scope::Around, Some(mine)) => (core.db.before(board, who, mine)? - i64::from(limit / 2)).max(0),
        _ => query.offset.into(),
    };
    for row in global_page(&core, board, limit, offset)? {
        // Left out, with the ranks of the others as they are.
        if !core.db.apart(who, row.user.xuid)? {
            view.entries.push(row);
        }
    }
    Ok(Json(view))
}
