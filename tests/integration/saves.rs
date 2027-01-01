//! The edge cases of saves: what a nonce may be, how a version is made, and
//! what the greatest save that is kept is.

use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

/// An error answer in one value.
fn refused((status, body): (StatusCode, Value)) -> (u16, String) {
    (status.as_u16(), code(&body).to_owned())
}

fn no(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

fn free() -> Rate {
    Rate { burst: 1e6, per_minute: 1e6 }
}

/// `save` with the version it was read from.
fn over(mut save: Value, version: u64) -> Value {
    save["if_version"] = json!(version);
    save
}

/// What is put, with every field it takes.
async fn put(player: &Player, server: &Server, path: &str, body: Value) -> (StatusCode, Value) {
    player.send(server, Method::PUT, path, body).await
}

fn save(data: &[u8]) -> Value {
    json!({
        "data": STANDARD.encode(data), "nonce": "00".repeat(12), "sha256": hex::encode(&Sha256::digest(data)[..]),
    })
}

#[tokio::test]
async fn a_nonce_is_of_twelve_to_twentyfour_bytes() {
    let server = Server::with(|config| config.save_rate = free()).await;
    let a = server.player("Alpha").await;
    let path = format!("/v1/saves/{TITLE_A}/career");

    // Twelve and twenty-four are the very smallest and the very greatest.
    let mut given = save(b"x");
    given["nonce"] = json!("00".repeat(12));
    let (status, view) = put(&a, &server, &path, given).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let first = view["version"].as_u64().unwrap();
    let mut given = save(b"x");
    given["nonce"] = json!("00".repeat(24));
    let (_, view) = put(&a, &server, &path, over(given, first)).await;
    assert_eq!(view["nonce"], json!("00".repeat(24)));
    assert!(view["version"].as_u64().unwrap() > first, "the version goes up");
    for length in [11, 25] {
        let mut given = save(b"x");
        given["nonce"] = json!("00".repeat(length));
        assert_eq!(refused(put(&a, &server, &path, given).await), no(400, "bad_save"));
    }
    // A nonce that is not hexadecimal is refused.
    let mut given = save(b"x");
    given["nonce"] = json!("zz".repeat(12));
    assert_eq!(refused(put(&a, &server, &path, given).await), no(400, "bad_save"));
}

#[tokio::test]
async fn a_version_is_made_of_the_clock_and_the_one_before() {
    let server = Server::with(|config| config.save_rate = free()).await;
    let a = server.player("Alpha").await;
    let path = format!("/v1/saves/{TITLE_A}/career");
    let (_, view) = put(&a, &server, &path, save(b"one")).await;
    let first = view["version"].as_u64().unwrap();
    // Without an `if_version` a save is kept: the version goes up by one at
    // the very least, even when the clock has not moved.
    let (_, view) = put(&a, &server, &path, save(b"two")).await;
    let second = view["version"].as_u64().unwrap();
    assert!(second > first, "the second version is made after the first");
    // The version that was read back is the one that is sent.
    let got = a.get(&server, &path).await.1;
    assert_eq!(got["version"], view["version"]);
    // A save that is put in a slot that is free starts from one: what was kept
    // of another slot is not its version.
    let (_, view) = put(&a, &server, &path.replace("career", "second"), save(b"three")).await;
    let third = view["version"].as_u64().unwrap();
    // A fresh slot is made of the clock: no version is ever smaller.
    assert!(third >= second, "the version is made of the clock: it never goes back");
    assert_ne!(third, first, "a new slot is not made of the version of another");
}
