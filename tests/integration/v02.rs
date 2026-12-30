//! What v0.2 added: cards, achievements, leaderboards, lobbies, recent players,
//! messages, devices, saves and the web pages; and a v0.1 server's database.

use super::*;

use base64::{Engine, engine::general_purpose::STANDARD};
use xenon_live::titles::Titles;

const OK: StatusCode = StatusCode::OK;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
/// The title of `examples/titles`, which has a manifest.
const EXAMPLE: &str = "58455042";

fn examples() -> Titles {
    Titles::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/titles")).unwrap()
}

fn free() -> Rate {
    Rate { burst: 1e6, per_minute: 1e6 }
}

impl Player {
    async fn patch(&self, server: &Server, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(server, Method::PATCH, path, body).await
    }

    async fn put(&self, server: &Server, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(server, Method::PUT, path, body).await
    }

    /// An answer that has to be good.
    async fn good(&self, server: &Server, path: &str) -> Value {
        let (status, body) = self.get(server, path).await;
        assert_eq!(status, OK, "{path}: {body}");
        body
    }

    async fn befriended(&self, server: &Server, other: &Player) {
        server.friends(self, other).await;
    }
}

/// An error answer in one value.
fn refused((status, body): (StatusCode, Value)) -> (u16, String) {
    (status.as_u16(), code(&body).to_owned())
}

fn no(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

async fn until(what: &str, mut is: impl AsyncFnMut() -> bool) {
    let start = Instant::now();
    while !is().await {
        assert!(start.elapsed() < Duration::from_secs(5), "{what} never happened");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// ---- cards ----

#[tokio::test]
async fn a_card_is_what_a_player_wrote_on_it() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    let mine = a.good(&server, "/v1/profile").await;
    assert_eq!((&mine["zone"], &mine["avatar_id"], &mine["gamerscore"]), (&json!("recreation"), &json!(0), &json!(0)));
    assert!(mine["created_at"].as_i64().unwrap() > 1_700_000_000);

    let change = json!({ "motto": "Örtlich", "bio": "Line one", "zone": "pro", "avatar_id": 255 });
    let (status, card) = a.patch(&server, "/v1/profile", change).await;
    assert_eq!((status, &card["motto"], &card["gamertag"]), (OK, &json!("Örtlich"), &json!("Alpha")));
    // What is not named stays.
    let (_, card) = a.patch(&server, "/v1/profile", json!({ "gamertag": "Alfa" })).await;
    assert_eq!(
        (&card["bio"], &card["avatar_id"], &card["gamertag"]),
        (&json!("Line one"), &json!(255), &json!("Alfa"))
    );

    // By XUID in both notations and by friend code, and without what is the player's own business.
    let decimal = u64::from_str_radix(&a.xuid, 16).unwrap().to_string();
    for who in [a.xuid.as_str(), &decimal, &a.code, &a.code.to_lowercase().replace('-', "")] {
        let card = b.good(&server, &format!("/v1/profiles/{who}")).await;
        assert_eq!((&card["xuid"], &card["motto"], &card["zone"]), (&json!(a.xuid), &json!("Örtlich"), &json!("pro")));
        assert_eq!((&card["is_friend"], card.get("appearance")), (&json!(false), None));
    }

    let too_long = |n: usize| "x".repeat(n);
    assert_eq!(refused(a.patch(&server, "/v1/profile", json!({ "motto": too_long(65) })).await), no(400, "bad_text"));
    assert_eq!(refused(a.patch(&server, "/v1/profile", json!({ "bio": too_long(257) })).await), no(400, "bad_text"));
    assert_eq!(refused(a.patch(&server, "/v1/profile", json!({ "motto": "a\nb" })).await), no(400, "bad_text"));
    assert_eq!(a.patch(&server, "/v1/profile", json!({ "avatar_id": 256 })).await.0.as_u16(), 422);
    assert_eq!(b.get(&server, "/v1/profiles/0009ffffffffffff").await.0, StatusCode::NOT_FOUND);
    // A refused change changes nothing.
    assert_eq!(a.good(&server, "/v1/profile").await["bio"], "Line one");
}

#[tokio::test]
async fn a_blocked_player_sees_an_empty_card() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    let fresh = b.good(&server, &format!("/v1/profiles/{}", a.xuid)).await;
    a.patch(&server, "/v1/profile", json!({ "motto": "Hidden", "bio": "Words", "zone": "family" })).await;
    a.post(&server, "/v1/achievements/unlock", json!({ "title_id": TITLE_A, "id": 1, "gamerscore": 50 })).await;
    a.post(&server, "/v1/friends/block", json!({ "xuid": b.xuid })).await;

    let card = b.good(&server, &format!("/v1/profiles/{}", a.xuid)).await;
    for field in ["motto", "bio", "zone", "gamerscore", "recent_games", "online", "presence", "is_friend"] {
        assert_eq!(card[field], fresh[field], "{field}");
    }
    let theirs = b.good(&server, &format!("/v1/profiles/{}/achievements/{TITLE_A}", a.xuid)).await;
    assert_eq!((&theirs["unlocked_count"], &theirs["achievements"]), (&json!(0), &json!([])));
}

#[tokio::test]
async fn a_player_can_be_away_or_not_there_at_all() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    server.friends(&a, &b).await;
    let (mut watcher, _) = b.connect(&server).await;
    let (mut socket, _) = a.connect(&server).await;
    assert_eq!(watcher.expect("presence").await["player"]["status"], "online");

    a.patch(&server, "/v1/profile", json!({ "appearance": "busy" })).await;
    let push = watcher.expect("presence").await;
    assert_eq!((&push["player"]["status"], &push["player"]["online"]), (&json!("busy"), &json!(true)));

    a.patch(&server, "/v1/profile", json!({ "appearance": "appear_offline" })).await;
    let push = watcher.expect("presence").await;
    assert_eq!((&push["player"]["status"], &push["player"]["online"]), (&json!("offline"), &json!(false)));

    // What a hidden player plays is told to nobody, neither now nor later.
    socket.say(playing(TITLE_B, "Secretly", None)).await;
    socket.quiet().await;
    watcher.quiet().await;
    let friends = b.good(&server, "/v1/friends").await;
    assert_eq!((&friends["friends"][0]["online"], &friends["friends"][0]["presence"]), (&json!(false), &Value::Null));
    let seen = b.good(&server, &format!("/v1/profiles/{}", a.xuid)).await;
    assert_eq!((&seen["status"], &seen["recent_games"]), (&json!("offline"), &json!([])));
    let own = a.good(&server, "/v1/profile").await;
    assert_eq!((&own["appearance"], &own["recent_games"][0]["title_id"]), (&json!("appear_offline"), &json!(TITLE_B)));

    // The wish outlives a connection.
    drop(socket);
    let (_again, _) = a.connect(&server).await;
    watcher.quiet().await;
    a.patch(&server, "/v1/profile", json!({ "appearance": "online" })).await;
    assert_eq!(watcher.expect("presence").await["player"]["online"], true);
}

