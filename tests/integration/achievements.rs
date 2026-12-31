//! The edge cases of achievements: what one is worth without a manifest, when
//! it was unlocked, and what a viewer is told of another's.

use super::*;

/// An error answer in one value.
fn refused((status, body): (StatusCode, Value)) -> (u16, String) {
    (status.as_u16(), code(&body).to_owned())
}

fn no(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

#[tokio::test]
async fn an_unlocked_at_of_a_clock_that_is_not_set_is_not_kept() {
    let server = Server::start().await;
    let a = server.player("Alpha").await;
    let unlock = "/v1/achievements/unlock";
    // Before the Xbox 360's first day is a clock that is not set: it was done now.
    let (_, answer) =
        a.post(&server, unlock, json!([{ "title_id": TITLE_A, "id": 1, "gamerscore": 50, "unlocked_at": 100 }])).await;
    assert_eq!(answer["results"][0]["awarded"], 50);
    // The first day itself is kept, and the future is not believed.
    let (_, answer) = a
        .post(
            &server,
            unlock,
            json!([
                { "title_id": TITLE_A, "id": 2, "gamerscore": 50, "unlocked_at": 1_132_617_600 },
                { "title_id": TITLE_A, "id": 3, "gamerscore": 50, "unlocked_at": 4_000_000_000_i64 },
            ]),
        )
        .await;
    assert_eq!(answer["results"][0]["awarded"], 50);
    assert_eq!(answer["results"][1]["awarded"], 50);
    let list = a.get(&server, "/v1/achievements/fffe0001").await.1;
    let at = |id: i64| {
        list["achievements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|one| one["id"].as_i64() == Some(id))
            .and_then(|one| one["unlocked_at"].as_i64())
            .unwrap_or(0)
    };
    assert_eq!(at(2), 1_132_617_600, "the first day itself");
    let now = at(3);
    assert!((1_132_617_600..4_000_000_000).contains(&now), "not the future");
}

#[tokio::test]
async fn a_player_sees_their_score_together_not_theirs_alone() {
    let server = Server::start().await;
    let a = server.player("Alpha").await;
    let unlock = "/v1/achievements/unlock";
    // Without a manifest, the gamerscore of an achievement is what the client
    // declares, as far as it can be believed: 200 is asked for, 200 is given.
    let batch =
        json!((0..10).map(|id| json!({ "title_id": TITLE_A, "id": id, "gamerscore": 200 })).collect::<Vec<_>>());
    let (_, answer) = a.post(&server, unlock, batch).await;
    assert_eq!(answer["gamerscore"], 2000);
    let list = a.get(&server, "/v1/achievements/fffe0001").await.1;
    assert_eq!(list["registered"], false);
    assert_eq!(list["unlocked_count"], 10);
    assert_eq!(list["gamerscore"], 2000);
    // A title without a manifest is not registered, and nothing is refused:
    // the same elsewhere is only counted what the server's own titles allow.
    for title in ["0009ff01", "0009ff02"] {
        a.post(&server, unlock, json!({ "title_id": title, "id": 1, "gamerscore": 200 })).await;
    }
    assert_eq!(a.get(&server, "/v1/achievements/0009ff01").await.1["unlocked_count"], 1);
}

#[tokio::test]
async fn a_blocked_player_sees_nothing_of_the_one_who_blocked_them() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    // Alpha unlocked something before the block.
    let (_, mine) =
        a.post(&server, "/v1/achievements/unlock", json!({ "title_id": TITLE_A, "id": 1, "gamerscore": 50 })).await;
    assert_eq!(mine["gamerscore"], 50);
    a.post(&server, "/v1/friends/block", json!({ "xuid": b.xuid })).await;
    // A list of the one who blocked them is empty, as of a player who never was.
    let theirs = b.get(&server, &format!("/v1/profiles/{}/achievements/{TITLE_A}", a.xuid)).await.1;
    assert_eq!(theirs["achievements"], json!([]));
    assert_eq!(theirs["gamerscore"], 0);
    // Their own list is still theirs.
    assert_eq!(a.get(&server, &format!("/v1/achievements/{TITLE_A}")).await.1["unlocked_count"], 1);
}

#[tokio::test]
async fn a_player_is_not_richer_than_what_they_declared() {
    let server = Server::start().await;
    let a = server.player("Alpha").await;
    let unlock = "/v1/achievements/unlock";
    let one = |id| json!({ "title_id": TITLE_A, "id": id, "gamerscore": 200 });
    let batch = json!((0..100).map(one).collect::<Vec<_>>());
    assert_eq!(refused(a.post(&server, unlock, batch).await), no(400, "bad_batch"));
    // A batch that is refused puts nothing in the record.
    assert_eq!(a.get(&server, "/v1/achievements/fffe0001").await.1["unlocked_count"], 0);
    let one = a.post(&server, unlock, one(1)).await.1;
    assert_eq!(one["results"], Value::Null);
    assert_eq!(one["awarded"], 200);
    // An id that is not of this world is refused, in one as in many.
    let batch = json!([
        { "title_id": TITLE_A, "id": 65_536, "gamerscore": 1 },
        { "title_id": TITLE_A, "id": 65_535, "gamerscore": 1 },
    ]);
    let (_, answer) = a.post(&server, unlock, batch).await;
    assert_eq!(answer["results"][0]["error"]["code"], "bad_achievement");
    assert_eq!(answer["results"][1]["awarded"], 1);
}
