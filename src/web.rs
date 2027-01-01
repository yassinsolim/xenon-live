//! The web pages of a server that has `XENON_LIVE_PUBLIC_WEB=1`: its status,
//! gamer cards, comparisons and games. They are written here and load nothing
//! from elsewhere.
//!
//! They show what any signed-in stranger could see and no more: no presence, no
//! session of a lobby, and no friend code of a player who is only listed. Only
//! the showcase (`demo.rs`), whose players are made up, links to all of them.
//! All links are relative, so that they also work below a path such as `/social/`.

use std::{
    fmt::{self, Display, Formatter, Write},
    sync::Arc,
};

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderName, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use rusqlite::{Result as DbResult, params};
use serde::Deserialize;

use crate::{
    ApiError, App, Core,
    achievements::{Earned, EarnedMap, Entry, entries},
    api::{Client, Params, by_code},
    auth,
    db::{Db, key},
    leaderboards::global_page,
    lobbies::Lobby,
    models::{TitleId, User, Xuid, Zone},
    now,
    titles::Titles,
};

const STYLE: &str = include_str!("web/style.css");
const SCRIPT: &str = include_str!("web/app.js");
/// Everything is the server's own; nothing may be put into a page from outside.
const POLICY: &str = "default-src 'none'; style-src 'self'; script-src 'self'; connect-src 'self'; img-src 'self'; \
                      form-action 'self'; base-uri 'none'; frame-ancestors 'none'";
const LOBBIES_SHOWN: usize = 20;
const GAMES_SHOWN: u32 = 24;
const UNLOCKS_SHOWN: u32 = 50;
const TOP: u32 = 25;
const PLAYERS_SHOWN: usize = 12;

pub fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/", get(home))
        .route("/u", get(lookup))
        .route("/u/{friend_code}", get(card))
        .route("/compare", get(compare))
        .route("/games/{title_id}", get(game))
        .route("/style.css", get(|| async { asset("text/css; charset=utf-8", STYLE) }))
        .route("/app.js", get(|| async { asset("text/javascript; charset=utf-8", SCRIPT) }))
}

fn asset(kind: &'static str, text: &'static str) -> impl IntoResponse {
    let headers = [(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "public, max-age=3600"), NOSNIFF];
    (headers, text)
}

const NOSNIFF: (HeaderName, &str) = (header::X_CONTENT_TYPE_OPTIONS, "nosniff");

// ---- writing HTML ----

/// Text from a player or a manifest, as it may stand in HTML.
struct Esc<'a>(&'a str);

impl Display for Esc<'_> {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        for c in self.0.chars() {
            match c {
                '&' => f.write_str("&amp;")?,
                '<' => f.write_str("&lt;")?,
                '>' => f.write_str("&gt;")?,
                '"' => f.write_str("&quot;")?,
                '\'' => f.write_str("&#39;")?,
                _ => f.write_char(c)?,
            }
        }
        Ok(())
    }
}

/// A day in UTC.
struct Day(i64);

impl Display for Day {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        // Howard Hinnant's civil_from_days, for days after 1970.
        let z = self.0.div_euclid(86_400) + 719_468;
        let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
        let year = yoe + era * 400 + i64::from(month <= 2);
        write!(f, "<time>{year:04}-{month:02}-{day:02}</time>")
    }
}

/// A picture made from an avatar's number: a mirrored pattern in its own color.
struct Gamerpic(u8);

impl Display for Gamerpic {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        let mut bits = (u32::from(self.0) + 1).wrapping_mul(0x9E37_79B1);
        let hue = u32::from(self.0) * 137 % 360;
        write!(
            f,
            r##"<svg class="pic" viewBox="0 0 7 7" role="img" aria-label="Gamerpic {}" shape-rendering="crispEdges"><rect width="7" height="7" fill="hsl({hue} 45% 16%)"/>"##,
            self.0
        )?;
        bits ^= bits >> 15;
        for y in 1..6 {
            for x in 1..4 {
                bits = bits.rotate_left(1);
                if bits & 1 == 1 {
                    let light = 45 + 8 * x;
                    for x in [x, 6 - x] {
                        write!(f, r##"<rect x="{x}" y="{y}" width="1" height="1" fill="hsl({hue} 70% {light}%)"/>"##)?;
                    }
                }
            }
        }
        f.write_str("</svg>")
    }
}

