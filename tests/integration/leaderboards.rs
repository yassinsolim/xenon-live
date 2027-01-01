//! The edge cases of leaderboards: where a score stands among those of the
//! same height, how far a page reaches, and whose scores are named.

use super::*;

/// An error answer in one value.
fn refused((status, body): (StatusCode, Value)) -> (u16, String) {
    (status.as_u16(), code(&body).to_owned())
}

fn no(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

#[tokio::test]
async fn equal_scores_stand_together_and_are_not_pushed_out() {
    let server = Server::start().await;
    let board = |name: &str| format!("/v1/leaderboards/{TITLE_A}/{name}");
    for (n, score) in [(0, 10), (1, 10), (2, 10), (3, 5)] {
        let player = server.player(&format!("Tied {n}")).await;
        let (_, body) = player.post(&server, &board("points"), json!({ "score": score, "mode": "best_high" })).await;
        assert_eq!(body["rank"], if score == 10 { 1 } else { 4 }, "{body}");
    }
    let ranks = |view: &Value| -> Vec<i64> {
        view["entries"].as_array().unwrap().iter().map(|row| row["rank"].as_i64().unwrap()).collect()
    };
    // A worse score does not take the place of what stands, and a board keeps
    // the mode it was made with.
    let one = server.player("Tied").await;
    let (_, view) = one.get(&server, &board("points")).await;
    assert_eq!(view["total_entries"], 4);
    assert_eq!(view["mode"], "best_high");
    // The scores of the same height share the best rank, in every reading,
    // and who has no score of their own sees the whole board.
    let (_, view) = one.get(&server, &board("points")).await;
    assert_eq!(view["total_entries"], 4);
    assert_eq!(ranks(&view), [1, 1, 1, 4]);
    let (_, view) = one.get(&server, &format!("{}?offset=1", board("points"))).await;
    assert_eq!(ranks(&view), [1, 1, 4]);
    // A mode that is not the board's is refused, even for a worse score.
    assert_eq!(
        refused(one.post(&server, &board("points"), json!({ "score": 1, "mode": "best_low" })).await),
        no(409, "mode_conflict")
    );
}

#[tokio::test]
async fn a_page_is_read_at_the_place_it_is_asked_for() {
    let server = Server::start().await;
    let board = format!("/v1/leaderboards/{TITLE_A}/points");
    for n in 0..30 {
        let player = server.player(&format!("Page {n}")).await;
        player.post(&server, &board, json!({ "score": 1000 - n })).await;
    }
    let me = server.player("Middle").await;
    // The 21st score shares 980 with the 21st page: it is put after it by
    // `updated_at`, which is only whole seconds, so the second must pass.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    me.post(&server, &board, json!({ "score": 980 })).await;
    let ranks = |view: &Value| -> Vec<i64> {
        view["entries"].as_array().unwrap().iter().map(|row| row["rank"].as_i64().unwrap()).collect()
    };
    let (_, view) = me.get(&server, &board).await;
    assert_eq!(view["my_rank"], 21);
    assert_eq!(view["total_entries"], 31);
    // Around is read from the middle: one of the better, one of the worse.
    let (_, around) = me.get(&server, &format!("{}?scope=around&limit=3", board)).await;
    // The window is put by how many rows stand before theirs: of a page of
    // three, one is read from before them. The 21st page stands before them
    // (an older `updated_at` at the same place), so there are twenty-one.
    assert_eq!(ranks(&around), [21, 21, 23], "the 21st of 31 stands with ten above them");
    assert_eq!(around["entries"][1]["xuid"], me.xuid);
    // A page that begins past the end is empty, not an error.
    let (_, view) = me.get(&server, &format!("{}?offset=40", board)).await;
    assert_eq!(view["entries"], json!([]));
    assert_eq!(view["total_entries"], 31);
}

#[tokio::test]
async fn the_named_are_read_from_the_whole_list() {
    let server = Server::start().await;
    let board = format!("/v1/leaderboards/{TITLE_A}/points");
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    let blocked = server.player("Blocked").await;
    server.friends(&a, &b).await;
    a.post(&server, &board, json!({ "score": 10 })).await;
    b.post(&server, &board, json!({ "score": 20 })).await;
    blocked.post(&server, &board, json!({ "score": 30 })).await;
    a.post(&server, "/v1/friends/block", json!({ "xuid": b.xuid })).await;
    // What a block takes away is the view of the one who was blocked: their
    // own scores are still on the board, and are named to whoever may see them.
    let xuids = [&blocked.xuid, &a.xuid].map(String::as_str).join(",");
    let (_, view) = a.get(&server, &format!("{}?scope=players&xuids={xuids}", board)).await;
    let named = view["entries"].as_array().unwrap();
    assert_eq!(named.len(), 2);
    assert_eq!((&named[0]["xuid"], &named[0]["rank"]), (&json!(blocked.xuid), &json!(1)));
    // Bravo sees the one who blocked them as a stranger: not their score.
    let xuids = [&a.xuid, &blocked.xuid].map(String::as_str).join(",");
    let (_, view) = b.get(&server, &format!("{}?scope=players&xuids={xuids}", board)).await;
    let named = view["entries"].as_array().unwrap();
    assert_eq!(named.len(), 1);
    assert_eq!(named[0]["xuid"], blocked.xuid);
}

#[tokio::test]
async fn a_score_is_what_the_board_makes_of_it() {
    let server = Server::start().await;
    let a = server.player("Alpha").await;
    let board = format!("/v1/leaderboards/{TITLE_A}/lap");
    let most = (1i64 << 53) - 1;
    // The most a score may be is what a client can count exactly.
    let (_, body) = a.post(&server, &board, json!({ "score": most, "mode": "increment" })).await;
    assert_eq!(body["score"], most);
    let (_, body) = a.post(&server, &board, json!({ "score": 1, "mode": "increment" })).await;
    assert_eq!(body["score"], most, "it never stands beyond what a client can count");
    let (_, body) = a.post(&server, &board, json!({ "score": -1, "mode": "increment" })).await;
    assert_eq!(body["score"], most - 1);
    assert_eq!(refused(a.post(&server, &board, json!({ "score": -(most + 1) })).await), no(400, "bad_score"));
    // Stats of more than half a kilobyte are refused, but the score stands.
    assert_eq!(
        refused(a.post(&server, &board, json!({ "score": 1, "stats": { "x": "s".repeat(520) } })).await),
        no(400, "bad_stats")
    );
    // What was refused leaves the score as it was: most - 1.
    let (_, body) = a.get(&server, &board).await;
    assert_eq!(body["entries"][0]["score"], most - 1);
    assert_eq!(
        refused(a.post(&server, &board, json!({ "score": 1, "stats": { "x": "s".repeat(600) } })).await),
        no(400, "bad_stats")
    );
}
