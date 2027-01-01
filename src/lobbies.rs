//! The directory of open lobbies. It is only in memory: a lobby is there for as
//! long as its host says so, and then nothing is left of it. What a host lists
//! is opaque to the server; `PROTOCOL.md` tells ports to keep addresses out of it.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};

use crate::{
    ApiError, App, Core,
    api::{Answer, Body, Params, known},
    auth::{self, Caller},
    models::{SessionInfo, TitleId, User, Xuid, check_text},
    titles::Titles,
};

/// The lobbies kept for all titles together, and the most one list has.
const LOBBIES_MAX: usize = 2000;
const LIST_MAX: usize = 50;
const PLAYERS_MAX: u8 = 64;
const JOIN_TOKEN_MAX: usize = 128;

#[derive(Clone, Debug)]
pub struct Lobby {
    id: String,
    code: String,
    pub host: Xuid,
    pub title_id: TitleId,
    network_version: u32,
    pub mode: String,
    pub map: String,
    region: String,
    pub label: String,
    pub players: u8,
    pub max_players: u8,
    pub joinable: bool,
    /// Not in any list: for those who have its code.
    private: bool,
    session: Option<SessionInfo>,
    join_token: Option<String>,
    heard: Instant,
}

impl Lobby {
    fn check(&self) -> Result<(), ApiError> {
        self.title_id.played()?;
        for (field, text, max) in
            [("mode", &self.mode, 32), ("map", &self.map, 64), ("region", &self.region, 16), ("label", &self.label, 64)]
        {
            check_text(field, text, max)?;
        }
        if !(1..=PLAYERS_MAX).contains(&self.max_players) || self.players > self.max_players {
            return Err(ApiError::bad("bad_lobby", "max_players is 1 to 64, and players at most that"));
        }
        match (&self.session, &self.join_token) {
            (Some(session), None) => session.check(),
            (None, Some(token)) if !token.is_empty() => check_text("join_token", token, JOIN_TOKEN_MAX),
            _ => Err(ApiError::bad("bad_lobby", "a lobby has either an xsession_info or a join_token")),
        }
    }
}

pub struct Lobbies {
    ttl: Duration,
    /// In the order they were opened, one for each host.
    open: Vec<Lobby>,
}

impl Lobbies {
    pub fn new(ttl: Duration) -> Self {
        Self { ttl, open: Vec::new() }
    }

    pub fn sweep(&mut self) {
        let ttl = self.ttl;
        self.open.retain(|lobby| lobby.heard.elapsed() < ttl);
    }

    pub fn close_of(&mut self, host: Xuid) {
        self.open.retain(|lobby| lobby.host != host);
    }

    fn live(&self) -> impl DoubleEndedIterator<Item = &Lobby> {
        self.open.iter().filter(|lobby| lobby.heard.elapsed() < self.ttl)
    }

    /// Those anyone may find, the newest first.
    pub fn public(&self) -> impl Iterator<Item = &Lobby> {
        self.live().rev().filter(|lobby| !lobby.private)
    }

    fn own(&mut self, id: &str, host: Xuid) -> Result<&mut Lobby, ApiError> {
        self.sweep();
        self.open.iter_mut().find(|lobby| lobby.id == id && lobby.host == host).ok_or_else(no_lobby)
    }
}

fn no_lobby() -> ApiError {
    ApiError::not_found("no such lobby, or it is closed")
}

#[derive(Serialize)]
pub struct LobbyView {
    lobby_id: String,
    lobby_code: String,
    host: User,
    host_avatar_id: u8,
    title_id: TitleId,
    title_name: Option<String>,
    network_version: u32,
    mode: String,
    map: String,
    region: String,
    label: String,
    players: u8,
    max_players: u8,
    joinable: bool,
    private: bool,
    xsession_info: Option<SessionInfo>,
    join_token: Option<String>,
    expires_in_s: u64,
}

fn view(core: &Core, titles: &Titles, lobby: &Lobby) -> Result<LobbyView, ApiError> {
    let lobby = lobby.clone();
    Ok(LobbyView {
        host: known(core, lobby.host)?,
        host_avatar_id: core.hub.look(lobby.host).avatar_id,
        title_name: titles.name(lobby.title_id),
        expires_in_s: core.lobbies.ttl.saturating_sub(lobby.heard.elapsed()).as_secs(),
        lobby_id: lobby.id,
        lobby_code: lobby.code,
        title_id: lobby.title_id,
        network_version: lobby.network_version,
        mode: lobby.mode,
        map: lobby.map,
        region: lobby.region,
        label: lobby.label,
        players: lobby.players,
        max_players: lobby.max_players,
        joinable: lobby.joinable,
        private: lobby.private,
        xsession_info: lobby.session,
        join_token: lobby.join_token,
    })
}

#[derive(Debug, Deserialize)]
pub struct LobbyRequest {
    title_id: TitleId,
    network_version: u32,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    map: String,
    #[serde(default)]
    region: String,
    #[serde(default)]
    label: String,
    players: u8,
    max_players: u8,
    #[serde(default = "yes")]
    joinable: bool,
    #[serde(default)]
    private: bool,
    xsession_info: Option<SessionInfo>,
    join_token: Option<String>,
}

fn yes() -> bool {
    true
}