// ---- achievements ----

#[tokio::test]
async fn a_manifest_says_what_an_achievement_is_worth() {
    let server = Server::with(|config| config.titles = examples()).await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    let (mut socket, _) = a.connect(&server).await;
    let unlock = "/v1/achievements/unlock";

    // The client's own idea of the gamerscore is not asked for.
    let one = json!({ "title_id": EXAMPLE, "id": 1, "gamerscore": 200 });
    let (status, body) = a.post(&server, unlock, one.clone()).await;
    assert_eq!((status, &body["awarded"], &body["gamerscore"]), (OK, &json!(10), &json!(10)), "{body}");
    assert_eq!((&body["already_unlocked"], &body["rarity_pct"]), (&json!(false), &json!(100.0)));
    let push = socket.expect("achievement").await;
    assert_eq!((&push["gamerscore"], &push["unlocked"][0]["name"]), (&json!(10), &json!("Green Light")));

    // Once is once.
    let (_, body) = a.post(&server, unlock, one).await;
    assert_eq!(
        (&body["already_unlocked"], &body["awarded"], &body["gamerscore"]),
        (&json!(true), &json!(0), &json!(10))
    );
    socket.quiet().await;
    assert_eq!(
        refused(a.post(&server, unlock, json!({ "title_id": EXAMPLE, "id": 99 })).await),
        no(404, "unknown_achievement")
    );

    // A secret is one until it is unlocked, also in the list of somebody who has it.
    b.post(&server, unlock, json!({ "title_id": EXAMPLE, "id": 4 })).await;
    let mine = a.good(&server, &format!("/v1/achievements/{EXAMPLE}")).await;
    assert_eq!((&mine["registered"], &mine["players"]), (&json!(true), &json!(2)));
    assert_eq!((&mine["unlocked_count"], &mine["total_count"]), (&json!(1), &json!(4)));
    assert_eq!((&mine["gamerscore"], &mine["total_gamerscore"]), (&json!(10), &json!(175)));
    let secret = &mine["achievements"][3];
    assert_eq!((&secret["secret"], &secret["name"], &secret["rarity_pct"]), (&json!(true), &Value::Null, &json!(50.0)));
    let theirs = a.good(&server, &format!("/v1/profiles/{}/achievements/{EXAMPLE}", b.xuid)).await;
    assert_eq!(
        (&theirs["achievements"][3]["unlocked"], &theirs["achievements"][3]["name"]),
        (&json!(true), &Value::Null)
    );
    let own = b.good(&server, &format!("/v1/achievements/{EXAMPLE}")).await;
    assert_eq!(own["achievements"][3]["name"], "The Long Way Round");

    let both = a.good(&server, &format!("/v1/achievements/{EXAMPLE}/compare/{}", b.code)).await;
    assert_eq!((&both["me"]["gamerscore"], &both["other"]["gamerscore"]), (&json!(10), &json!(25)));
    assert!(both["achievements"][0]["me"].is_i64() && both["achievements"][0]["other"].is_null());
    assert!(both["achievements"][3]["me"].is_null() && both["achievements"][3]["other"].is_i64());
}

#[tokio::test]
async fn a_batch_is_unlocked_as_far_as_it_can_be() {
    let server = Server::start().await;
    let a = server.player("Alpha").await;
    let (mut socket, _) = a.connect(&server).await;
    let unlock = "/v1/achievements/unlock";
    let batch = json!([
        { "title_id": TITLE_A, "id": 1, "gamerscore": 20, "unlocked_at": 1_200_000_000 },
        { "title_id": TITLE_A, "id": 2, "gamerscore": 201 },
        { "title_id": TITLE_B, "id": 1, "gamerscore": 5, "unlocked_at": 4_000_000_000_i64 },
        { "title_id": TITLE_A, "id": 1, "gamerscore": 20 },
    ]);
    let (status, body) = a.post(&server, unlock, batch).await;
    assert_eq!((status, &body["gamerscore"]), (OK, &json!(25)), "{body}");
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 4);
    assert_eq!(results[1]["error"]["code"], "bad_achievement");
    assert_eq!((&results[0]["awarded"], &results[3]["already_unlocked"]), (&json!(20), &json!(true)));
    // One push for the whole of it.
    assert_eq!(socket.expect("achievement").await["unlocked"].as_array().unwrap().len(), 2);
    socket.quiet().await;

    // Played offline long ago, and not in the future.
    let list = a.good(&server, &format!("/v1/achievements/{TITLE_A}")).await;
    assert_eq!((&list["registered"], &list["total_count"]), (&json!(false), &Value::Null));
    assert_eq!(list["achievements"][0]["unlocked_at"], 1_200_000_000);
    let list = a.good(&server, &format!("/v1/achievements/{TITLE_B}")).await;
    assert!(list["achievements"][0]["unlocked_at"].as_i64().unwrap() < 4_000_000_000);

    let many: Vec<Value> = (0..33).map(|id| json!({ "title_id": TITLE_A, "id": id })).collect();
    assert_eq!(refused(a.post(&server, unlock, json!(many)).await), no(400, "bad_batch"));
    assert_eq!(refused(a.post(&server, unlock, json!([])).await), no(400, "bad_batch"));
    assert_eq!(
        refused(a.post(&server, unlock, json!({ "title_id": "00000000", "id": 1 })).await),
        no(400, "bad_title")
    );
    assert_eq!(refused(a.get(&server, "/v1/achievements/nonsense").await), no(400, "bad_title"));
}

#[tokio::test]
async fn a_client_cannot_make_itself_rich() {
    let server = Server::start().await;
    let a = server.player("Alpha").await;
    let all = |title: String| {
        let one = move |id| json!({ "title_id": title, "id": id, "gamerscore": 200 });
        json!((0..11).map(one).collect::<Vec<_>>())
    };
    let (_, body) = a.post(&server, "/v1/achievements/unlock", all(TITLE_A.into())).await;
    assert_eq!((&body["gamerscore"], &body["results"][10]["awarded"]), (&json!(2000), &json!(0)));
    // Not counted, but unlocked all the same.
    assert_eq!(a.good(&server, &format!("/v1/achievements/{TITLE_A}")).await["unlocked_count"], 11);
    for title in 0..12 {
        a.post(&server, "/v1/achievements/unlock", all(format!("fffd{title:04x}"))).await;
    }
    assert_eq!(a.good(&server, "/v1/profile").await["gamerscore"], 20_000);
}

