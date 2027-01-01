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
