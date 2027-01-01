//! The edge cases of the web pages: what a code that is typed is turned into,
//! and what the pages tell the browser to keep away.

use super::*;

fn free() -> Rate {
    Rate { burst: 1e6, per_minute: 1e6 }
}

async fn patch(player: &Player, server: &Server, body: Value) -> (StatusCode, Value) {
    player.send(server, Method::PATCH, "/v1/profile", body).await
}

/// A page without following where it points.
async fn page(server: &Server, path: &str) -> (u16, reqwest::header::HeaderMap, String) {
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let answer = client.get(format!("http://{}{path}", server.address)).send().await.unwrap();
    (answer.status().as_u16(), answer.headers().clone(), answer.text().await.unwrap())
}

#[tokio::test]
async fn a_card_of_a_code_that_is_typed_loosely() {
    let server = Server::with(|config| {
        config.web = true;
        config.web_rate = free();
    })
    .await;
    let a = server.player("Alpha").await;
    // The same code as every answer has it, typed in any way it may be read.
    let typed = a.code.to_lowercase().replace('-', "").replace('0', "o");
    let (status, headers, _) = page(&server, &format!("/u?code={typed}")).await;
    assert_eq!((status, headers["location"].to_str().unwrap()), (303, format!("u/{}", a.code).as_str()));
    // A code that is put in the path itself is turned around the same way.
    let (status, _, _) = page(&server, &format!("/u/{}", a.code)).await;
    assert_eq!(status, 200);
    // What is not a code at all is not an error page with the code in it.
    for typed in ["%3Cscript%3E", "!!!!-!!!!", "1234567890"] {
        let (status, _, html) = page(&server, &format!("/u?code={typed}")).await;
        assert_eq!(status, 400, "{typed}");
        assert!(!html.contains("<script>"), "{typed}");
    }
    // A code of nobody is not found, and the card of one is not leaked into
    // the page that asks for another.
    let (status, _, not_found) = page(&server, "/u/ZZZZ-ZZZZ").await;
    assert_eq!(status, 404);
    assert!(!not_found.contains(&a.code));
}

#[tokio::test]
async fn the_browser_is_told_to_keep_everything_off() {
    let server = Server::with(|config| {
        config.web = true;
        config.web_rate = free();
    })
    .await;
    let a = server.player("Alpha").await;
    let (status, headers, card) = page(&server, &format!("/u/{}", a.code)).await;
    assert_eq!(status, 200);
    // The policy is on every page, and the card carries its own root.
    assert_eq!(
        headers["content-security-policy"].to_str().unwrap(),
        "default-src 'none'; style-src 'self'; script-src 'self'; connect-src 'self'; img-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"
    );
    assert!(headers["referrer-policy"].to_str().unwrap().contains("no-referrer"));
    assert_eq!(headers["x-content-type-options"].to_str().unwrap(), "nosniff");
    assert!(card.contains(&a.code));
    // The style and the script are only what they say they are.
    for (path, kind) in [("/style.css", "text/css"), ("/app.js", "text/javascript")] {
        let (status, headers, _) = page(&server, path).await;
        assert_eq!((status, headers["content-type"].to_str().unwrap()), (200, &*format!("{kind}; charset=utf-8")));
        assert_eq!(headers["x-content-type-options"].to_str().unwrap(), "nosniff");
    }
}

#[tokio::test]
async fn a_motto_of_the_very_greatest_length_is_shown() {
    let server = Server::with(|config| {
        config.web = true;
        config.web_rate = free();
    })
    .await;
    let a = server.player("Alpha").await;
    let longest = "é".repeat(64);
    patch(&a, &server, json!({ "motto": longest })).await;
    let (_, _, card) = page(&server, &format!("/u/{}", a.code)).await;
    assert!(card.contains("é".repeat(64).as_str()));
    // What a friend code looks like in the page is only the code of the one
    // the page is of.
    assert!(card.contains("friend-code"));
}

