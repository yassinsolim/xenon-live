//! The edge cases of gamer cards: how a player is found, and the lengths and
//! looks of what they write on their card.

use super::*;

/// An error answer in one value.
fn refused((status, body): (StatusCode, Value)) -> (u16, String) {
    (status.as_u16(), code(&body).to_owned())
}

fn no(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

#[tokio::test]
async fn a_player_is_found_as_xuid_or_code_or_not_at_all() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    let decimal = u64::from_str_radix(&b.xuid, 16).unwrap().to_string();
    let lower = b.code.to_lowercase().replace('-', "");
    let mixed = format!(" {}", b.code);
    for typed in [&b.xuid, decimal.as_str(), b.code.as_str(), lower.as_str(), mixed.as_str()] {
        let (status, card) = a.get(&server, &format!("/v1/profiles/{typed}")).await;
        assert_eq!((status, &card["gamertag"]), (StatusCode::OK, &json!("Bravo")), "{typed}");
    }
    // Nothing that could be read two ways is taken for another form.
    assert_eq!(refused(a.get(&server, "/v1/profiles/0000000000000000").await), no(404, "not_found"));
    assert_eq!(refused(a.get(&server, "/v1/profiles/nobody-here").await), no(400, "bad_code"));
    assert_eq!(refused(a.get(&server, "/v1/profiles/zzzz-zzzz").await), no(404, "not_found"));
    assert_eq!(refused(a.get(&server, "/v1/profiles/0009gggggggg0000").await), no(400, "bad_code"));
    // A decimal XUID that is not 16 digits is a code that nobody has.
    let long = format!("{decimal}0");
    assert_eq!(refused(a.get(&server, &format!("/v1/profiles/{long}")).await), no(400, "bad_code"));
    // One's own card, by either name for it.
    let (_, own) = a.get(&server, &format!("/v1/profiles/{}", a.code)).await;
    assert_eq!(own["gamertag"], "Alpha");
    let (_, own) = a.get(&server, &format!("/v1/profiles/{}", a.xuid)).await;
    assert_eq!(own["is_friend"], false);
}

#[tokio::test]
async fn a_card_says_what_is_allowed_and_no_more() {
    let server = Server::start().await;
    let a = server.player("Alpha").await;
    let tag = "Tag 12345678901"; // 15 characters, the most a gamertag holds.
    let (_, card) = a.send(&server, Method::PATCH, "/v1/profile", json!({ "gamertag": tag })).await;
    assert_eq!(card["gamertag"], tag);
    for bad in ["ab", "aaaaaaaaaaaaaaaa", " led", "led ", "two  spaces", "naïve"] {
        let patch = json!({ "gamertag": bad });
        assert_eq!(refused(a.send(&server, Method::PATCH, "/v1/profile", patch).await), no(400, "bad_gamertag"));
    }
    // Text exactly as long as it may be is kept.
    let motto = "m".repeat(64);
    let bio = "b".repeat(256);
    let (_, card) = a.send(&server, Method::PATCH, "/v1/profile", json!({ "motto": motto, "bio": bio })).await;
    assert_eq!((&card["motto"], &card["bio"]), (&json!(motto), &json!(bio)));
    // Empty text clears what was there, and is not refused.
    let (_, card) = a.send(&server, Method::PATCH, "/v1/profile", json!({ "motto": "", "bio": "" })).await;
    assert_eq!((&card["motto"], &card["bio"]), (&json!(""), &json!("")));
    // Neither is text that turns what comes after it around.
    assert_eq!(
        refused(a.send(&server, Method::PATCH, "/v1/profile", json!({ "motto": "a\u{202e}b" })).await),
        no(400, "bad_text")
    );
}

#[tokio::test]
async fn a_blocked_player_sees_a_stranger_and_the_blocker_sees_everything() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    server.friends(&a, &b).await;
    b.send(&server, Method::PATCH, "/v1/profile", json!({ "motto": "Seen", "bio": "Words", "avatar_id": 7 })).await;
    let seen = a.get(&server, &format!("/v1/profiles/{}", b.xuid)).await.1;
    assert_eq!((&seen["motto"], &seen["avatar_id"], &seen["is_friend"]), (&json!("Seen"), &json!(7), &json!(true)));
    a.post(&server, "/v1/friends/block", json!({ "xuid": b.xuid })).await;
    // What the blocked one now sees of the one who blocked them is what a
    // stranger's card would show.
    let seen = b.get(&server, &format!("/v1/profiles/{}", a.xuid)).await.1;
    assert_eq!((&seen["motto"], &seen["bio"], &seen["is_friend"]), (&json!(""), &json!(""), &json!(false)));
    // The block was one-sided: the blocker still sees everything of the other,
    // as a stranger (the block ended the friendship).
    let told = a.get(&server, &format!("/v1/profiles/{}", b.xuid)).await.1;
    assert_eq!((&told["motto"], &told["is_friend"]), (&json!("Seen"), &json!(false)));
}