#[tokio::test]
async fn a_manifest_that_comes_later_settles_what_was_declared() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    let batch = json!([
        { "title_id": EXAMPLE, "id": 1, "gamerscore": 200 },
        { "title_id": EXAMPLE, "id": 77, "gamerscore": 200 },
    ]);
    assert_eq!(a.post(&server, "/v1/achievements/unlock", batch).await.1["gamerscore"], 400);
    let board = format!("/v1/leaderboards/{EXAMPLE}/lap.harbor");
    a.post(&server, &board, json!({ "score": 60_000 })).await;
    assert_eq!(b.post(&server, &board, json!({ "score": 50_000 })).await.1["rank"], 2);

    server.tasks.iter().for_each(JoinHandle::abort);
    let server = Server::run(Config { titles: examples(), ..server.config.clone() }).await;
    assert_eq!(a.good(&server, "/v1/profile").await["gamerscore"], 10);
    let view = a.good(&server, &board).await;
    assert_eq!((&view["mode"], &view["my_rank"]), (&json!("best_low"), &json!(2)));
    assert_eq!(view["entries"][0]["score"], 50_000);
}

// ---- leaderboards ----

#[tokio::test]
async fn each_leaderboard_keeps_scores_its_own_way() {
    let server = Server::start().await;
    let a = server.player("Alpha").await;
    let board = |name: &str| format!("/v1/leaderboards/{TITLE_A}/{name}");
    for (mode, scores, stand) in [
        ("best_high", [10, 5, 20], [10, 10, 20]),
        ("best_low", [10, 20, -5], [10, 10, -5]),
        ("replace", [10, 5, 20], [10, 5, 20]),
        ("increment", [10, 5, -20], [10, 15, -5]),
    ] {
        for (score, stands) in scores.into_iter().zip(stand) {
            let (status, body) = a.post(&server, &board(mode), json!({ "score": score, "mode": mode })).await;
            assert_eq!((status, &body["score"], &body["mode"]), (OK, &json!(stands), &json!(mode)), "{body}");
        }
    }
    // The stats are those of the score that stands.
    a.post(&server, &board("laps"), json!({ "score": 9, "stats": { "car": 1 } })).await;
    let (_, body) = a.post(&server, &board("laps"), json!({ "score": 3, "stats": { "car": 2 } })).await;
    assert_eq!((&body["updated"], &body["score"]), (&json!(false), &json!(9)));
    let view = a.good(&server, &board("laps")).await;
    assert_eq!((&view["mode"], &view["entries"][0]["stats"]), (&json!("best_high"), &json!({ "car": 1 })));

    for (name, body, status, code) in [
        ("laps", json!({ "score": 1, "mode": "best_low" }), 409, "mode_conflict"),
        ("laps", json!({ "score": 1_i64 << 53 }), 400, "bad_score"),
        ("laps", json!({ "score": 1, "stats": { "a": "x".repeat(520) } }), 400, "bad_stats"),
        ("No%20Such", json!({ "score": 1 }), 400, "bad_name"),
    ] {
        assert_eq!(refused(a.post(&server, &board(name), body).await), no(status, code));
    }
    assert_eq!(a.good(&server, &board("empty")).await["entries"], json!([]));
}

#[tokio::test]
async fn a_leaderboard_is_read_from_where_a_player_stands() {
    let server = Server::with(|config| config.titles = examples()).await;
    let mut players = Vec::new();
    for (n, score) in [100, 90, 90, 80, 70, 60].into_iter().enumerate() {
        let player = server.player(&format!("Racer {n}")).await;
        let (status, _) =
            player.post(&server, &format!("/v1/leaderboards/{TITLE_A}/points"), json!({ "score": score })).await;
        assert_eq!(status, OK);
        players.push(player);
    }
    let board = format!("/v1/leaderboards/{TITLE_A}/points");
    let ranks = |view: &Value| -> Vec<i64> {
        view["entries"].as_array().unwrap().iter().map(|row| row["rank"].as_i64().unwrap()).collect()
    };
    let me = &players[4];

    let view = me.good(&server, &board).await;
    assert_eq!((&view["total_entries"], &view["my_rank"]), (&json!(6), &json!(5)));
    assert_eq!(ranks(&view), [1, 2, 2, 4, 5, 6]);
    assert_eq!(ranks(&me.good(&server, &format!("{board}?limit=2&offset=1")).await), [2, 2]);

    let around = me.good(&server, &format!("{board}?scope=around&limit=3")).await;
    assert_eq!(ranks(&around), [4, 5, 6]);
    assert_eq!(around["entries"][1]["xuid"], me.xuid);
    let outsider = server.player("Outsider").await;
    assert_eq!(outsider.good(&server, &format!("{board}?scope=around")).await["entries"], json!([]));

    me.befriended(&server, &players[0]).await;
    let friends = me.good(&server, &format!("{board}?scope=friends")).await;
    assert_eq!((ranks(&friends), &friends["my_rank"]), (vec![1, 2], &json!(2)));

    // Whoever is blocked is left out; everybody else stays where they are.
    me.post(&server, "/v1/friends/block", json!({ "xuid": players[3].xuid })).await;
    assert_eq!(ranks(&me.good(&server, &board).await), [1, 2, 2, 5, 6]);
    assert_eq!(ranks(&players[3].good(&server, &board).await), [1, 2, 2, 4, 6]);

    // Players by name have their places in the whole list; one named twice is there once.
    let xuids = [&me.xuid, &players[2].xuid, &players[3].xuid, &outsider.xuid, &me.xuid].map(String::as_str).join(",");
    let named = me.good(&server, &format!("{board}?scope=players&xuids={xuids}")).await;
    assert_eq!(ranks(&named), [2, 5]);
    for bad in ["", "&xuids=", "&xuids=nobody"] {
        assert_eq!(refused(me.get(&server, &format!("{board}?scope=players{bad}")).await), no(400, "bad_batch"));
    }

    // A manifest's list is all there is.
    let unlisted = format!("/v1/leaderboards/{EXAMPLE}/made.up");
    assert_eq!(refused(me.post(&server, &unlisted, json!({ "score": 1 })).await), no(404, "not_found"));
    let lap = format!("/v1/leaderboards/{EXAMPLE}/lap.harbor");
    assert_eq!(me.post(&server, &lap, json!({ "score": 1 })).await.1["mode"], "best_low");
    assert_eq!(me.get(&server, &format!("{board}?scope=nobody")).await.0, StatusCode::BAD_REQUEST);
}