/// A game's picture, made from its name: nobody else's artwork is on the server.
struct Tile<'a>(TitleId, &'a str);

impl Display for Tile<'_> {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        let hue = self.0.0.wrapping_mul(0x9E37_79B1) % 360;
        let initials: String = self
            .1
            .split_whitespace()
            .filter_map(|word| word.chars().next())
            .take(2)
            .flat_map(char::to_uppercase)
            .collect();
        write!(
            f,
            r##"<svg class="tile" viewBox="0 0 40 40" aria-hidden="true"><rect width="40" height="40" fill="hsl({hue} 55% 24%)"/><path d="M0 40 40 8v32z" fill="hsl({hue} 60% 34%)"/><text x="20" y="26" text-anchor="middle">{}</text></svg>"##,
            Esc(&initials)
        )
    }
}

/// A player's name, which leads to their card only in the showcase: a friend
/// code is for its owner to give away.
fn tag(app: &App, root: &str, user: &User) -> String {
    let name = Esc(&user.gamertag);
    if app.config.demo { format!("<a href=\"{root}u/{}\">{name}</a>", user.friend_code) } else { name.to_string() }
}

fn title_name(titles: &Titles, title: TitleId) -> String {
    titles.name(title).unwrap_or_else(|| format!("Title {}", title.to_string().to_uppercase()))
}

/// A whole page. `root` is the way from it to the first one.
fn page(status: StatusCode, root: &str, title: &str, body: &str) -> Response {
    let html = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex">
<title>{title} - Xenon Live</title>
<link rel="stylesheet" href="{root}style.css">
<script src="{root}app.js" defer></script>
</head>
<body>
<header><a class="brand" href="{root}"><span class="orb"></span>Xenon Live</a>
<nav class="blades"><a href="{root}#lobbies">Lobbies</a> <a href="{root}#players">Players</a> <a href="{root}#games">Games</a></nav>
<form action="{root}u"><label for="code">Friend code</label>
<input id="code" name="code" placeholder="XXXX-YYYY" maxlength="12" autocomplete="off" spellcheck="false" required>
<button>Find</button></form></header>
<main>
{body}</main>
<footer>A self-hosted server, not affiliated with Microsoft or Xbox.</footer>
</body>
</html>
"#,
        title = Esc(title)
    );
    let headers = [
        (header::CONTENT_SECURITY_POLICY, POLICY),
        (header::CACHE_CONTROL, "no-cache"),
        (header::REFERRER_POLICY, "no-referrer"),
        NOSNIFF,
    ];
    (status, headers, Html(html)).into_response()
}

/// A refusal, as a page.
struct Failed {
    error: ApiError,
    root: &'static str,
}

impl IntoResponse for Failed {
    fn into_response(self) -> Response {
        let ApiError { status, message, .. } = &self.error;
        let body = format!("<section class=\"panel\"><h1>{}</h1><p>{}</p></section>\n", status.as_u16(), Esc(message));
        page(*status, self.root, status.canonical_reason().unwrap_or("Error"), &body)
    }
}

/// Runs what makes a page, with its refusals made pages too.
fn shown(root: &'static str, make: impl FnOnce() -> Result<(String, String), ApiError>) -> Result<Response, Failed> {
    match make() {
        Ok((title, body)) => Ok(page(StatusCode::OK, root, &title, &body)),
        Err(error) => Err(Failed { error, root }),
    }
}

// ---- what is only asked for here ----

impl Db {
    /// The titles most players have played.
    fn top_titles(&self, limit: u32) -> DbResult<Vec<(TitleId, i64)>> {
        self.conn
            .prepare_cached("SELECT title_id, players FROM titles ORDER BY players DESC, title_id LIMIT ?1")?
            .query_map([limit], |row| Ok((TitleId(row.get(0)?), row.get(1)?)))?
            .collect()
    }

