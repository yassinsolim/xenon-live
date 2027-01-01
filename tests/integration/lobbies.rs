//! The edge cases of the lobby directory: what gives a lobby away, what keeps
//! it out of a list, and what is left of one when its host is gone.

use super::*;

/// An error answer in one value.
fn refused((status, body): (StatusCode, Value)) -> (u16, String) {
    (status.as_u16(), code(&body).to_owned())
}

fn no(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

fn lobby(title: &str, mode: &str) -> Value {
    json!({
        "title_id": title, "network_version": 7, "mode": mode, "map": "Harbor", "region": "eu",
        "players": 1, "max_players": 8, "join_token": "relay-token",
    })
}

#[tokio::test]
async fn a_private_lobby_is_out_of_the_list_but_of_one_code() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    let mut one = lobby(TITLE_A, "race");
    one["label"] = json!("First");
    a.post(&server, "/v1/lobbies", one).await;
    let mut two = lobby(TITLE_A, "race");
    two["map"] = json!("Night");
    two["joinable"] = json!(false);
    let (_, view) = b.post(&server, "/v1/lobbies", two).await;
    let id = view["lobby_id"].as_str().unwrap().to_owned();
    let code = view["lobby_code"].as_str().unwrap().to_owned();
    // The newest stands first, and a host is told nothing of their own lobby.
    let rows = a.get(&server, "/v1/lobbies").await.1["lobbies"].as_array().unwrap().to_vec();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["lobby_id"], id.as_str());
    b.send(&server, Method::PATCH, &format!("/v1/lobbies/{id}"), json!({ "private": true })).await;
    let rows = a.get(&server, "/v1/lobbies").await.1["lobbies"].as_array().unwrap().to_vec();
    assert_eq!(rows.len(), 1);
    assert!(rows.iter().all(|row| row["lobby_code"].as_str() != Some(code.as_str())));
    // Another lobby of the same host takes the place of their last one.
    a.post(&server, "/v1/lobbies", lobby(TITLE_A, "race")).await;
    let list = a.get(&server, "/v1/lobbies").await.1;
    assert_eq!(list["lobbies"].as_array().unwrap().len(), 1);
    assert_eq!(refused(a.get(&server, "/v1/lobbies?joinable=maybe").await), no(400, "bad_request"));
}

#[tokio::test]
async fn a_lobby_is_reachable_by_its_code_while_its_host_keeps_it() {
    let server = Server::start().await;
    let (a, b, c) = (server.player("Alpha").await, server.player("Bravo").await, server.player("Charlie").await);
    let (_, view) = a.post(&server, "/v1/lobbies", lobby(TITLE_A, "race")).await;
    let id = view["lobby_id"].as_str().unwrap().to_owned();
    let code = view["lobby_code"].as_str().unwrap().to_owned();
    // Any case and any dash: the code is read as it is typed.
    let typed = code.replace('-', "").to_lowercase().replace('o', "0");
    let (_, found) = c.get(&server, &format!("/v1/lobbies/code/{}", typed)).await;
    assert_eq!(found["lobby_id"], id);
    let (_, found) = c.get(&server, &format!("/v1/lobbies/code/{}", code)).await;
    assert_eq!(found["lobby_id"], id);
    // A code that is not of this alphabet is refused, not sought, and one of
    // the alphabet that opens no lobby is simply not there.
    assert_eq!(refused(c.get(&server, "/v1/lobbies/code/0000-0000").await), no(404, "not_found"));
    assert_eq!(refused(c.get(&server, "/v1/lobbies/code/o").await), no(400, "bad_code"));
    // A second lobby by the same host closes the first one's place.
    a.post(&server, "/v1/lobbies", lobby(TITLE_B, "race")).await;
    assert_eq!(refused(c.get(&server, &format!("/v1/lobbies/code/{code}")).await).0, 404);
    // The one who finds it is told what the relay token is, and nothing of
    // where the host is.
    assert!(found["xsession_info"].is_null());
    assert!(found["join_token"].is_null() || found["join_token"] == "relay-token");
    // What a host opens last of their own lobbies is what a stranger sees.
    let (_, view) = b.get(&server, "/v1/lobbies").await;
    assert_eq!(view["lobbies"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_lobby_of_a_blocked_host_is_not_found_by_anyone() {
    let server = Server::start().await;
    let (a, b, c) = (server.player("Alpha").await, server.player("Bravo").await, server.player("Charlie").await);
    let (_, view) = a.post(&server, "/v1/lobbies", lobby(TITLE_A, "race")).await;
    let code = view["lobby_code"].as_str().unwrap().to_owned();
    c.post(&server, "/v1/friends/block", json!({ "xuid": a.xuid })).await;
    let blocked = format!("/v1/lobbies/code/{}", code);
    assert_eq!(c.get(&server, &blocked).await.0, StatusCode::NOT_FOUND);
    // Only the one who is blocked is kept away: another sees it still.
    assert_eq!(b.get(&server, &blocked).await.0, StatusCode::OK);
    // A lobby that is made private is still found by its code.
    a.send(
        &server,
        Method::PATCH,
        &format!("/v1/lobbies/{}", view["lobby_id"].as_str().unwrap()),
        json!({ "private": true }),
    )
    .await;
    assert_eq!(b.get(&server, &blocked).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_lobby_is_kept_to_what_it_may_say() {
    let server = Server::start().await;
    let a = server.player("Alpha").await;
    // A label of the very greatest length is kept, and one that turns the text
    // around is refused.
    let mut good = lobby(TITLE_A, "race");
    good["label"] = json!("l".repeat(64));
    assert_eq!(a.post(&server, "/v1/lobbies", good).await.0, StatusCode::OK);
    let mut bad = lobby(TITLE_A, "race");
    bad["mode"] = json!("r\u{202e}ce");
    assert_eq!(refused(a.post(&server, "/v1/lobbies", bad).await), no(400, "bad_text"));
    // A lobby that is asked for over and over is not there twice: one host has
    // one lobby.
    let mut hosts = Vec::new();
    for n in 0..3 {
        hosts.push(server.player(&format!("Host {n}")).await);
    }
    for host in &hosts {
        host.post(&server, "/v1/lobbies", lobby(TITLE_A, "race")).await;
    }
    let list = a.get(&server, "/v1/lobbies").await.1;
    assert_eq!(list["lobbies"].as_array().unwrap().len(), 4);
}
