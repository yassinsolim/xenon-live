//! The edge cases of messages: the very longest text that is kept, the oldest
//! read that is forgotten, and what an unread count is of.

use super::*;

fn free() -> Rate {
    Rate { burst: 1e6, per_minute: 1e6 }
}

/// An error answer in one value.
fn refused((status, body): (StatusCode, Value)) -> (u16, String) {
    (status.as_u16(), code(&body).to_owned())
}

fn no(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

#[tokio::test]
async fn the_last_of_what_was_read_is_what_is_kept() {
    let server = Server::with(|config| config.message_rate = free()).await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    server.friends(&a, &b).await;
    let to = |who: &Player, text: &str| json!({ "to": who.xuid, "text": text });
    let path = "/v1/messages";
    for n in 0..101 {
        let text = format!("Read {n:03}");
        a.post(&server, path, to(&b, &text)).await;
        // An inbox of fifty unread is full: what was read makes room for more.
        let inbox = b.get(&server, path).await.1;
        let id = inbox["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|one| !one["read"].as_bool().unwrap_or(true))
            .map(|one| one["id"].as_str().unwrap().to_owned());
        let Some(id) = id else { continue };
        b.post(&server, &format!("{path}/{id}/read"), Value::Null).await;
    }
    let read_n = |n: usize, inbox: Value| {
        inbox["messages"].as_array().unwrap().iter().find(|one| one["text"] == format!("Read {n:03}")).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // Reading one keeps the hundred most recent that were read, with the
    // oldest of them put out of the way.
    let probe = b.get(&server, path).await.1;
    let id = read_n(100, probe);
    assert_eq!(b.post(&server, &format!("{path}/{id}/read"), Value::Null).await.0, StatusCode::NO_CONTENT);
    // It was read now: what was read before is not told again as unread.
    let inbox = b.get(&server, path).await.1;
    assert_eq!(inbox["unread"], 0, "everything was read");
    assert_eq!(inbox["messages"].as_array().unwrap().len(), 100, "only the newest are kept");
    // The oldest of what was read is not kept forever: reading more of them
    // puts it out of the way, past the hundred most recent that were read.
    for _ in 0..150 {
        let inbox = b.get(&server, path).await.1;
        if inbox["unread"].as_i64().unwrap_or(1) == 0 {
            break;
        }
        let id = inbox["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|one| !one["read"].as_bool().unwrap_or(true))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        b.post(&server, &format!("{path}/{id}/read"), Value::Null).await;
    }
    let inbox = b.get(&server, path).await.1;
    let rows = inbox["messages"].as_array().unwrap();

    assert!(!rows.iter().any(|one| one["text"] == "Read 000"), "the first of what was read is not kept forever");
    assert!(rows.iter().any(|one| one["text"] == "Read 100"), "the newest read is kept");
}

#[tokio::test]
async fn a_text_of_the_very_greatest_length_is_kept() {
    let server = Server::with(|config| config.message_rate = free()).await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    server.friends(&a, &b).await;
    let to = |who: &Player, text: &str| json!({ "to": who.xuid, "text": text });
    let path = "/v1/messages";
    let longest = "a".repeat(256);
    a.post(&server, path, to(&b, &longest)).await;
    let inbox = b.get(&server, path).await.1;
    assert_eq!(inbox["messages"][0]["text"], longest);
    // One more than the most is refused, as is an empty one.
    assert_eq!(refused(a.post(&server, path, to(&b, &"a".repeat(257))).await), no(400, "bad_text"));
    assert_eq!(refused(a.post(&server, path, to(&b, "")).await), no(400, "bad_text"));
    // A text of the marks that turn writing around is refused.
    assert_eq!(refused(a.post(&server, path, to(&b, "a\u{202b}b")).await), no(400, "bad_text"));
}

#[tokio::test]
async fn an_unread_count_is_of_what_is_there_still() {
    let server = Server::with(|config| config.message_rate = free()).await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    server.friends(&a, &b).await;
    let to = |who: &Player, text: &str| json!({ "to": who.xuid, "text": text });
    let path = "/v1/messages";
    a.post(&server, path, to(&b, "One")).await;
    let id = b.get(&server, path).await.1["messages"][0]["id"].as_str().unwrap().to_owned();
    // What is deleted is neither read nor unread.
    b.delete(&server, &format!("{path}/{id}")).await;
    let inbox = b.get(&server, path).await.1;
    assert_eq!((&inbox["unread"], &inbox["messages"]), (&json!(0), &json!([])));
    // A second reading of what was read says nothing more of it.
    a.post(&server, path, to(&b, "Two")).await;
    let id = b.get(&server, path).await.1["messages"][0]["id"].as_str().unwrap().to_owned();
    b.post(&server, &format!("{path}/{id}/read"), Value::Null).await;
    b.post(&server, &format!("{path}/{id}/read"), Value::Null).await;
    let inbox = b.get(&server, path).await.1;
    assert_eq!((&inbox["unread"], &inbox["messages"][0]["read"]), (&json!(0), &json!(true)));
}