    /// The achievements of a title without a manifest that most have unlocked.
    fn top_achievements(&self, title: TitleId, limit: u32) -> DbResult<EarnedMap> {
        self.conn
            .prepare_cached("SELECT id FROM achievement_stats WHERE title_id = ?1 ORDER BY unlocks DESC, id LIMIT ?2")?
            .query_map(params![title.0, limit], |row| Ok((row.get(0)?, Earned { gamerscore: 0, unlocked_at: 0 })))?
            .collect()
    }

    fn unlocked(&self, who: Xuid) -> DbResult<i64> {
        self.conn
            .prepare_cached("SELECT count(*) FROM achievements WHERE xuid = ?1")?
            .query_row([key(who)], |row| row.get(0))
    }
}

// ---- the pages ----

async fn home(State(app): State<Arc<App>>, Client(address): Client) -> Result<Response, Failed> {
    shown("./", || {
        app.limits.web.take(address)?;
        let titles = &app.config.titles;
        let core = app.core();
        let lobbies: Vec<&Lobby> = core.lobbies.public().collect();
        let mut body = String::new();
        if app.config.demo {
            body +=
                "<p class=\"note\">A showcase: these games and players are made up, and nothing can be changed.</p>\n";
        }
        let _ = write!(
            body,
            r#"<section class="hero"><h1>Server status</h1>
<dl class="stats"><div><dt>Status</dt><dd class="good">Up</dd></div><div><dt>Online now</dt><dd id="online">{}</dd></div>
<div><dt>Players</dt><dd>{}</dd></div><div><dt>Open lobbies</dt><dd>{}</dd></div></dl></section>
"#,
            core.hub.online(),
            core.db.users()?,
            lobbies.len()
        );
        body += "<section class=\"panel\" id=\"lobbies\"><h2>Open lobbies</h2>\n";
        body += &lobby_table(&core, titles, "", &lobbies)?;
        body += "</section>\n<section class=\"panel\" id=\"players\"><h2>Recent players</h2>\n";
        body += &recent_players(&app, &core)?;
        body += "</section>\n<section class=\"panel\" id=\"games\"><h2>Games</h2>\n";

        let mut games = core.db.top_titles(GAMES_SHOWN)?;
        for title in titles.all() {
            if !games.iter().any(|(id, _)| *id == title.title_id) {
                games.push((title.title_id, core.db.players(title.title_id)?));
            }
        }
        if games.is_empty() {
            body += "<p class=\"none\">Nobody has played anything yet.</p>\n";
        } else {
            body += "<ul class=\"games\">\n";
            for (id, players) in games {
                let name = title_name(titles, id);
                let s = if players == 1 { "" } else { "s" };
                let _ = writeln!(
                    body,
                    "<li><a href=\"games/{id}\">{}<span><b>{}</b><small>{players} player{s}</small></span></a></li>",
                    Tile(id, &name),
                    Esc(&name)
                );
            }
            body += "</ul>\n";
        }
        body += "</section>\n";
        Ok(("Status".into(), body))
    })
}

/// Who a leaderboard took a score of since the server started.
fn recent_players(app: &App, core: &Core) -> Result<String, ApiError> {
    let mut list = String::new();
    for one in core.hub.scorers().take(PLAYERS_SHOWN) {
        let Some(user) = core.db.user(one.who)? else { continue };
        let _ = writeln!(
            list,
            "<li>{}<span><b>{}</b><small>{} G &middot; <a href=\"games/{}\">{}</a> &middot; {}</small></span></li>",
            Gamerpic(core.hub.look(one.who).avatar_id),
            tag(app, "", &user),
            core.db.gamerscore(one.who)?,
            one.title,
            Esc(&title_name(&app.config.titles, one.title)),
            Day(one.at)
        );
    }
    Ok(if list.is_empty() {
        "<p class=\"none\">Nobody has set a score since the server started.</p>\n".into()
    } else {
        format!("<ul class=\"players\">\n{list}</ul>\n")
    })
}