impl Lobbies {
    /// A lobby as its host describes it, in place of the one they had.
    pub(crate) fn list(&mut self, host: Xuid, request: LobbyRequest) -> Result<&Lobby, ApiError> {
        self.sweep();
        let code = loop {
            let code = auth::random_code();
            if !self.open.iter().any(|lobby| lobby.code == code) {
                break code;
            }
        };
        let lobby = Lobby {
            id: hex::encode(crate::random::<16>()),
            code,
            host,
            title_id: request.title_id,
            network_version: request.network_version,
            mode: request.mode,
            map: request.map,
            region: request.region,
            label: request.label,
            players: request.players,
            max_players: request.max_players,
            joinable: request.joinable,
            private: request.private,
            session: request.xsession_info,
            join_token: request.join_token,
            heard: Instant::now(),
        };
        lobby.check()?;
        self.close_of(host);
        if self.open.len() >= LOBBIES_MAX {
            return Err(ApiError::busy());
        }
        self.open.push(lobby);
        Ok(&self.open[self.open.len() - 1])
    }
}

/// Lists the player's lobby, in place of the one they had.
pub async fn open(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Body(request): Body<LobbyRequest>,
) -> Answer<LobbyView> {
    let mut core = app.core();
    let lobby = core.lobbies.list(who, request)?.clone();
    view(&core, &app.config.titles, &lobby).map(Json)
}

/// All of it is optional: `{}` only says that the lobby is still there.
#[derive(Debug, Deserialize)]
pub struct LobbyPatch {
    mode: Option<String>,
    map: Option<String>,
    region: Option<String>,
    label: Option<String>,
    players: Option<u8>,
    max_players: Option<u8>,
    joinable: Option<bool>,
    private: Option<bool>,
    xsession_info: Option<SessionInfo>,
    join_token: Option<String>,
}

pub async fn update(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path(id): Path<String>,
    Body(patch): Body<LobbyPatch>,
) -> Answer<LobbyView> {
    fn set<T>(field: &mut T, new: Option<T>) {
        if let Some(new) = new {
            *field = new;
        }
    }
    let mut core = app.core();
    let kept = core.lobbies.own(&id, who)?;
    let mut lobby = kept.clone();
    set(&mut lobby.mode, patch.mode);
    set(&mut lobby.map, patch.map);
    set(&mut lobby.region, patch.region);
    set(&mut lobby.label, patch.label);
    set(&mut lobby.players, patch.players);
    set(&mut lobby.max_players, patch.max_players);
    set(&mut lobby.joinable, patch.joinable);
    set(&mut lobby.private, patch.private);
    // A new session of either kind takes the old one's place.
    if patch.xsession_info.is_some() || patch.join_token.is_some() {
        (lobby.session, lobby.join_token) = (patch.xsession_info, patch.join_token);
    }
    lobby.check()?;
    lobby.heard = Instant::now();
    *kept = lobby.clone();
    view(&core, &app.config.titles, &lobby).map(Json)
}

pub async fn close(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let mut core = app.core();
    core.lobbies.own(&id, who)?;
    core.lobbies.close_of(who);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
pub struct LobbyQuery {
    title_id: Option<TitleId>,
    network_version: Option<u32>,
    mode: Option<String>,
    region: Option<String>,
    joinable: Option<String>,
}

#[derive(Serialize)]
pub struct LobbyList {
    lobbies: Vec<LobbyView>,
}

pub async fn list(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Params(query): Params<LobbyQuery>,
) -> Answer<LobbyList> {
    let joinable = match query.joinable.as_deref() {
        None | Some("") => None,
        Some("1" | "true") => Some(true),
        Some("0" | "false") => Some(false),
        Some(_) => return Err(ApiError::bad("bad_request", "joinable is 1 or 0")),
    };
    let same = |asked: &Option<String>, is: &str| asked.as_ref().is_none_or(|asked| asked.eq_ignore_ascii_case(is));
    let core = app.core();
    let mut lobbies = Vec::new();
    for lobby in core.lobbies.public().filter(|lobby| {
        query.title_id.is_none_or(|title| title == lobby.title_id)
            && query.network_version.is_none_or(|version| version == lobby.network_version)
            && joinable.is_none_or(|joinable| joinable == lobby.joinable)
            && same(&query.mode, &lobby.mode)
            && same(&query.region, &lobby.region)
    }) {
        if core.db.apart(who, lobby.host)? {
            continue;
        }
        lobbies.push(view(&core, &app.config.titles, lobby)?);
        if lobbies.len() == LIST_MAX {
            break;
        }
    }
    Ok(Json(LobbyList { lobbies }))
}

pub async fn by_code(State(app): State<Arc<App>>, Caller(who): Caller, Path(typed): Path<String>) -> Answer<LobbyView> {
    let code = auth::normal_code(&typed)
        .ok_or_else(|| ApiError::bad("bad_code", "a lobby code is 8 letters and digits, as XXXX-YYYY"))?;
    let core = app.core();
    let lobby = core.lobbies.live().find(|lobby| lobby.code == code).ok_or_else(no_lobby)?;
    if core.db.apart(who, lobby.host)? {
        return Err(no_lobby());
    }
    view(&core, &app.config.titles, lobby).map(Json)
}
