//! `xenon-live --demo`: a server to look at, with made-up games and players. It
//! is in memory, answers nothing but reads, and nobody can sign in to it.

use std::{path::PathBuf, sync::Arc, time::Duration};

use axum::{
    extract::Request,
    http::{Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use rusqlite::params;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{
    ApiError, App, Config, Core,
    achievements::{UnlockRequest, unlock_one},
    db::key,
    limit::Rate,
    lobbies::LobbyRequest,
    models::{TitleId, Xuid, Zone},
    now,
    titles::{Title, Titles},
    ws::{Look, Scored},
};

const SHOWCASE: &str = include_str!("demo.json");
const DAY: i64 = 86_400;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Showcase {
    titles: Vec<Title>,
    players: Vec<Actor>,
    lobbies: Vec<Stage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Actor {
    gamertag: String,
    friend_code: String,
    motto: String,
    bio: String,
    avatar_id: u8,
    zone: Zone,
    online: bool,
    /// Days since the account was made.
    days: i64,
    played: Vec<Played>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Played {
    title_id: TitleId,
    hours_ago: i64,
    unlocked: Vec<u32>,
    scores: Vec<(String, i64)>,
}

#[derive(Deserialize)]
struct Stage {
    /// An index into the players.
    host: usize,
    #[serde(flatten)]
    lobby: LobbyRequest,
}

pub fn app() -> Result<Arc<App>, String> {
    let Showcase { titles, players, lobbies } = serde_json::from_str(SHOWCASE).map_err(|error| error.to_string())?;
    let app = App::new(Config {
        database: PathBuf::from(":memory:"),
        audience: "demo".into(),
        titles: Titles::of(titles)?,
        web: true,
        demo: true,
        // Its hosts never say anything again.
        lobby_ttl: Duration::from_secs(u32::MAX.into()),
        web_rate: Rate { burst: 600.0, per_minute: 600.0 },
        ..Config::default()
    })
    .map_err(|error| error.to_string())?;
    fill(&mut app.core(), &app.config.titles, &players, lobbies).map_err(|error| error.message)?;
    Ok(app)
}

fn fill(core: &mut Core, titles: &Titles, players: &[Actor], lobbies: Vec<Stage>) -> Result<(), ApiError> {
    let now = now();
    let mut scored = Vec::new();
    let mut xuids = Vec::new();
    for actor in players {
        let who = add_player(core, actor, now)?;
        xuids.push(who);
        for played in &actor.played {
            let title = played.title_id;
            let last = now - played.hours_ago * 3600;
            core.must_play(who, title)?;
            core.db.conn.execute(
                "UPDATE user_titles SET last_played_at = ?3 WHERE xuid = ?1 AND title_id = ?2",
                params![key(who), title.0, last],
            )?;
            // The last one of the list on the day it was last played, the others before.
            for (before, id) in played.unlocked.iter().rev().enumerate() {
                let at = last - before as i64 * (DAY + 5400);
                let request = UnlockRequest { title_id: title, id: *id, gamerscore: 0, unlocked_at: Some(at) };
                unlock_one(core, titles, who, &request, &mut Vec::new())?;
            }
            // Unlocking is playing, and moved it to now.
            core.db.conn.execute(
                "UPDATE user_titles SET last_played_at = ?3 WHERE xuid = ?1 AND title_id = ?2",
                params![key(who), title.0, last],
            )?;
            for (name, score) in &played.scores {
                let info = titles.get(title).and_then(|title| title.board(name));
                let mode = info.ok_or_else(|| ApiError::not_found(format!("no leaderboard {name}")))?.mode;
                let board = match core.db.board(title, name)? {
                    Some(board) => board,
                    None => core.db.add_board(title, name, mode)?,
                };
                core.db.set_score(board, who, mode.place(*score), last, None)?;
                scored.push(Scored { who, title, at: last });
            }
        }
    }
    scored.sort_by_key(|one| one.at);
    scored.into_iter().for_each(|one| core.hub.scored(one));
    for Stage { host, lobby } in lobbies {
        let host = *xuids.get(host).ok_or_else(|| ApiError::not_found("no such host"))?;
        core.lobbies.list(host, lobby)?;
    }
    Ok(())
}

fn add_player(core: &mut Core, actor: &Actor, now: i64) -> Result<Xuid, ApiError> {
    // Not a point on the curve, so there is no key that could sign in with it.
    let mut public_key = [0u8; 65];
    public_key[1..33].copy_from_slice(&Sha256::digest(actor.friend_code.as_bytes()));
    let tail = <[u8; 8]>::try_from(&public_key[1..9]).expect("eight bytes");
    let who = Xuid(Xuid::PREFIX | u64::from_be_bytes(tail) >> 16);
    core.db.conn.execute(
        "INSERT INTO users (xuid, public_key, friend_code, gamertag, motto, bio, avatar_id, zone, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            key(who),
            public_key,
            actor.friend_code,
            actor.gamertag,
            actor.motto,
            actor.bio,
            actor.avatar_id,
            actor.zone as u8,
            now - actor.days * DAY
        ],
    )?;
    core.hub.set_look(who, Look { avatar_id: actor.avatar_id, ..Look::default() });
    if actor.online {
        core.hub.pretend(who);
    }
    Ok(who)
}

pub async fn only_read(request: Request, next: Next) -> Response {
    if matches!(*request.method(), Method::GET | Method::HEAD) {
        next.run(request).await
    } else {
        ApiError::new(StatusCode::FORBIDDEN, "read_only", "this is a showcase: nothing can be changed").into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::normal_code;

    #[test]
    fn the_showcase_is_one_a_real_server_could_have() {
        let app = app().unwrap();
        let core = app.core();
        assert_eq!(core.db.users().unwrap(), 8);
        assert!(core.hub.online() > 0 && core.hub.online() < 8);
        assert!(core.lobbies.public().count() >= 4);
        assert!(core.hub.scorers().count() >= 6);
        for actor in serde_json::from_str::<Showcase>(SHOWCASE).unwrap().players {
            assert_eq!(normal_code(&actor.friend_code).as_deref(), Some(&*actor.friend_code));
            let user = core.db.user_by_code(&actor.friend_code).unwrap().unwrap();
            assert!(core.db.gamerscore(user.xuid).unwrap() > 0, "{}", actor.gamertag);
            assert!(crate::models::check_gamertag(&actor.gamertag).is_ok(), "{}", actor.gamertag);
        }
    }
}