fn lobby_table(core: &Core, titles: &Titles, root: &str, lobbies: &[&Lobby]) -> Result<String, ApiError> {
    if lobbies.is_empty() {
        return Ok("<p class=\"none\">No lobby is open right now.</p>\n".into());
    }
    let mut table = String::from(
        "<div class=\"wide\"><table><thead><tr><th>Lobby</th><th>Game</th><th>Mode</th><th>Map</th><th>Players</th></tr></thead><tbody>\n",
    );
    for lobby in lobbies.iter().take(LOBBIES_SHOWN) {
        let host = core.db.user(lobby.host)?.map(|host| host.gamertag).unwrap_or_default();
        let label = if lobby.label.is_empty() { &host } else { &lobby.label };
        let _ = writeln!(
            table,
            "<tr><td><b>{}</b><small>{}</small></td><td><a href=\"{root}games/{}\">{}</a></td><td>{}</td><td>{}</td><td class=\"seats\">{}/{}{}<progress max=\"{max}\" value=\"{now}\"></progress></td></tr>",
            Esc(label),
            Esc(&host),
            lobby.title_id,
            Esc(&title_name(titles, lobby.title_id)),
            Esc(&lobby.mode),
            Esc(&lobby.map),
            lobby.players,
            lobby.max_players,
            if lobby.joinable { "" } else { " (closed)" },
            max = lobby.max_players,
            now = lobby.players,
        );
    }
    table += "</tbody></table></div>\n";
    if lobbies.len() > LOBBIES_SHOWN {
        let _ = writeln!(table, "<p class=\"none\">and {} more</p>", lobbies.len() - LOBBIES_SHOWN);
    }
    Ok(table)
}

#[derive(Deserialize)]
struct CodeQuery {
    #[serde(default)]
    code: String,
}

/// Where the form leads: to the card of the code that was typed.
async fn lookup(Client(address): Client, State(app): State<Arc<App>>, Params(query): Params<CodeQuery>) -> Response {
    let to_card = || {
        app.limits.web.take(address)?;
        auth::normal_code(&query.code)
            .ok_or_else(|| ApiError::bad("bad_code", "A friend code is 8 letters and digits, as XXXX-YYYY."))
    };
    match to_card() {
        Ok(code) => (StatusCode::SEE_OTHER, [(header::LOCATION, format!("u/{code}"))]).into_response(),
        Err(error) => Failed { error, root: "./" }.into_response(),
    }
}

