//! The edge cases of linked devices: what keeps a key from being linked, how
//! long a code lasts, and what a name of the very greatest length says.

use super::*;

/// An error answer in one value.
fn refused((status, body): (StatusCode, Value)) -> (u16, String) {
    (status.as_u16(), code(&body).to_owned())
}

fn no(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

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

#[tokio::test]
async fn a_code_is_only_of_the_key_that_asks_now() {
    let server = Server::start().await;
    let a = server.player("Alpha").await;
    let code = a.post(&server, "/v1/devices/link-code", Value::Null).await.1["code"].as_str().unwrap().to_owned();
    let newcomer = Player::new();
    // A label of the very greatest length is kept, and one that turns the text
    // around is refused.
    let longest = "x".repeat(32);
    let (status, body) = claim(&server, &newcomer, &code, &longest).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let devices = a.get(&server, "/v1/devices").await.1;
    let label = devices["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["current"] == false)
        .map(|d| d["label"].as_str().unwrap().to_owned());
    assert_eq!(label.as_deref(), Some(longest.as_str()));
    assert_eq!(
        refused(
            claim(
                &server,
                &Player::new(),
                a.post(&server, "/v1/devices/link-code", Value::Null).await.1["code"].as_str().unwrap(),
                "r\u{202e}ce"
            )
            .await
        ),
        no(400, "bad_text")
    );
    // The code that was used is gone: another key is not linked by it.
    assert_eq!(refused(claim(&server, &Player::new(), &code, "Again").await), no(403, "bad_link_code"));
}

#[tokio::test]
async fn a_key_that_signs_in_already_is_not_linked_again() {
    let server = Server::start().await;
    let a = server.player("Alpha").await;
    let b = server.player("Bravo").await;
    let code = b.post(&server, "/v1/devices/link-code", Value::Null).await.1["code"].as_str().unwrap().to_owned();
    // The key of another player already signs in to an account: it is not
    // linked again, but it is not refused for being known.
    assert_eq!(refused(claim(&server, &a, &code, "Phone").await), no(409, "key_in_use"));
}

#[tokio::test]
async fn a_code_that_is_kept_warm_is_issued_again() {
    let server = Server::with(|config| config.link_ttl = Duration::from_millis(100)).await;
    let a = server.player("Alpha").await;
    let (_, first) = a.post(&server, "/v1/devices/link-code", Value::Null).await;
    let code = first["code"].as_str().unwrap().to_owned();
    // Asking again while the first is still warm puts out another code, and
    // only the newest is good.
    let (_, second) = a.post(&server, "/v1/devices/link-code", Value::Null).await;
    assert_ne!(second["code"], code);
    // An empty label is not a name for a device.
    let newcomer = Player::new();
    assert_eq!(refused(claim(&server, &newcomer, &code, "").await), no(400, "bad_text"));
    // A label of one more than the most is refused as well.
    assert_eq!(refused(claim(&server, &newcomer, &code, &"x".repeat(33)).await), no(400, "bad_text"));
}
