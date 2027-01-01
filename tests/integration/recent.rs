//! The edge cases of recent players: who is said to have met whom, what is
//! done with a meeting that is said again, and what a block takes away.

use super::*;

#[tokio::test]
async fn a_meeting_said_again_is_the_same_one_later() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    let met = |xuids: Value| json!({ "title_id": TITLE_A, "xuids": xuids });
    let path = "/v1/recent-players";
    a.post(&server, path, met(json!([b.xuid]))).await;
    let first = a.get(&server, path).await.1["players"][0]["met_at"].as_i64().unwrap();
    // Saying it again is not a second meeting: met_at is put to the later time.
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    a.post(&server, path, met(json!([b.xuid]))).await;
    let list = a.get(&server, path).await.1;
    let rows = list["players"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{list}");
    assert!(rows[0]["met_at"].as_i64().unwrap() > first, "{first}");
    // Whoever is met is not told of it.
    assert_eq!(b.get(&server, path).await.1["players"], json!([]));
}

#[tokio::test]
async fn what_one_block_takes_away_the_end_of_it_brings_back() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    let met = |xuids: Value| json!({ "title_id": TITLE_A, "xuids": xuids });
    let path = "/v1/recent-players";
    a.post(&server, path, met(json!([b.xuid]))).await;
    a.post(&server, path, met(json!([a.xuid]))).await;
    // A block takes the row away from both lists, for as long as it lasts.
    a.post(&server, "/v1/friends/block", json!({ "xuid": b.xuid })).await;
    assert_eq!(a.get(&server, path).await.1["players"], json!([]));
    assert_eq!(b.get(&server, path).await.1["players"], json!([]));
    // And the end of it puts the meeting back where it was.
    a.post(&server, "/v1/friends/unblock", json!({ "xuid": b.xuid })).await;
    let list = a.get(&server, path).await.1;
    let rows = list["players"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["xuid"], b.xuid);
    // The same name twice in one meeting is one meeting, not two.
    a.post(&server, path, met(json!([b.xuid, b.xuid]))).await;
    let list = a.get(&server, path).await.1;
    assert_eq!(list["players"].as_array().unwrap().len(), 1);
}