async fn card(
    State(app): State<Arc<App>>,
    Client(address): Client,
    Path(code): Path<String>,
) -> Result<Response, Failed> {
    shown("../", || {
        app.limits.web.take(address)?;
        let titles = &app.config.titles;
        let core = app.core();
        let user = by_code(&core, &code)?;
        let profile = core.db.profile(user.xuid)?;
        let (zone, zone_name) = zone(profile.zone);
        let latest = core.db.latest_achievements(user.xuid, UNLOCKS_SHOWN)?;
        let mut body = format!(
            r#"<section class="card {zone}"><h1>{}</h1>
<div class="face">{}<dl><div><dt>Gamerscore</dt><dd class="score">{}<span class="g">G</span></dd></div>
<div><dt>Zone</dt><dd class="zone">{zone_name}</dd></div><div><dt>Achievements</dt><dd>{}</dd></div>
<div><dt>Friend code</dt><dd><code id="friend-code">{}</code></dd></div></dl></div>
<p class="motto">{}</p>
"#,
            Esc(&user.gamertag),
            Gamerpic(core.hub.look(user.xuid).avatar_id),
            core.db.gamerscore(user.xuid)?,
            core.db.unlocked(user.xuid)?,
            user.friend_code,
            Esc(&profile.motto)
        );
        if let Some((title, id, earned)) = latest.first() {
            let info = titles.get(*title).and_then(|title| title.achievement(*id)).filter(|info| !info.secret);
            let name = info.map_or_else(|| title_name(titles, *title), |info| info.name.clone());
            let _ = writeln!(
                body,
                "<p class=\"unlocked\"><span class=\"orb\"></span><span>Latest achievement<br><b>{} G - {}</b></span></p>",
                earned.gamerscore,
                Esc(&name)
            );
        }
        body += "</section>\n";
        body += &compare_form(&app, &core, &user)?;
        if !profile.bio.is_empty() || profile.created_at.is_some() {
            body += "<section class=\"panel\"><h2>About</h2>\n";
            if !profile.bio.is_empty() {
                let _ = writeln!(body, "<p>{}</p>", Esc(&profile.bio));
            }
            if let Some(at) = profile.created_at {
                let _ = writeln!(body, "<p class=\"none\">Here since {}</p>", Day(at));
            }
            body += "</section>\n";
        }

        body += "<section class=\"panel\"><h2>Recent games</h2>\n";
        let games = core.db.recent_games(user.xuid, titles, false)?;
        if games.is_empty() {
            body += "<p class=\"none\">No games yet.</p>\n";
        } else {
            body += "<ul class=\"games\">\n";
            for game in games {
                let id = game.title_id;
                let count = game.unlocked_count;
                let name = title_name(titles, id);
                let all = titles.get(id).map(|title| title.achievements.len());
                let _ = write!(
                    body,
                    "<li><a href=\"../games/{id}\">{}<span><b>{}</b><small>{} &middot; {} G</small>",
                    Tile(id, &name),
                    Esc(&name),
                    Day(game.last_played_at.unwrap_or_else(now)),
                    game.gamerscore
                );
                let _ = match all {
                    Some(all) => write!(
                        body,
                        "<small>{count} of {all} unlocked</small><progress max=\"{all}\" value=\"{count}\"></progress>"
                    ),
                    None => write!(body, "<small>{count} unlocked</small>"),
                };
                body += "</span></a></li>\n";
            }
            body += "</ul>\n";
        }

        body += "</section>\n<section class=\"panel\"><h2>Latest achievements</h2>\n";
        if latest.is_empty() {
            body += "<p class=\"none\">No achievements yet.</p>\n";
        } else {
            body += "<ul class=\"achievements\">\n";
            for (title, id, earned) in latest {
                let info = titles.get(title).and_then(|title| title.achievement(id));
                let entry = Entry {
                    id,
                    name: info.filter(|info| !info.secret).map(|info| info.name.clone()),
                    description: info.filter(|info| !info.secret).map(|info| info.description.clone()),
                    gamerscore: earned.gamerscore,
                    secret: info.is_some_and(|info| info.secret),
                    rarity_pct: core.db.rarity(title, id)?,
                };
                let about = format!("{} &middot; {}", Esc(&title_name(titles, title)), Day(earned.unlocked_at));
                body += &achievement(&entry, Some(&about), true);
            }
            body += "</ul>\n";
        }
        body += "</section>\n";
        Ok((user.gamertag, body))
    })
}

fn zone(zone: Zone) -> (&'static str, &'static str) {
    match zone {
        Zone::Recreation => ("recreation", "Recreation"),
        Zone::Pro => ("pro", "Pro"),
        Zone::Underground => ("underground", "Underground"),
        Zone::Family => ("family", "Family"),
    }
}

fn compare_form(app: &App, core: &Core, user: &User) -> Result<String, ApiError> {
    let code = &user.friend_code;
    let mut form = format!(
        r#"<section class="panel"><h2>Compare achievements</h2>
<form action="../compare"><input type="hidden" name="a" value="{code}"><label for="other">With friend code</label>
<input id="other" name="b" placeholder="XXXX-YYYY" maxlength="12" autocomplete="off" spellcheck="false" required>
<button>Compare</button></form>
"#
    );
    if app.config.demo {
        form += "<p class=\"with\">";
        for one in core.hub.scorers().filter(|one| one.who != user.xuid) {
            if let Some(other) = core.db.user(one.who)? {
                let _ = write!(
                    form,
                    "<a href=\"../compare?a={code}&amp;b={}\">{}</a> ",
                    other.friend_code,
                    Esc(&other.gamertag)
                );
            }
        }
        form += "</p>\n";
    }
    Ok(form + "</section>\n")
}

#[derive(Deserialize)]
struct Pair {
    #[serde(default)]
    a: String,
    #[serde(default)]
    b: String,
}