// ---- lobbies ----

fn lobby(title: &str, mode: &str) -> Value {
    json!({
        "title_id": title, "network_version": 7, "mode": mode, "map": "Harbor", "region": "eu",
        "players": 1, "max_players": 8, "join_token": "relay-token",
    })
}

#[tokio::test]
async fn a_lobby_is_found_by_what_it_plays() {
    let server = Server::start().await;
    let (a, b, c) = (server.player("Alpha").await, server.player("Bravo").await, server.player("Charlie").await);
    let (status, first) = a.post(&server, "/v1/lobbies", lobby(TITLE_A, "race")).await;
    assert_eq!((status, &first["host"]["xuid"], &first["expires_in_s"]), (OK, &json!(a.xuid), &json!(44)), "{first}");
    let blob = session(5);
    let mut hosted = lobby(TITLE_B, "drift");
    hosted["join_token"] = Value::Null;
    hosted["xsession_info"] = json!(blob);
    let (_, second) = b.post(&server, "/v1/lobbies", hosted).await;
    assert_eq!((&second["xsession_info"], &second["join_token"]), (&json!(blob), &Value::Null));

    let found = async |query: &str| -> Vec<String> {
        let list = c.good(&server, &format!("/v1/lobbies{query}")).await;
        list["lobbies"].as_array().unwrap().iter().map(|l| l["host"]["gamertag"].as_str().unwrap().into()).collect()
    };
    assert_eq!(found("").await, ["Bravo", "Alpha"]);
    assert_eq!(found(&format!("?title_id={TITLE_A}")).await, ["Alpha"]);
    assert_eq!(found("?mode=DRIFT&region=EU&network_version=7&joinable=1").await, ["Bravo"]);
    assert!(found("?network_version=8").await.is_empty());

    // Full, then private: gone from the lists, still there for its code.
    let id = first["lobby_id"].as_str().unwrap();
    let path = format!("/v1/lobbies/{id}");
    let (_, view) = a.patch(&server, &path, json!({ "players": 8, "joinable": false })).await;
    assert_eq!((&view["players"], &view["mode"]), (&json!(8), &json!("race")));
    assert_eq!(found("?joinable=1").await, ["Bravo"]);
    a.patch(&server, &path, json!({ "private": true })).await;
    assert_eq!(found("").await, ["Bravo"]);
    let by_code = format!("/v1/lobbies/code/{}", first["lobby_code"].as_str().unwrap().to_lowercase());
    assert_eq!(c.good(&server, &by_code).await["lobby_id"], id);

    // Another host has nothing to say here, and a second lobby takes the place of the first.
    assert_eq!(b.patch(&server, &path, json!({})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.delete(&server, &path).await, StatusCode::NOT_FOUND);
    a.post(&server, "/v1/lobbies", lobby(TITLE_C, "race")).await;
    assert_eq!(c.get(&server, &by_code).await.0, StatusCode::NOT_FOUND);
    assert_eq!(found("").await, ["Alpha", "Bravo"]);

    // Blocks work both ways.
    b.post(&server, "/v1/friends/block", json!({ "xuid": c.xuid })).await;
    c.post(&server, "/v1/friends/block", json!({ "xuid": a.xuid })).await;
    assert!(found("").await.is_empty());
    let hidden = format!("/v1/lobbies/code/{}", second["lobby_code"].as_str().unwrap());
    assert_eq!(c.get(&server, &hidden).await.0, StatusCode::NOT_FOUND);

    assert_eq!(b.delete(&server, &format!("/v1/lobbies/{}", second["lobby_id"].as_str().unwrap())).await, NO_CONTENT);
    assert_eq!(a.good(&server, "/v1/lobbies").await["lobbies"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_lobby_has_to_make_sense() {
    let server = Server::start().await;
    let a = server.player("Alpha").await;
    for (field, value, code) in [
        ("max_players", json!(65), "bad_lobby"),
        ("players", json!(9), "bad_lobby"),
        ("join_token", Value::Null, "bad_lobby"),
        ("join_token", json!("x".repeat(129)), "bad_text"),
        ("xsession_info", json!(session(1)), "bad_lobby"),
        ("title_id", json!("00000000"), "bad_title"),
        ("label", json!("x".repeat(65)), "bad_text"),
    ] {
        let mut bad = lobby(TITLE_A, "race");
        bad[field] = value;
        assert_eq!(refused(a.post(&server, "/v1/lobbies", bad).await), no(400, code), "{field}");
    }
    let mut bad = lobby(TITLE_A, "race");
    bad["join_token"] = Value::Null;
    bad["xsession_info"] = json!(empty_id_session());
    assert_eq!(a.post(&server, "/v1/lobbies", bad).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_lobby_ends_with_its_host() {
    let server = Server::with(|config| config.lobby_ttl = Duration::from_millis(600)).await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    let count = async || b.good(&server, "/v1/lobbies").await["lobbies"].as_array().unwrap().len();

    let (_, view) = a.post(&server, "/v1/lobbies", lobby(TITLE_A, "race")).await;
    let path = format!("/v1/lobbies/{}", view["lobby_id"].as_str().unwrap());
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(a.patch(&server, &path, json!({})).await.0, OK);
    }
    assert_eq!(count().await, 1);
    until("the lobby's end", async || count().await == 0).await;
    assert_eq!(a.patch(&server, &path, json!({})).await.0, StatusCode::NOT_FOUND);

    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    let count = async || b.good(&server, "/v1/lobbies").await["lobbies"].as_array().unwrap().len();
    let ((one, _), (two, _)) = (a.connect(&server).await, a.connect(&server).await);
    a.post(&server, "/v1/lobbies", lobby(TITLE_A, "race")).await;
    drop(one);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(count().await, 1);
    drop(two);
    until("the lobby's end", async || count().await == 0).await;
}

// ---- recent players and messages ----

#[tokio::test]
async fn players_who_met_can_find_each_other() {
    let server = Server::start().await;
    let (a, b, c) = (server.player("Alpha").await, server.player("Bravo").await, server.player("Charlie").await);
    server.friends(&a, &b).await;
    let met = |xuids: Value| json!({ "title_id": TITLE_A, "xuids": xuids });
    let path = "/v1/recent-players";
    // Oneself and players nobody knows are passed over.
    let all = met(json!([b.xuid, a.xuid, "0009ffffffffffff", c.xuid]));
    assert_eq!(a.post(&server, path, all).await.0, NO_CONTENT);
    let list = a.good(&server, path).await;
    let rows = list["players"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{list}");
    let bravo = rows.iter().find(|row| row["xuid"] == b.xuid).unwrap();
    assert_eq!((&bravo["is_friend"], &bravo["title_id"]), (&json!(true), &json!(TITLE_A)));
    // It says nothing to the other side.
    assert_eq!(b.good(&server, path).await["players"], json!([]));

    c.post(&server, "/v1/friends/block", json!({ "xuid": a.xuid })).await;
    let list = a.good(&server, path).await;
    assert_eq!((list["players"].as_array().unwrap().len(), &list["players"][0]["xuid"]), (1, &json!(b.xuid)));

    assert_eq!(refused(a.post(&server, path, met(json!([]))).await), no(400, "bad_batch"));
    assert_eq!(refused(a.post(&server, path, met(json!(vec![&b.xuid; 33]))).await), no(400, "bad_batch"));

    // Fifty are kept, whoever blocked whom.
    c.post(&server, "/v1/friends/unblock", json!({ "xuid": a.xuid })).await;
    let mut crowd = Vec::new();
    for n in 0..51 {
        crowd.push(server.player(&format!("Crowd {n}")).await.xuid);
    }
    for part in crowd.chunks(32) {
        a.post(&server, path, met(json!(part))).await;
    }
    assert_eq!(a.good(&server, path).await["players"].as_array().unwrap().len(), 50);
}

#[tokio::test]
async fn friends_write_to_each_other() {
    let server = Server::with(|config| config.message_rate = free()).await;
    let (a, b, c) = (server.player("Alpha").await, server.player("Bravo").await, server.player("Charlie").await);
    server.friends(&a, &b).await;
    let (mut socket, _) = b.connect(&server).await;
    let to = |who: &Player, text: &str| json!({ "to": who.xuid, "text": text });
    let path = "/v1/messages";

    let (status, sent) = a.post(&server, path, to(&b, "One <more> race?")).await;
    assert_eq!(status, OK, "{sent}");
    let push = socket.expect("message").await;
    assert_eq!((&push["message"]["id"], &push["message"]["from"]["gamertag"]), (&sent["id"], &json!("Alpha")));
    a.post(&server, path, to(&b, "Hello?")).await;
    let inbox = b.good(&server, path).await;
    assert_eq!((&inbox["unread"], &inbox["messages"][0]["text"]), (&json!(2), &json!("Hello?")));

    let one = format!("{path}/{}", sent["id"].as_str().unwrap());
    // It is nobody else's.
    assert_eq!(a.delete(&server, &one).await, StatusCode::NOT_FOUND);
    assert_eq!(a.post(&server, &format!("{one}/read"), Value::Null).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.post(&server, &format!("{one}/read"), Value::Null).await.0, NO_CONTENT);
    assert_eq!(b.good(&server, path).await["unread"], 1);
    assert_eq!(b.delete(&server, &one).await, NO_CONTENT);
    assert_eq!(b.good(&server, path).await["messages"].as_array().unwrap().len(), 1);

    assert_eq!(refused(c.post(&server, path, to(&b, "Hi")).await), no(403, "not_friends"));
    assert_eq!(refused(a.post(&server, path, to(&b, " ")).await), no(400, "bad_text"));
    assert_eq!(refused(a.post(&server, path, to(&b, &"x".repeat(257))).await), no(400, "bad_text"));
    for _ in 1..50 {
        assert_eq!(a.post(&server, path, to(&b, "Hey")).await.0, OK);
    }
    assert_eq!(refused(a.post(&server, path, to(&b, "Hey")).await), no(409, "inbox_full"));

    // Blocked and removed look the same.
    b.post(&server, "/v1/friends/block", json!({ "xuid": a.xuid })).await;
    assert_eq!(refused(a.post(&server, path, to(&b, "Hey")).await), no(403, "not_friends"));
}

#[tokio::test]
async fn a_week_old_message_is_gone() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    server.friends(&a, &b).await;
    a.post(&server, "/v1/messages", json!({ "to": b.xuid, "text": "Old" })).await;
    let db = rusqlite::Connection::open(&server.config.database).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    db.execute("UPDATE messages SET sent_at = sent_at - 7 * 86400 - 1", []).unwrap();
    assert_eq!(b.good(&server, "/v1/messages").await, json!({ "unread": 0, "messages": [] }));
}

#[tokio::test]
async fn too_much_is_too_much() {
    let slow = Rate { burst: 2.0, per_minute: 1.0 };
    let server = Server::with(|config| (config.message_rate, config.save_rate, config.web_rate) = (slow, slow, slow));
    let server = server.await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    server.friends(&a, &b).await;
    let message = json!({ "to": b.xuid, "text": "Hey" });
    for expected in [200, 200, 429] {
        assert_eq!(a.post(&server, "/v1/messages", message.clone()).await.0.as_u16(), expected);
    }
    for expected in [404, 404, 429] {
        assert_eq!(a.get(&server, &format!("/v1/saves/{TITLE_A}/auto")).await.0.as_u16(), expected);
    }
    // One player's limit is not another's.
    assert_eq!(b.post(&server, "/v1/messages", json!({ "to": a.xuid, "text": "Hey" })).await.0, OK);
}

// ---- devices ----

/// Signs `code` with the key of `device`, as it does to be linked.
async fn claim(server: &Server, device: &Player, code: &str, label: &str) -> (StatusCode, Value) {
    let nonce = server.nonce().await;
    let message = format!("xenon-live-link-v1\n{AUDIENCE}\n{nonce}\n{}\n{code}", device.expected_xuid());
    let signature: Signature = device.key.sign(message.as_bytes());
    let body = json!({
        "nonce": nonce, "public_key": hex::encode(device.public_key(true)),
        "signature": hex::encode(signature.to_bytes()), "code": code, "device_label": label,
    });
    server.call(Method::POST, "/v1/devices/claim", None, Some(body)).await
}

async fn link_code(server: &Server, player: &Player) -> String {
    let (status, body) = player.post(server, "/v1/devices/link-code", Value::Null).await;
    assert_eq!((status, &body["expires_in_s"]), (OK, &json!(300)));
    body["code"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn one_player_on_two_devices() {
    let server = Server::start().await;
    let mut phone = server.player("Alpha").await;
    let code = link_code(&server, &phone).await;
    let mut console = Player::new();

    assert_eq!(refused(claim(&server, &console, "ZZZZ-ZZZZ", "Console").await), no(403, "bad_link_code"));
    assert_eq!(refused(claim(&server, &console, &code, "").await), no(400, "bad_text"));
    assert_eq!(refused(claim(&server, &phone, &code, "Phone").await), no(409, "key_in_use"));
    let (status, body) = claim(&server, &console, &code, "Console").await;
    assert_eq!((status, &body["xuid"], &body["new"]), (OK, &json!(phone.xuid), &json!(false)), "{body}");
    assert_eq!(refused(claim(&server, &Player::new(), &code, "Third").await), no(403, "bad_link_code"));

    // From now on the second key signs in by itself, to the first one's account.
    let signed = console.sign_in(&server).await;
    assert_eq!((&signed["gamertag"], &console.xuid), (&json!("Alpha"), &phone.xuid));
    assert_ne!(console.xuid, console.expected_xuid());

    let devices = phone.good(&server, "/v1/devices").await;
    let devices = devices["devices"].as_array().unwrap();
    assert_eq!((devices.len(), &devices[0]["current"], &devices[1]["label"]), (2, &json!(true), &json!("Console")));
    let (first, second) = (&devices[0]["key_id"], &devices[1]["key_id"]);

    // Revoked by the other device: its token, its socket and its key.
    let (socket, _) = console.connect(&server).await;
    let (mut mine, _) = phone.connect(&server).await;
    assert_eq!(phone.delete(&server, &format!("/v1/devices/{second}")).await, NO_CONTENT);
    assert_eq!(phone.delete(&server, &format!("/v1/devices/{second}")).await, StatusCode::NOT_FOUND);
    socket.closed().await;
    mine.quiet().await;
    assert_eq!(console.get(&server, "/v1/me").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(phone.get(&server, "/v1/me").await.0, OK);
    console.sign_in(&server).await;
    assert_eq!(console.xuid, console.expected_xuid());

    // Without the last one nobody could come back.
    let last = format!("/v1/devices/{first}");
    assert_eq!(refused(phone.send(&server, Method::DELETE, &last, Value::Null).await), no(409, "last_device"));
    assert_eq!(phone.delete(&server, &format!("{last}?confirm=1")).await, NO_CONTENT);
    assert_eq!(phone.get(&server, "/v1/me").await.0, StatusCode::UNAUTHORIZED);
    let nonce = server.nonce().await;
    let signature = hex::encode(phone.sign(AUDIENCE, &nonce).to_bytes());
    let again = server.verify(&nonce, &hex::encode(phone.public_key(false)), &signature).await;
    assert_eq!(refused(again), no(403, "device_revoked"));
    phone.token.clear();
}

#[tokio::test]
async fn the_first_device_can_be_lost() {
    let server = Server::start().await;
    let lost = server.player("Alpha").await;
    let mut spare = Player::new();
    let code = link_code(&server, &lost).await;
    assert_eq!(claim(&server, &spare, &code.to_lowercase(), "Spare").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(claim(&server, &spare, &code, "Spare").await.0, OK);
    spare.sign_in(&server).await;
    let devices = spare.good(&server, "/v1/devices").await;
    let first = &devices["devices"][0]["key_id"];
    assert_eq!(devices["devices"][0]["current"], false);
    assert_eq!(spare.delete(&server, &format!("/v1/devices/{first}")).await, NO_CONTENT);
    assert_eq!(lost.get(&server, "/v1/me").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(spare.good(&server, "/v1/me").await["gamertag"], "Alpha");

    // Found again: a new code brings it back.
    let code = link_code(&server, &spare).await;
    let (status, body) = claim(&server, &lost, &code, "Found").await;
    assert_eq!((status, &body["xuid"]), (OK, &json!(spare.xuid)));

    // Eight are enough.
    for n in 2..8 {
        let code = link_code(&server, &spare).await;
        assert_eq!(claim(&server, &Player::new(), &code, &format!("Device {n}")).await.0, OK);
    }
    let ninth = spare.post(&server, "/v1/devices/link-code", Value::Null).await;
    assert_eq!(refused(ninth), no(409, "devices_full"));
}

#[tokio::test]
async fn a_pairing_code_does_not_last() {
    let server = Server::with(|config| config.link_ttl = Duration::from_millis(100)).await;
    let a = server.player("Alpha").await;
    let (_, body) = a.post(&server, "/v1/devices/link-code", Value::Null).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let late = claim(&server, &Player::new(), body["code"].as_str().unwrap(), "Late").await;
    assert_eq!(refused(late), no(403, "bad_link_code"));
}

// ---- saves ----

fn save(data: &[u8]) -> Value {
    json!({
        "data": STANDARD.encode(data), "nonce": "00".repeat(12), "sha256": hex::encode(&Sha256::digest(data)[..]),
    })
}

fn over(mut save: Value, version: u64) -> Value {
    save["if_version"] = json!(version);
    save
}

#[tokio::test]
async fn a_save_is_the_same_on_every_device() {
    let server = Server::with(|config| config.save_rate = free()).await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    let path = format!("/v1/saves/{TITLE_A}/career");
    let largest = vec![7; 2 << 20];

    let (status, view) = a.put(&server, &path, over(save(&largest), 0)).await;
    assert_eq!((status, &view["size"]), (OK, &json!(2 << 20)), "{view}");
    let version = view["version"].as_u64().unwrap();
    let got = a.good(&server, &path).await;
    assert_eq!(STANDARD.decode(got["data"].as_str().unwrap()).unwrap(), largest);
    assert_eq!((&got["nonce"], &got["sha256"]), (&view["nonce"], &view["sha256"]));

    // The second device has not seen the first one's save: neither is lost.
    assert_eq!(refused(a.put(&server, &path, over(save(b"new"), 0)).await), no(409, "version_conflict"));
    let (_, view) = a.put(&server, &path, over(save(b"new"), version)).await;
    assert!(view["version"].as_u64().unwrap() > version);
    assert_eq!(a.put(&server, &path, save(b"without looking")).await.0, OK);

    let list = a.good(&server, "/v1/saves").await;
    assert_eq!((&list["used"], &list["quota"], &list["max_slots"]), (&json!(15), &json!(16 << 20), &json!(32)));
    assert_eq!((&list["saves"][0]["slot"], list["saves"][0].get("data")), (&json!("career"), None));

    // Another player's saves are not there.
    assert_eq!(b.get(&server, &path).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.delete(&server, &path).await, StatusCode::NOT_FOUND);

    let mut bad = save(b"x");
    bad["sha256"] = json!("00".repeat(32));
    assert_eq!(refused(a.put(&server, &path, bad).await), no(400, "bad_hash"));
    let mut bad = save(b"x");
    bad["nonce"] = json!("00");
    assert_eq!(refused(a.put(&server, &path, bad).await), no(400, "bad_save"));
    let mut bad = save(b"x");
    bad["data"] = json!("***");
    assert_eq!(refused(a.put(&server, &path, bad).await), no(400, "bad_save"));
    assert_eq!(refused(a.put(&server, &path, save(&vec![7; (2 << 20) + 1])).await), no(413, "save_too_large"));
    assert_eq!(refused(a.put(&server, &format!("/v1/saves/{TITLE_A}/..%2Fx"), save(b"x")).await), no(400, "bad_name"));

    assert_eq!(a.delete(&server, &path).await, NO_CONTENT);
    assert_eq!(a.get(&server, &path).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn saves_have_an_end() {
    let server = Server::with(|config| {
        config.save_rate = free();
        config.saves_total = 40 << 20;
    })
    .await;
    let (a, b, c) = (server.player("Alpha").await, server.player("Bravo").await, server.player("Charlie").await);
    let slot = |n: usize| format!("/v1/saves/{TITLE_A}/slot{n}");
    for n in 0..32 {
        assert_eq!(a.put(&server, &slot(n), save(b"small")).await.0, OK);
    }
    assert_eq!(refused(a.put(&server, &slot(32), save(b"small")).await), no(409, "saves_full"));
    // One that is there already can still be stored.
    assert_eq!(a.put(&server, &slot(31), save(b"other")).await.0, OK);

    let large = save(&vec![1; 2 << 20]);
    for player in [&b, &c] {
        for n in 0..8 {
            assert_eq!(player.put(&server, &slot(n), large.clone()).await.0, OK);
        }
        assert_eq!(refused(player.put(&server, &slot(8), save(b"x")).await), no(409, "saves_full"));
    }
    let d = server.player("Delta").await;
    for n in 0..3 {
        assert_eq!(d.put(&server, &slot(n), large.clone()).await.0, OK);
    }
    assert_eq!(refused(d.put(&server, &slot(3), large).await), no(507, "storage_full"));

    let server = Server::with(|config| config.saves = false).await;
    let a = server.player("Alpha").await;
    assert_eq!(refused(a.get(&server, "/v1/saves").await), no(403, "saves_disabled"));
    assert_eq!(refused(a.put(&server, &slot(0), save(b"x")).await), no(403, "saves_disabled"));
}

// ---- the web pages ----

async fn page(server: &Server, path: &str) -> (u16, reqwest::header::HeaderMap, String) {
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let answer = client.get(format!("http://{}{path}", server.address)).send().await.unwrap();
    (answer.status().as_u16(), answer.headers().clone(), answer.text().await.unwrap())
}

#[tokio::test]
async fn the_web_pages_are_off_until_asked_for() {
    let server = Server::start().await;
    for path in ["/", "/u/AAAA-BBBB", "/games/fffe0001", "/style.css", "/app.js"] {
        assert_eq!(page(&server, path).await.0, 404, "{path}");
    }
}

#[tokio::test]
async fn the_web_pages_show_what_a_stranger_may_see() {
    let server = Server::with(|config| {
        config.web = true;
        config.web_rate = free();
        config.titles = examples();
    })
    .await;
    let a = server.player("Alpha").await;
    let (mut socket, _) = a.connect(&server).await;
    let script = "<script>alert(1)</script>";
    a.patch(&server, "/v1/profile", json!({ "motto": script, "bio": "\"><img src=x>" })).await;
    socket.say(playing(TITLE_B, script, None)).await;
    socket.quiet().await;
    a.post(&server, "/v1/achievements/unlock", json!({ "title_id": EXAMPLE, "id": 1 })).await;
    a.post(&server, &format!("/v1/leaderboards/{EXAMPLE}/drift.best"), json!({ "score": 4321 })).await;
    let mut open = lobby(EXAMPLE, "race");
    open["label"] = json!(script);
    let (_, open) = a.post(&server, "/v1/lobbies", open).await;

    let (status, headers, home) = page(&server, "/").await;
    assert_eq!(status, 200);
    let policy = headers["content-security-policy"].to_str().unwrap();
    assert!(policy.starts_with("default-src 'none'") && !policy.contains("unsafe"), "{policy}");
    assert!(home.contains("Example Racer") && home.contains("Alpha"));
    assert!(!home.contains(&a.code) && !home.contains("relay-token"));

    let (status, _, card) = page(&server, &format!("/u/{}", a.code)).await;
    assert_eq!(status, 200);
    assert!(card.contains("&lt;script&gt;") && card.contains("Green Light"));
    let (status, _, game) = page(&server, &format!("/games/{EXAMPLE}?board=drift.best")).await;
    assert!(status == 200 && game.contains("4321") && !game.contains("The Long Way Round"));
    for html in [&home, &card, &game] {
        assert!(!html.contains("<script>") && !html.contains("<img"));
        assert!(!html.contains(open["lobby_id"].as_str().unwrap()) && !html.contains(&a.xuid));
    }

    let typed = a.code.to_lowercase().replace('-', "");
    let (status, headers, _) = page(&server, &format!("/u?code={typed}")).await;
    assert_eq!((status, headers["location"].to_str().unwrap()), (303, format!("u/{}", a.code).as_str()));
    for path in ["/u/ZZZZ-ZZZZ", "/games/fffe0009", "/u?code=%3Cscript%3E"] {
        let (status, _, html) = page(&server, path).await;
        assert!((status == 404 || status == 400) && !html.contains("<script>"), "{path}: {status}");
    }
    assert_eq!(page(&server, "/style.css").await.1["content-type"], "text/css; charset=utf-8");

    // One who appears offline does so here as well.
    let online = |html: &str| html.split("id=\"online\">").nth(1).unwrap().split('<').next().unwrap().to_owned();
    assert_eq!(online(&home), "1");
    a.patch(&server, "/v1/profile", json!({ "appearance": "appear_offline" })).await;
    let health = server.call(Method::GET, "/health", None, None).await.1;
    assert_eq!(online(&page(&server, "/").await.2), health["online"].to_string());
}

// ---- a server that ran v0.1 ----

/// The database as v0.1 made it, with players in it.
struct Old {
    config: Config,
    a: Player,
    b: Player,
    c: Player,
    token_key: [u8; 32],
}

const PARTY: &str = "00112233445566778899aabbccddeeff";

fn old_database() -> Old {
    let database = format!("{}/{}.db", env!("CARGO_TARGET_TMPDIR"), hex::encode(random::<8>()));
    let db = rusqlite::Connection::open(&database).unwrap();
    db.pragma_update(None, "journal_mode", "wal").unwrap();
    db.execute_batch(include_str!("v01.sql")).unwrap();
    db.pragma_update(None, "user_version", 1).unwrap();
    let token_key: [u8; 32] = random();
    db.execute("INSERT INTO meta VALUES ('token_key', ?1)", [token_key]).unwrap();

    let id = |player: &Player| i64::from_str_radix(&player.expected_xuid(), 16).unwrap();
    let join = |gamertag: &str| {
        let mut player = Player::new();
        let key = auth::PublicKey::parse(&hex::encode(player.public_key(false))).unwrap();
        (player.xuid, player.code) = (player.expected_xuid(), key.friend_code(0));
        db.execute(
            "INSERT INTO users VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![id(&player), &key.bytes[..], player.code, gamertag],
        )
        .unwrap();
        player
    };
    let (a, b, c) = (join("Alpha"), join("Bravo"), join("Charlie"));
    for (sql, x, y) in [
        ("INSERT INTO friends VALUES (?1, ?2)", &a, &b),
        ("INSERT INTO friends VALUES (?1, ?2)", &b, &a),
        ("INSERT INTO friend_requests VALUES (?1, ?2)", &c, &a),
        ("INSERT INTO blocks VALUES (?1, ?2)", &b, &c),
    ] {
        db.execute(sql, [id(x), id(y)]).unwrap();
    }
    db.execute(
        "INSERT INTO parties VALUES (?1, ?2, 1, 5, ?3, 65539, 0, ?4)",
        rusqlite::params![PARTY, id(&a), 0xfffe_0001_u32, hex::decode(session(9)).unwrap()],
    )
    .unwrap();
    for member in [&a, &b] {
        db.execute("INSERT INTO party_members (party, xuid) VALUES (?1, ?2)", rusqlite::params![PARTY, id(member)])
            .unwrap();
    }
    let config = Config { database: database.into(), audience: AUDIENCE.into(), ..Config::default() };
    Old { config, a, b, c, token_key }
}

/// Everything v0.1 kept, as text.
fn v01_contents(path: &std::path::Path) -> Vec<String> {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut rows = Vec::new();
    for sql in [
        "SELECT key, hex(value) FROM meta WHERE key = 'token_key'",
        "SELECT xuid, hex(public_key) || friend_code || gamertag FROM users ORDER BY xuid",
        "SELECT sender, recipient FROM friend_requests ORDER BY 1, 2",
        "SELECT xuid, friend FROM friends ORDER BY 1, 2",
        "SELECT xuid, blocked FROM blocks ORDER BY 1, 2",
        "SELECT id, leader || open || revision || title_id || network_version || find_game || hex(xsession_info)
         FROM parties ORDER BY 1",
        "SELECT joined, party || xuid FROM party_members ORDER BY 1",
    ] {
        let mut query = db.prepare(sql).unwrap();
        let text = |value: rusqlite::types::Value| format!("{value:?}");
        let found = query.query_map([], |row| Ok(format!("{} {}", text(row.get(0)?), text(row.get(1)?)))).unwrap();
        rows.extend(found.map(Result::unwrap));
    }
    rows
}

fn versions(path: &std::path::Path) -> (i64, String) {
    let db = rusqlite::Connection::open(path).unwrap();
    let kept = "SELECT CAST(value AS TEXT) FROM meta WHERE key = 'schema_version'";
    (
        db.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap(),
        db.query_row(kept, [], |row| row.get(0)).unwrap(),
    )
}

#[tokio::test]
async fn a_v0_1_database_is_brought_up_to_date() {
    let Old { config, mut a, b, mut c, token_key } = old_database();
    let before = v01_contents(&config.database);
    assert_eq!(before.len(), 1 + 3 + 1 + 2 + 1 + 1 + 2);

    // Opened again and again, it is changed once.
    for _ in 0..3 {
        drop(App::new(config.clone()).unwrap());
        assert_eq!(v01_contents(&config.database), before);
        assert_eq!(versions(&config.database), (2, "2".into()));
    }

    // A token v0.1 gave out before the upgrade is still good after it.
    let expires = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 600;
    let claims = format!("v1.{}.{expires}", a.xuid);
    a.token = format!("{claims}.{}", hex::encode(hmac_sha256(&token_key, claims.as_bytes())));

    let server = Server::run(config).await;
    let me = a.good(&server, "/v1/me").await;
    assert_eq!((&me["xuid"], &me["friend_code"], &me["gamertag"]), (&json!(a.xuid), &json!(a.code), &json!("Alpha")));
    let (_socket, hello) = a.connect(&server).await;
    assert_eq!(hello["friends"][0]["xuid"], b.xuid);
    assert_eq!(hello["incoming"][0]["xuid"], c.xuid);
    assert_eq!((&hello["party"]["id"], &hello["party"]["revision"]), (&json!(PARTY), &json!(5)));
    assert_eq!(hello["party"]["members"].as_array().unwrap().len(), 2);

    // And the key signs in to the same account, which can do all that is new.
    let (xuid, code) = (c.xuid.clone(), c.code.clone());
    let signed = c.sign_in(&server).await;
    assert_eq!((&signed["new"], &c.xuid, &c.code), (&json!(false), &xuid, &code));
    let card = c.good(&server, "/v1/profile").await;
    assert_eq!((&card["created_at"], &card["motto"]), (&Value::Null, &json!("")));
    assert_eq!(c.good(&server, "/v1/devices").await["devices"][0]["current"], true);
    a.post(&server, "/v1/friends/accept", json!({ "xuid": c.xuid })).await;
    assert_eq!(a.post(&server, "/v1/messages", json!({ "to": c.xuid, "text": "New!" })).await.0, OK);
}

#[tokio::test]
async fn a_restored_dump_and_a_newer_file_are_known_for_what_they_are() {
    // What .dump leaves out, for a file of either version.
    let Old { config, .. } = old_database();
    let before = v01_contents(&config.database);
    let forget = |version: i64| {
        let db = rusqlite::Connection::open(&config.database).unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
    };
    for _ in 0..2 {
        forget(0);
        drop(App::new(config.clone()).unwrap());
        assert_eq!((v01_contents(&config.database), versions(&config.database)), (before.clone(), (2, "2".into())));
    }
    forget(3);
    assert!(App::new(config.clone()).is_err());
    assert_eq!(v01_contents(&config.database), before);
}

/// RFC 2104, computed independently of the server.
fn hmac_sha256(key: &[u8; 32], message: &[u8]) -> [u8; 32] {
    let pad = |with: u8| {
        let mut block = [with; 64];
        block.iter_mut().zip(key).for_each(|(pad, key)| *pad ^= key);
        block
    };
    let inner = Sha256::new().chain_update(pad(0x36)).chain_update(message).finalize();
    Sha256::new().chain_update(pad(0x5c)).chain_update(inner).finalize().into()
}