#[tokio::test]
async fn two_cards_are_compared_and_only_codes_that_were_given_are_shown() {
    let server = Server::with(|config| {
        config.web = true;
        config.web_rate = free();
    })
    .await;
    let (a, b) = (server.player("Alpha").await, server.player("Beta").await);
    for (player, id) in [(&a, 1), (&a, 2), (&b, 2)] {
        let unlock = json!({ "title_id": TITLE_A, "id": id, "gamerscore": 10 });
        assert_eq!(player.send(&server, Method::POST, "/v1/achievements/unlock", unlock).await.0, StatusCode::OK);
    }
    let (status, _, both) = page(&server, &format!("/compare?a={}&b={}", a.code, b.code.to_lowercase())).await;
    assert_eq!(status, 200);
    assert!(both.contains("Alpha") && both.contains("Beta"));
    assert_eq!(both.matches("class=\"good\"").count(), 3);
    assert_eq!(both.matches("Locked").count(), 1);
    assert_eq!(page(&server, &format!("/compare?a={0}&b={0}", a.code)).await.0, 400);
    assert_eq!(page(&server, &format!("/compare?a={}&b=0000-0000", a.code)).await.0, 404);
    assert_eq!(page(&server, "/compare").await.0, 400);

    // Who set a score is listed by name; the friend code stays theirs to give.
    let path = format!("/v1/leaderboards/{TITLE_A}/wins");
    assert!(!page(&server, "/").await.2.contains("Alpha"));
    let (status, answer) = a.send(&server, Method::POST, &path, json!({ "score": 5 })).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let home = page(&server, "/").await.2;
    assert!(home.contains("Alpha") && !home.contains(&a.code));
    patch(&a, &server, json!({ "appearance": "appear_offline" })).await;
    assert!(!page(&server, "/").await.2.contains("Alpha"));
}

#[tokio::test]
async fn a_card_leaves_out_what_was_only_played_hidden() {
    let server = Server::with(|config| {
        config.web = true;
        config.web_rate = free();
    })
    .await;
    let a = server.player("Alpha").await;
    let unlock = |title: &str| json!({ "title_id": title, "id": 1, "gamerscore": 10 });
    a.post(&server, "/v1/achievements/unlock", unlock(TITLE_A)).await;
    patch(&a, &server, json!({ "appearance": "appear_offline" })).await;
    a.post(&server, "/v1/achievements/unlock", unlock(TITLE_B)).await;
    let card = page(&server, &format!("/u/{}", a.code)).await.2.to_lowercase();
    assert!(card.contains(TITLE_A) && !card.contains(TITLE_B), "{card}");
}

#[tokio::test]
async fn the_showcase_can_only_be_looked_at() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let service = router(xenon_live::demo::app().unwrap()).into_make_service_with_connect_info::<SocketAddr>();
    let serve = tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    let http = reqwest::Client::new();
    // Every link of every page leads to a page.
    let mut pages = vec![format!("{root}/")];
    let mut at = 0;
    while at < pages.len() {
        let answer = http.get(&pages[at]).send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::OK, "{}", pages[at]);
        let from = answer.url().clone();
        for link in answer.text().await.unwrap().split("<a ").skip(1) {
            let href = link.split("href=\"").nth(1).unwrap().split('"').next().unwrap().replace("&amp;", "&");
            let mut to = from.join(&href).unwrap();
            to.set_fragment(None);
            if !pages.contains(&to.to_string()) {
                pages.push(to.to_string());
            }
        }
        at += 1;
    }
    assert!(pages.len() > 8 + 3, "{pages:?}");
    for path in ["/v1/auth/challenge", "/v1/auth/verify", "/v1/achievements/unlock"] {
        let answer = http.post(format!("{root}{path}")).json(&json!({})).send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{path}");
    }
    serve.abort();
}

#[tokio::test]
async fn the_clients_of_mw2_social_sign_in_only_where_they_may() {
    for allowed in [false, true] {
        let server = Server::with(|config| config.mw2_auth = allowed).await;
        let player = Player::new();
        let sign = |message: String| {
            let signature: Signature = player.key.sign(message.as_bytes());
            hex::encode(signature.to_bytes())
        };
        let xuid = player.expected_xuid();
        let key = hex::encode(player.public_key(false));
        let nonce = server.nonce().await;
        let old = sign(format!("mw2-social-auth-v1\n{AUDIENCE}\n{nonce}\n{xuid}"));
        let (status, body) = server.verify(&nonce, &key, &old).await;
        assert_eq!(status == StatusCode::OK, allowed, "{body}");
        // For another server, it is good for nothing.
        let nonce = server.nonce().await;
        let elsewhere = sign(format!("mw2-social-auth-v1\nelsewhere.test\n{nonce}\n{xuid}"));
        assert_ne!(server.verify(&nonce, &key, &elsewhere).await.0, StatusCode::OK);
    }
}