/// Two players, by the friend codes of both, in the games both have played.
async fn compare(
    State(app): State<Arc<App>>,
    Client(address): Client,
    Params(pair): Params<Pair>,
) -> Result<Response, Failed> {
    shown("./", || {
        app.limits.web.take(address)?;
        let titles = &app.config.titles;
        let core = app.core();
        let (a, b) = (by_code(&core, &pair.a)?, by_code(&core, &pair.b)?);
        if a.xuid == b.xuid {
            return Err(ApiError::bad("same_player", "Comparing takes two players."));
        }
        let mut body = String::from("<section class=\"versus\">");
        for user in [&a, &b] {
            let _ = write!(
                body,
                "<a class=\"side {}\" href=\"u/{}\">{}<b>{}</b><span class=\"score\">{}<span class=\"g\">G</span></span></a>",
                zone(core.db.profile(user.xuid)?.zone).0,
                user.friend_code,
                Gamerpic(core.hub.look(user.xuid).avatar_id),
                Esc(&user.gamertag),
                core.db.gamerscore(user.xuid)?
            );
        }
        body += "</section>\n";

        let theirs = core.db.recent_games(b.xuid, titles, false)?;
        let mut common = core.db.recent_games(a.xuid, titles, false)?;
        common.retain(|game| theirs.iter().any(|other| other.title_id == game.title_id));
        if common.is_empty() {
            body +=
                "<section class=\"panel\"><p class=\"none\">They have not played the same game yet.</p></section>\n";
        }
        for game in common {
            let id = game.title_id;
            let (left, right) = (core.db.earned(a.xuid, id)?, core.db.earned(b.xuid, id)?);
            let name = title_name(titles, id);
            let sum = |earned: &EarnedMap| earned.values().map(|earned| earned.gamerscore).sum::<i64>();
            let _ = writeln!(
                body,
                "<section class=\"panel\"><h2><a href=\"games/{id}\">{}</a></h2>\n<div class=\"wide\"><table class=\"compare\"><thead><tr><th>Achievement</th><th>{}<small>{} G</small></th><th>{}<small>{} G</small></th></tr></thead><tbody>",
                Esc(&name),
                Esc(&a.gamertag),
                sum(&left),
                Esc(&b.gamertag),
                sum(&right)
            );
            for entry in entries(&core.db, id, titles.get(id), &[&left, &right], None)? {
                let _ = write!(
                    body,
                    "<tr><td><b>{}</b><small>{} G &middot; {:.1}% of players</small></td>",
                    Esc(&entry_name(&entry)),
                    entry.gamerscore,
                    entry.rarity_pct
                );
                for earned in [&left, &right] {
                    let _ = match earned.get(&entry.id) {
                        Some(earned) => write!(body, "<td class=\"good\">{}</td>", Day(earned.unlocked_at)),
                        None => write!(body, "<td class=\"none\">Locked</td>"),
                    };
                }
                body += "</tr>\n";
            }
            body += "</tbody></table></div></section>\n";
        }
        Ok((format!("{} and {}", a.gamertag, b.gamertag), body))
    })
}

fn entry_name(entry: &Entry) -> String {
    match &entry.name {
        Some(name) => name.clone(),
        None if entry.secret => "Secret achievement".into(),
        None => format!("Achievement {}", entry.id),
    }
}

/// `about` is HTML already.
fn achievement(entry: &Entry, about: Option<&str>, worth: bool) -> String {
    let mut item = format!("<li><div><b>{}</b>", Esc(&entry_name(entry)));
    if let Some(description) = entry.description.as_deref().filter(|description| !description.is_empty()) {
        let _ = write!(item, "<p>{}</p>", Esc(description));
    }
    if let Some(about) = about {
        let _ = write!(item, "<small>{about}</small>");
    }
    let rarity = entry.rarity_pct;
    let _ = write!(
        item,
        "</div><div class=\"rarity\"><meter min=\"0\" max=\"100\" value=\"{rarity}\"></meter><small>{rarity:.1}% of players</small></div>"
    );
    if worth {
        let _ = write!(item, "<p class=\"worth\">{}<span class=\"g\">G</span></p>", entry.gamerscore);
    }
    item + "</li>\n"
}

#[derive(Deserialize)]
struct GameQuery {
    board: Option<String>,
}

async fn game(
    State(app): State<Arc<App>>,
    Client(address): Client,
    Path(id): Path<String>,
    Params(query): Params<GameQuery>,
) -> Result<Response, Failed> {
    shown("../", || {
        app.limits.web.take(address)?;
        let titles = &app.config.titles;
        let id = TitleId::from_path(&id)?;
        let title = titles.get(id);
        let core = app.core();
        let players = core.db.players(id)?;
        if title.is_none() && players == 0 {
            return Err(ApiError::not_found("Nobody has played this title here."));
        }
        let name = title_name(titles, id);
        let mut body = format!(
            "<section class=\"hero game\">{}<div><h1>{}</h1><p class=\"none\"><code>{id}</code> &middot; {players} player{}</p></div></section>\n",
            Tile(id, &name),
            Esc(&name),
            if players == 1 { "" } else { "s" }
        );

        let lobbies: Vec<&Lobby> = core.lobbies.public().filter(|lobby| lobby.title_id == id).collect();
        body += "<section class=\"panel\"><h2>Open lobbies</h2>\n";
        body += &lobby_table(&core, titles, "../", &lobbies)?;
        body += "</section>\n";

        let mut boards: Vec<(String, String)> = match title.filter(|title| !title.leaderboards.is_empty()) {
            Some(title) => title.leaderboards.iter().map(|board| (board.id.clone(), board.name.clone())).collect(),
            None => core.db.boards(id)?.into_iter().map(|board| (board.clone(), board)).collect(),
        };
        if !boards.is_empty() {
            let at = query.board.and_then(|asked| boards.iter().position(|(board, _)| *board == asked)).unwrap_or(0);
            body += "<section class=\"panel\" id=\"leaderboards\"><h2>Leaderboards</h2>\n<nav>";
            for (n, (board, name)) in boards.iter().enumerate() {
                let current = if n == at { " aria-current=\"page\"" } else { "" };
                // A leaderboard's ID has no character that means something in an address.
                let _ = write!(body, "<a href=\"?board={board}#leaderboards\"{current}>{}</a> ", Esc(name));
            }
            body += "</nav>\n";
            body += &board_table(&app, &core, id, &boards.swap_remove(at).0)?;
            body += "</section>\n";
        }

        let earned = if title.is_none() { core.db.top_achievements(id, 100)? } else { EarnedMap::new() };
        let list = entries(&core.db, id, title, &[&earned], None)?;
        if !list.is_empty() {
            body += "<section class=\"panel\"><h2>Achievements</h2>\n<ul class=\"achievements\">\n";
            for entry in &list {
                body += &achievement(entry, None, title.is_some());
            }
            body += "</ul></section>\n";
        }
        Ok((name, body))
    })
}

fn board_table(app: &App, core: &Core, title: TitleId, board: &str) -> Result<String, ApiError> {
    let rows = match core.db.board(title, board)? {
        Some(board) => global_page(core, board, TOP, 0)?,
        None => Vec::new(),
    };
    if rows.is_empty() {
        return Ok("<p class=\"none\">No scores yet.</p>\n".into());
    }
    let mut table = String::from(
        "<div class=\"wide\"><table><thead><tr><th>#</th><th>Player</th><th>Score</th><th>Set</th></tr></thead><tbody>\n",
    );
    for row in rows {
        let _ = writeln!(
            table,
            "<tr><td>{}</td><td class=\"player\">{} {}</td><td><b>{}</b></td><td>{}</td></tr>",
            row.rank,
            Gamerpic(row.avatar_id),
            tag(app, "../", &row.user),
            row.score,
            Day(row.updated_at)
        );
    }
    Ok(table + "</tbody></table></div>\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_are_those_of_the_calendar() {
        let day = |at| Day(at).to_string();
        assert_eq!(day(0), "<time>1970-01-01</time>");
        assert_eq!(day(951_782_400), "<time>2000-02-29</time>");
        assert_eq!(day(1_735_689_599), "<time>2024-12-31</time>");
        assert_eq!(day(1_735_689_600), "<time>2025-01-01</time>");
    }

    #[test]
    fn text_cannot_leave_its_place() {
        assert_eq!(Esc(r#"<a href="x">'&"#).to_string(), "&lt;a href=&quot;x&quot;&gt;&#39;&amp;");
    }
}
