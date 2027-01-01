//! The server as players meet it: real P-256 keys, HTTP and WebSockets over
//! loopback, and a database file.

use std::{
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::{SinkExt, StreamExt};
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{net::TcpStream, task::JoinHandle, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Error as WsError, Message, client::IntoClientRequest},
};
use xenon_live::{App, Config, auth, limit::Rate, models::Xuid, random, router};

#[path = "integration/achievements.rs"]
mod achievements;
#[path = "integration/devices.rs"]
mod devices;
#[path = "integration/leaderboards.rs"]
mod leaderboards;
#[path = "integration/lobbies.rs"]
mod lobbies;
#[path = "integration/messages.rs"]
mod messages;
#[path = "integration/profile.rs"]
mod profile;
#[path = "integration/recent.rs"]
mod recent;
#[path = "integration/saves.rs"]
mod saves;
#[path = "integration/v02.rs"]
mod v02;
#[path = "integration/web.rs"]
mod web;

const AUDIENCE: &str = "social.test";
const TITLE_A: &str = "fffe0001";
const TITLE_B: &str = "fffe0002";
const TITLE_C: &str = "fffe0003";

// ---- the server ----

struct Server {
    address: SocketAddr,
    config: Config,
    http: reqwest::Client,
    tasks: Vec<JoinHandle<()>>,
}

impl Server {
    async fn start() -> Self {
        Self::with(|_| {}).await
    }

    async fn with(change: impl FnOnce(&mut Config)) -> Self {
        let free = Rate { burst: 1e6, per_minute: 1e6 };
        let mut config = Config {
            // Under target/: Windows does not delete the file of a server that is still stopping.
            database: format!("{}/{}.db", env!("CARGO_TARGET_TMPDIR"), hex::encode(random::<8>())).into(),
            audience: AUDIENCE.into(),
            sweep_every: Duration::from_millis(50),
            auth_rate: free,
            register_rate: free,
            user_rate: free,
            socket_rate: free,
            ..Config::default()
        };
        change(&mut config);
        Self::run(config).await
    }

    async fn run(config: Config) -> Self {
        let app = App::new(config.clone()).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let sweep = tokio::spawn(Arc::clone(&app).sweep());
        let service = router(app).into_make_service_with_connect_info::<SocketAddr>();
        let serve = tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
        Self { address, config, http: reqwest::Client::new(), tasks: vec![sweep, serve] }
    }

    /// Ends this server and starts another on its database.
    async fn restart(self) -> Self {
        self.tasks.iter().for_each(JoinHandle::abort);
        Self::run(self.config.clone()).await
    }

    async fn call(&self, method: Method, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = self.http.request(method, format!("http://{}{path}", self.address));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        (status, if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap() })
    }

    async fn nonce(&self) -> String {
        let (status, body) = self.call(Method::POST, "/v1/auth/challenge", None, None).await;
        assert_eq!(status, StatusCode::OK);
        body["nonce"].as_str().unwrap().to_owned()
    }

    async fn verify(&self, nonce: &str, public_key: &str, signature: &str) -> (StatusCode, Value) {
        let body = json!({ "nonce": nonce, "public_key": public_key, "signature": signature });
        self.call(Method::POST, "/v1/auth/verify", None, Some(body)).await
    }

    /// A new player with their gamertag set.
    async fn player(&self, gamertag: &str) -> Player {
        let mut player = Player::new();
        player.sign_in(self).await;
        let (status, me) = player.send(self, Method::PATCH, "/v1/me", json!({ "gamertag": gamertag })).await;
        assert_eq!((status, &me["gamertag"]), (StatusCode::OK, &json!(gamertag)));
        player
    }

    async fn friends(&self, a: &Player, b: &Player) {
        let (_, sent) = a.post(self, "/v1/friends/request", json!({ "code": b.code })).await;
        assert_eq!(sent["status"], "sent");
        assert_eq!(b.post(self, "/v1/friends/accept", json!({ "xuid": a.xuid })).await.0, StatusCode::OK);
    }

    async fn party(&self, leader: &Player, others: &[&Player]) -> String {
        let (_, party) = leader.post(self, "/v1/parties", json!({ "open": true })).await;
        let id = party["id"].as_str().unwrap().to_owned();
        for other in others {
            assert_eq!(other.post(self, &format!("/v1/parties/{id}/join"), Value::Null).await.0, StatusCode::OK);
        }
        id
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

// ---- a player's client ----

struct Player {
    key: SigningKey,
    token: String,
    xuid: String,
    code: String,
}

impl Player {
    fn new() -> Self {
        let key = SigningKey::from_slice(&random::<32>()).unwrap();
        Self { key, token: String::new(), xuid: String::new(), code: String::new() }
    }

    fn public_key(&self, compressed: bool) -> Vec<u8> {
        self.key.verifying_key().to_sec1_point(compressed).as_bytes().to_vec()
    }

    /// As `PROTOCOL.md` specifies, computed independently of the server.
    fn expected_xuid(&self) -> String {
        format!("0009{}", hex::encode(&Sha256::digest(self.public_key(false))[..6]))
    }

    fn sign(&self, audience: &str, nonce: &str) -> Signature {
        let message = auth::message(audience, nonce, Xuid::parse(&self.expected_xuid()).unwrap());
        self.key.sign(message.as_bytes())
    }

    async fn sign_in(&mut self, server: &Server) -> Value {
        let nonce = server.nonce().await;
        let signature = hex::encode(self.sign(AUDIENCE, &nonce).to_bytes());
        let (status, body) = server.verify(&nonce, &hex::encode(self.public_key(false)), &signature).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let text = |name: &str| body[name].as_str().unwrap().to_owned();
        (self.token, self.xuid, self.code) = (text("token"), text("xuid"), text("friend_code"));
        body
    }

    async fn send(&self, server: &Server, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        server.call(method, path, Some(&self.token), (!body.is_null()).then_some(body)).await
    }

    async fn get(&self, server: &Server, path: &str) -> (StatusCode, Value) {
        self.send(server, Method::GET, path, Value::Null).await
    }

    async fn post(&self, server: &Server, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(server, Method::POST, path, body).await
    }

    async fn delete(&self, server: &Server, path: &str) -> StatusCode {
        self.send(server, Method::DELETE, path, Value::Null).await.0
    }

    /// Connects, and returns the socket with the server's `hello`.
    async fn connect(&self, server: &Server) -> (Socket, Value) {
        let mut socket = Socket(open(server, "/v1/ws", Some(&self.token)).await.unwrap());
        let hello = socket.next().await;
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["me"]["xuid"], self.xuid);
        (socket, hello)
    }
}

type Stream = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn open(server: &Server, path: &str, token: Option<&str>) -> Result<Stream, WsError> {
    let mut request = format!("ws://{}{path}", server.address).into_client_request()?;
    if let Some(token) = token {
        request.headers_mut().insert("authorization", format!("Bearer {token}").parse().unwrap());
    }
    connect_async(request).await.map(|(stream, _)| stream)
}

struct Socket(Stream);

impl Socket {
    async fn next(&mut self) -> Value {
        loop {
            let got = timeout(Duration::from_secs(5), self.0.next()).await.expect("nothing was pushed");
            match got.expect("the server closed").unwrap() {
                Message::Text(text) => return serde_json::from_str(&text).unwrap(),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("{other:?}"),
            }
        }
    }

    /// The next push, which must be a `kind`.
    async fn expect(&mut self, kind: &str) -> Value {
        let push = self.next().await;
        assert_eq!(push["type"], kind, "{push}");
        push
    }

    async fn say(&mut self, message: Value) {
        self.0.send(Message::text(message.to_string())).await.unwrap();
    }

    /// Nothing has been pushed: everything sent before the answer to a
    /// message of our own has arrived by the time that answer does.
    async fn quiet(&mut self) {
        self.say(json!({ "type": "nonsense" })).await;
        assert_eq!(self.expect("error").await["code"], "bad_message");
    }

    async fn closed(mut self) {
        timeout(Duration::from_secs(5), async {
            while let Some(Ok(message)) = self.0.next().await {
                if message.is_close() {
                    break;
                }
            }
        })
        .await
        .expect("the server kept the socket");
    }
}

/// Builds a structurally valid 60-byte `XSESSION_INFO`: non-zero `XNKID` (0..8),
/// non-zero `XNADDR` (8..44), and random `XNKEY` (44..60).
fn session(host_id: u64) -> String {
    let mut bytes = random::<60>();
    bytes[0] = 0x80;
    bytes[28..36].copy_from_slice(&host_id.to_be_bytes());
    hex::encode(bytes)
}

fn empty_id_session() -> String {
    let mut bytes = random::<60>();
    bytes[0..8].fill(0);
    bytes[8] = 1;
    hex::encode(bytes)
}

fn empty_host_session() -> String {
    let mut bytes = random::<60>();
    bytes[0] = 0x80;
    bytes[8..44].fill(0);
    hex::encode(bytes)
}

fn playing(title: &str, line: &str, session: Option<&str>) -> Value {
    json!({
        "type": "presence", "title_id": title, "network_version": 65539, "state": "lobby",
        "rich_presence": line, "joinable": session.is_some(), "xsession_info": session,
    })
}

fn code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or_else(|| panic!("no error in {body}"))
}

// ---- signing in ----

#[tokio::test]
async fn a_key_is_an_account() {
    let server = Server::start().await;
    let mut player = Player::new();
    let first = player.sign_in(&server).await;
    assert_eq!(first["new"], true);
    assert_eq!(first["xuid"], player.expected_xuid());
    assert_eq!(first["gamertag"], format!("Player {}", &player.code[5..]));
    assert_eq!((player.code.len(), &player.code[4..5]), (9, "-"));

    // Again, with ASN.1 DER signature and compressed SEC1 public key.
    let nonce = server.nonce().await;
    let der = hex::encode(player.sign(AUDIENCE, &nonce).to_der().as_bytes());
    let (status, again) = server.verify(&nonce, &hex::encode(player.public_key(true)), &der).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((&again["new"], &again["xuid"]), (&json!(false), &first["xuid"]));

    let (status, me) = player.get(&server, "/v1/me").await;
    assert_eq!((status, &me["friend_code"], &me["party_id"]), (StatusCode::OK, &first["friend_code"], &Value::Null));
    assert_eq!(server.call(Method::GET, "/health", None, None).await.1, json!({ "status": "ok", "online": 0 }));
}

#[tokio::test]
async fn only_the_keys_owner_signs_in() {
    let server = Server::start().await;
    let (player, thief) = (Player::new(), Player::new());
    let key = hex::encode(player.public_key(false));

    // Someone else's signature over the right message.
    let nonce = server.nonce().await;
    let message = auth::message(AUDIENCE, &nonce, Xuid::parse(&player.expected_xuid()).unwrap());
    let forged: Signature = thief.key.sign(message.as_bytes());
    let (status, body) = server.verify(&nonce, &key, &hex::encode(forged.to_bytes())).await;
    assert_eq!((status, code(&body)), (StatusCode::UNAUTHORIZED, "bad_signature"));

    // The failed try used the nonce up.
    let good = hex::encode(player.sign(AUDIENCE, &nonce).to_bytes());
    assert_eq!(server.verify(&nonce, &key, &good).await.0, StatusCode::UNAUTHORIZED);

    // Signed for another server, which passed this one's nonce on.
    let nonce = server.nonce().await;
    let relayed = hex::encode(player.sign("evil.test", &nonce).to_bytes());
    assert_eq!(server.verify(&nonce, &key, &relayed).await.0, StatusCode::UNAUTHORIZED);

    // A nonce it never gave out, and a point that is not on the curve.
    let own = hex::encode([7; 32]);
    let signature = hex::encode(player.sign(AUDIENCE, &own).to_bytes());
    assert_eq!(server.verify(&own, &key, &signature).await.0, StatusCode::UNAUTHORIZED);
    let nonce = server.nonce().await;
    let (status, body) = server.verify(&nonce, &format!("04{}", "11".repeat(64)), &signature).await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "bad_key"));
}

#[tokio::test]
async fn everything_but_health_and_signing_in_needs_a_token() {
    let server = Server::start().await;
    let player = server.player("Alpha").await;
    for path in ["/v1/me", "/v1/friends", "/v1/lookup?code=0000-0000", "/v1/parties/x", "/v1/ws"] {
        let (status, body) = server.call(Method::GET, path, None, None).await;
        assert_eq!((status, code(&body)), (StatusCode::UNAUTHORIZED, "unauthorized"), "{path}");
    }
    let forged = format!("{}0", &player.token[..player.token.len() - 1]);
    let forged = if forged == player.token { format!("{}1", &player.token[..player.token.len() - 1]) } else { forged };
    assert_eq!(server.call(Method::GET, "/v1/me", Some(&forged), None).await.0, StatusCode::UNAUTHORIZED);

    for token in [None, Some(forged.as_str())] {
        match open(&server, "/v1/ws", token).await {
            Err(WsError::Http(response)) => assert_eq!(response.status(), 401),
            other => panic!("{other:?}"),
        }
    }
    // Never from the address, which would put it in a log.
    let query = format!("/v1/ws?token={}", player.token);
    assert!(open(&server, &query, None).await.is_err());
    // Prefix-stripped path alias (e.g. wss://example.com/social/ws -> /ws).
    assert!(open(&server, "/ws", Some(&player.token)).await.is_ok());
}

#[tokio::test]
async fn tokens_end() {
    let server = Server::with(|config| config.token_ttl = Duration::ZERO).await;
    let mut player = Player::new();
    player.sign_in(&server).await;
    assert_eq!(player.get(&server, "/v1/me").await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn an_address_is_held_to_its_rate() {
    let server = Server::with(|config| config.auth_rate = Rate { burst: 3.0, per_minute: 0.001 }).await;
    let ask = |address: &'static str| {
        let request = server.http.post(format!("http://{}/v1/auth/challenge", server.address));
        async move { request.header("x-forwarded-for", address).send().await.unwrap() }
    };
    for _ in 0..3 {
        assert_eq!(ask("192.0.2.1").await.status(), 200);
    }
    let refused = ask("192.0.2.1").await;
    assert_eq!(refused.status(), 429);
    assert!(refused.headers().contains_key("retry-after"));
    assert_eq!(ask("192.0.2.2").await.status(), 200);
    // An IPv6 client has a whole /64 to itself: every address of it is the same client.
    for address in ["2001:db8:0:1::1", "2001:db8:0:1::2", "2001:db8:0:1:ffff::3"] {
        assert_eq!(ask(address).await.status(), 200);
    }
    assert_eq!(ask("2001:db8:0:1::4").await.status(), 429);
    assert_eq!(ask("2001:db8:0:2::1").await.status(), 200);
    // An IPv4 address written as IPv6 is still that address.
    assert_eq!(ask("::ffff:192.0.2.1").await.status(), 429);
    assert_eq!(ask("::ffff:192.0.2.3").await.status(), 200);
}

// ---- profiles ----

#[tokio::test]
async fn a_friend_code_finds_a_player() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo Two").await);
    let typed = b.code.replace('-', "").to_lowercase();
    let (status, found) = a.get(&server, &format!("/v1/lookup?code={typed}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found, json!({ "xuid": b.xuid, "gamertag": "Bravo Two", "friend_code": b.code }));

    let (status, body) = a.get(&server, "/v1/lookup?code=nope").await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "bad_code"));
    let (status, _) = a.get(&server, "/v1/lookup?code=0000-0000").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = a.send(&server, Method::PATCH, "/v1/me", json!({ "gamertag": "^1Alpha" })).await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "bad_gamertag"));
    let (status, body) = a.send(&server, Method::PATCH, "/v1/me", json!({ "name": "x" })).await;
    assert_eq!((status, code(&body)), (StatusCode::UNPROCESSABLE_ENTITY, "bad_request"));
}

#[tokio::test]
async fn a_restart_loses_no_one() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    server.friends(&a, &b).await;
    let party = server.party(&a, &[&b]).await;
    let playing = json!({ "session": {
        "title_id": TITLE_A, "network_version": 65539, "kind": "private_match", "xsession_info": session(5),
    } });
    a.post(&server, &format!("/v1/parties/{party}/session"), playing.clone()).await;

    let server = server.restart().await;
    // The same token, friends and party, with the session byte for byte.
    let (_, hello) = b.connect(&server).await;
    assert_eq!(hello["friends"][0]["gamertag"], "Alpha");
    assert_eq!(hello["party"]["id"], party.as_str());
    assert_eq!(hello["party"]["session"], playing["session"]);
}

// ---- friends and presence ----

#[tokio::test]
async fn friends_see_each_other_across_games() {
    let server = Server::start().await;
    let (a, b, stranger) =
        (server.player("Alpha").await, server.player("Bravo").await, server.player("Stranger").await);
    let (mut a_socket, _) = a.connect(&server).await;
    let (mut b_socket, _) = b.connect(&server).await;
    let (mut s_socket, _) = stranger.connect(&server).await;

    // The request arrives as it is made, and its acceptance at both.
    assert_eq!(a.post(&server, "/v1/friends/request", json!({ "code": b.code })).await.1["status"], "sent");
    assert_eq!(b_socket.expect("friend_request").await["from"]["xuid"], a.xuid);
    assert_eq!(b.get(&server, "/v1/friends").await.1["incoming"][0]["gamertag"], "Alpha");
    assert_eq!(a.get(&server, "/v1/friends").await.1["outgoing"][0]["gamertag"], "Bravo");
    let (_, friends) = b.post(&server, "/v1/friends/accept", json!({ "xuid": a.xuid })).await;
    assert_eq!((&friends["incoming"], &friends["friends"][0]["online"]), (&json!([]), &json!(true)));
    assert_eq!(a_socket.expect("friend_added").await["friend"]["gamertag"], "Bravo");
    assert_eq!(b_socket.expect("friend_added").await["friend"]["gamertag"], "Alpha");

    // Two friends playing different titles.
    let lobby = session(0x1234_5678_9ABC);
    a_socket.say(playing(TITLE_A, "Co-op Lobby - Round 12", Some(&lobby))).await;
    let seen = b_socket.expect("presence").await["player"].take();
    assert_eq!((&seen["xuid"], &seen["online"]), (&json!(a.xuid), &json!(true)));
    let expected = json!({
        "title_id": TITLE_A, "network_version": 65539, "state": "lobby",
        "rich_presence": "Co-op Lobby - Round 12", "joinable": true, "xsession_info": lobby,
    });
    assert_eq!(seen["presence"], expected);
    b_socket.say(playing(TITLE_C, "In the menus", None)).await;
    assert_eq!(a_socket.expect("presence").await["player"]["presence"]["title_id"], TITLE_C);
    assert_eq!(b.get(&server, "/v1/friends").await.1["friends"][0]["presence"], expected);

    // The same again is no news, and a session nobody may join is not shown.
    a_socket.say(playing(TITLE_A, "Co-op Lobby - Round 12", Some(&lobby))).await;
    let mut closed = playing(TITLE_A, "Private", Some(&lobby));
    closed["joinable"] = json!(false);
    a_socket.say(closed).await;
    let seen = b_socket.expect("presence").await;
    assert_eq!(seen["player"]["presence"]["rich_presence"], "Private");
    assert_eq!(seen["player"]["presence"]["xsession_info"], Value::Null);

    // A new name reaches friends, going offline does, and a stranger gets none of it.
    a.send(&server, Method::PATCH, "/v1/me", json!({ "gamertag": "Alpha Two" })).await;
    assert_eq!(b_socket.expect("presence").await["player"]["gamertag"], "Alpha Two");
    drop(a_socket);
    let gone = b_socket.expect("presence").await["player"].take();
    assert_eq!((&gone["online"], &gone["presence"]), (&json!(false), &Value::Null));
    s_socket.quiet().await;
}

#[tokio::test]
async fn a_player_is_online_until_his_last_device_is_gone() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    server.friends(&a, &b).await;
    let (mut b_socket, _) = b.connect(&server).await;
    let (mut handheld, _) = a.connect(&server).await;
    assert_eq!(b_socket.expect("presence").await["player"]["online"], true);
    let (mut pc, _) = a.connect(&server).await;
    handheld.say(playing(TITLE_A, "", None)).await;
    assert_eq!(b_socket.expect("presence").await["player"]["presence"]["title_id"], TITLE_A);
    pc.say(playing(TITLE_C, "", None)).await;
    assert_eq!(b_socket.expect("presence").await["player"]["presence"]["title_id"], TITLE_C);
    drop(pc);
    let back = b_socket.expect("presence").await["player"].take();
    assert_eq!((&back["online"], &back["presence"]["title_id"]), (&json!(true), &json!(TITLE_A)));
    drop(handheld);
    assert_eq!(b_socket.expect("presence").await["player"]["online"], false);

    // A fourth device takes the place of the oldest.
    let (oldest, _) = a.connect(&server).await;
    let mut others = Vec::new();
    for _ in 0..3 {
        others.push(a.connect(&server).await);
    }
    oldest.closed().await;
}

#[tokio::test]
async fn requests_are_declined_taken_back_and_crossed() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    let request = |to: &Player| json!({ "xuid": to.xuid });

    a.post(&server, "/v1/friends/request", request(&b)).await;
    assert_eq!(b.post(&server, "/v1/friends/decline", request(&a)).await.0, StatusCode::NO_CONTENT);
    assert_eq!(b.post(&server, "/v1/friends/accept", request(&a)).await.0, StatusCode::NOT_FOUND);
    a.post(&server, "/v1/friends/request", request(&b)).await;
    assert_eq!(a.delete(&server, &format!("/v1/friends/{}", b.xuid)).await, StatusCode::NO_CONTENT);
    assert_eq!(b.get(&server, "/v1/friends").await.1["incoming"], json!([]));

    // Each asks the other: that is a friendship.
    a.post(&server, "/v1/friends/request", request(&b)).await;
    assert_eq!(b.post(&server, "/v1/friends/request", request(&a)).await.1["status"], "friends");
    let (mut a_socket, hello) = a.connect(&server).await;
    assert_eq!((&hello["friends"][0]["xuid"], &hello["outgoing"]), (&json!(b.xuid), &json!([])));

    assert_eq!(b.delete(&server, &format!("/v1/friends/{}", a.xuid)).await, StatusCode::NO_CONTENT);
    assert_eq!(a_socket.expect("friend_removed").await["xuid"], b.xuid);
    assert_eq!(b.delete(&server, &format!("/v1/friends/{}", a.xuid)).await, StatusCode::NOT_FOUND);
    let (status, body) = a.post(&server, "/v1/friends/request", request(&a)).await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "yourself"));
}

#[tokio::test]
async fn a_blocked_player_cannot_tell() {
    let server = Server::start().await;
    let (a, pest) = (server.player("Alpha").await, server.player("Pest").await);
    server.friends(&a, &pest).await;
    let (mut a_socket, _) = a.connect(&server).await;
    let (mut p_socket, _) = pest.connect(&server).await;
    a_socket.expect("presence").await;
    assert_eq!(a.post(&server, "/v1/friends/block", json!({ "xuid": pest.xuid })).await.0, StatusCode::NO_CONTENT);
    a_socket.expect("friend_removed").await;
    p_socket.expect("friend_removed").await;

    let (status, answer) = pest.post(&server, "/v1/friends/request", json!({ "code": a.code })).await;
    assert_eq!((status, &answer["status"]), (StatusCode::OK, &json!("sent")));
    a_socket.quiet().await;
    let (_, view) = a.get(&server, "/v1/friends").await;
    assert_eq!((&view["incoming"], &view["blocked"][0]["xuid"]), (&json!([]), &json!(pest.xuid)));
    assert_eq!(a.post(&server, "/v1/friends/accept", json!({ "xuid": pest.xuid })).await.0, StatusCode::NOT_FOUND);
    let (status, body) = a.post(&server, "/v1/friends/request", json!({ "xuid": pest.xuid })).await;
    assert_eq!((status, code(&body)), (StatusCode::CONFLICT, "blocked"));
    assert_eq!(a.post(&server, "/v1/friends/unblock", json!({ "xuid": pest.xuid })).await.0, StatusCode::NO_CONTENT);
    assert_eq!(a.get(&server, "/v1/friends").await.1["incoming"][0]["xuid"], pest.xuid);
}

#[tokio::test]
async fn a_presence_that_is_wrong_is_refused_and_the_socket_lives() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    server.friends(&a, &b).await;
    let (mut a_socket, _) = a.connect(&server).await;
    let (mut b_socket, _) = b.connect(&server).await;
    a_socket.expect("presence").await;

    let valid = session(5);
    let mut nothing_to_join = playing(TITLE_A, "", None);
    nothing_to_join["joinable"] = json!(true);
    for (wrong, why) in [
        (playing(TITLE_A, "", Some(&empty_id_session())), "bad_session"),
        (playing(TITLE_A, "", Some(&empty_host_session())), "bad_session"),
        (playing(TITLE_A, "", Some(&valid[2..])), "bad_message"),
        (playing(TITLE_A, &"x".repeat(65), None), "bad_presence"),
        (playing(TITLE_A, "a\nb", None), "bad_presence"),
        (nothing_to_join, "bad_presence"),
    ] {
        a_socket.say(wrong.clone()).await;
        assert_eq!(a_socket.expect("error").await["code"], why, "{wrong}");
    }
    b_socket.quiet().await;
    a_socket.say(playing(TITLE_A, "", Some(&valid))).await;
    assert_eq!(b_socket.expect("presence").await["player"]["presence"]["xsession_info"], valid);
}

#[tokio::test]
async fn a_socket_that_shouts_or_falls_silent_is_closed() {
    let server = Server::with(|config| {
        config.socket_rate = Rate { burst: 2.0, per_minute: 0.001 };
        config.ping_every = Duration::from_millis(50);
        config.silence = Duration::from_millis(300);
    })
    .await;
    let a = server.player("Alpha").await;

    let (mut large, _) = a.connect(&server).await;
    large.0.send(Message::text("x".repeat(5000))).await.unwrap();
    large.closed().await;

    let (mut fast, _) = a.connect(&server).await;
    for _ in 0..3 {
        fast.say(playing(TITLE_A, "", None)).await;
    }
    fast.closed().await;

    // A client that reads answers the pings and stays; one that does not is gone.
    let (mut reads, _) = a.connect(&server).await;
    let (_silent, _) = a.connect(&server).await;
    let online = async || server.call(Method::GET, "/health", None, None).await.1["online"].clone();
    _ = timeout(Duration::from_millis(900), reads.0.by_ref().for_each(async |_| {})).await;
    assert_eq!(online().await, 1);
    drop(reads);
    let until = Instant::now() + Duration::from_secs(5);
    while online().await != 0 {
        assert!(Instant::now() < until, "the silent socket was kept");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// ---- invitations ----

#[tokio::test]
async fn an_invitation_carries_the_session_byte_for_byte() {
    let server = Server::start().await;
    let (a, b, stranger) =
        (server.player("Alpha").await, server.player("Bravo").await, server.player("Stranger").await);
    server.friends(&a, &b).await;
    let (mut b_socket, _) = b.connect(&server).await;
    let (mut s_socket, _) = stranger.connect(&server).await;

    let lobby = session(0xFFFF_FFFF_FFFF);
    let invite = |to: Value| json!({ "kind": "game", "to": to, "title_id": TITLE_B, "network_version": 65539, "xsession_info": lobby });
    let (status, sent) = a.post(&server, "/v1/invites", invite(json!([b.xuid, stranger.xuid, a.xuid]))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((&sent["sent"][0]["to"], &sent["sent"][0]["online"]), (&json!(b.xuid), &json!(true)));
    assert_eq!(sent["refused"], json!([stranger.xuid, a.xuid]));

    let pushed = b_socket.expect("invite").await["invite"].take();
    assert_eq!((&pushed["kind"], &pushed["from"]["gamertag"]), (&json!("game"), &json!("Alpha")));
    assert_eq!((&pushed["title_id"], &pushed["network_version"]), (&json!(TITLE_B), &json!(65539)));
    let bytes = hex::decode(pushed["xsession_info"].as_str().unwrap()).unwrap();
    assert_eq!((bytes.len(), hex::encode(&bytes)), (60, lobby.clone()));
    s_socket.quiet().await;

    // The game it is to is another app, started for it: it finds the invitation waiting, once.
    drop(b_socket);
    let (_game, hello) = b.connect(&server).await;
    assert_eq!(hello["invites"][0]["id"], pushed["id"]);
    let path = format!("/v1/invites/{}", pushed["id"].as_str().unwrap());
    assert_eq!(a.delete(&server, &path).await, StatusCode::NOT_FOUND);
    assert_eq!(b.delete(&server, &path).await, StatusCode::NO_CONTENT);
    assert_eq!(b.connect(&server).await.1["invites"], json!([]));

    let (status, body) = stranger.post(&server, "/v1/invites", invite(json!([b.xuid]))).await;
    assert_eq!((status, code(&body)), (StatusCode::FORBIDDEN, "not_friends"));
    let mut bad_session = invite(json!([b.xuid]));
    bad_session["xsession_info"] = json!(empty_host_session());
    let (status, body) = a.post(&server, "/v1/invites", bad_session).await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "bad_session"));
}

#[tokio::test]
async fn invitations_end() {
    let server = Server::with(|config| config.invite_ttl = Duration::from_millis(100)).await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    server.friends(&a, &b).await;
    let party = {
        let (_, party) = a.post(&server, "/v1/parties", json!({})).await;
        party["id"].as_str().unwrap().to_owned()
    };
    assert_eq!(a.post(&server, "/v1/invites", json!({ "kind": "party", "to": [b.xuid] })).await.0, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(b.connect(&server).await.1["invites"], json!([]));
    let (status, _) = b.post(&server, &format!("/v1/parties/{party}/join"), Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// ---- parties ----

#[tokio::test]
async fn a_leader_takes_his_party_into_a_private_match() {
    let server = Server::start().await;
    let (leader, b, c) = (server.player("Leader").await, server.player("Bravo").await, server.player("Charlie").await);
    // Bravo and Charlie know only the leader.
    server.friends(&leader, &b).await;
    server.friends(&leader, &c).await;
    let (mut l_socket, _) = leader.connect(&server).await;
    let (mut b_socket, _) = b.connect(&server).await;
    let (mut c_socket, _) = c.connect(&server).await;
    l_socket.expect("presence").await;
    l_socket.expect("presence").await;

    let (status, party) = leader.post(&server, "/v1/parties", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&party["leader"], &party["max_members"], &party["open"]),
        (&json!(leader.xuid), &json!(8), &json!(false))
    );
    let path = format!("/v1/parties/{}", party["id"].as_str().unwrap());
    assert_eq!(l_socket.expect("party").await["party"], party);

    // Without an invitation a party that is not open is not even there.
    assert_eq!(b.post(&server, &format!("{path}/join"), Value::Null).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.get(&server, &path).await.0, StatusCode::NOT_FOUND);
    leader.post(&server, "/v1/invites", json!({ "kind": "party", "to": [b.xuid, c.xuid] })).await;
    for (player, socket) in [(&b, &mut b_socket), (&c, &mut c_socket)] {
        let invite = socket.expect("invite").await["invite"].take();
        assert_eq!((&invite["kind"], &invite["party_id"]), (&json!("party"), &party["id"]));
        assert_eq!(player.post(&server, &format!("{path}/join"), Value::Null).await.0, StatusCode::OK);
    }
    for socket in [&mut l_socket, &mut b_socket] {
        for who in [&b, &c] {
            let push = socket.expect("party").await;
            assert_eq!((&push["event"], &push["xuid"]), (&json!("joined"), &json!(who.xuid)));
        }
    }
    let joined = c_socket.expect("party").await["party"].take();
    let names: Vec<_> = joined["members"].as_array().unwrap().iter().map(|m| m["gamertag"].as_str().unwrap()).collect();
    assert_eq!(names, ["Leader", "Bravo", "Charlie"]);

    // The leader hosts, and everyone has their session to join.
    let hosted = json!({
        "title_id": TITLE_A, "network_version": 65539, "kind": "private_match", "xsession_info": session(77),
    });
    let set = json!({ "session": hosted });
    let (status, body) = b.post(&server, &format!("{path}/session"), set.clone()).await;
    assert_eq!((status, code(&body)), (StatusCode::FORBIDDEN, "not_leader"));
    assert_eq!(leader.post(&server, &format!("{path}/session"), set.clone()).await.0, StatusCode::OK);
    for socket in [&mut l_socket, &mut b_socket, &mut c_socket] {
        let push = socket.expect("party").await;
        assert_eq!((&push["event"], &push["party"]["session"]), (&json!("session"), &hosted));
        assert!(push["party"]["revision"].as_i64() > joined["revision"].as_i64());
    }
    // Set again it is no news; members see each other play, friends or not.
    leader.post(&server, &format!("{path}/session"), set).await;
    b_socket.say(playing(TITLE_A, "Arena", None)).await;
    l_socket.expect("presence").await;
    let seen = c_socket.expect("presence").await;
    assert_eq!(
        (&seen["player"]["xuid"], &seen["player"]["presence"]["rich_presence"]),
        (&json!(b.xuid), &json!("Arena"))
    );

    // Party members are invited to a game without being friends.
    let mut invite = hosted.clone();
    invite["kind"] = json!("game");
    invite["to"] = json!([c.xuid]);
    assert_eq!(b.post(&server, "/v1/invites", invite).await.0, StatusCode::OK);
    c_socket.expect("invite").await;

    // Back in the menus.
    leader.post(&server, &format!("{path}/session"), json!({ "session": null })).await;
    assert_eq!(c_socket.expect("party").await["party"]["session"], Value::Null);
}

#[tokio::test]
async fn a_party_outlives_its_leader() {
    let server = Server::start().await;
    let (a, b, c) = (server.player("Alpha").await, server.player("Bravo").await, server.player("Charlie").await);
    server.friends(&a, &b).await;
    server.friends(&a, &c).await;
    let id = server.party(&a, &[&b, &c]).await;
    let path = format!("/v1/parties/{id}");
    let hosted = json!({ "session": {
        "title_id": TITLE_C, "network_version": 1, "kind": "find_game", "xsession_info": session(9),
    } });
    a.post(&server, &format!("{path}/session"), hosted).await;
    let (mut c_socket, _) = c.connect(&server).await;

    // The old leader's session goes with their place.
    let (_, party) = a.post(&server, &format!("{path}/promote"), json!({ "xuid": c.xuid })).await;
    assert_eq!((&party["leader"], &party["session"]), (&json!(c.xuid), &Value::Null));
    assert_eq!(c_socket.expect("party").await["event"], "promoted");
    assert_eq!(a.post(&server, &format!("{path}/kick"), json!({ "xuid": b.xuid })).await.0, StatusCode::FORBIDDEN);

    // Kicked, and with the party closed not back in.
    let (_, party) = c.send(&server, Method::PATCH, &path, json!({ "open": false })).await;
    assert_eq!(party["open"], false);
    c_socket.expect("party").await;
    let (mut b_socket, _) = b.connect(&server).await;
    c_socket.expect("presence").await;
    let (_, party) = c.post(&server, &format!("{path}/kick"), json!({ "xuid": b.xuid })).await;
    assert_eq!(party["members"].as_array().unwrap().len(), 2);
    assert_eq!(
        b_socket.expect("party_left").await,
        json!({ "type": "party_left", "party_id": id, "reason": "kicked" })
    );
    assert_eq!(c_socket.expect("party").await["event"], "kicked");
    assert_eq!(b.post(&server, &format!("{path}/join"), Value::Null).await.0, StatusCode::NOT_FOUND);

    // The leader leaves: whoever has been there longest leads. The last one out ends it.
    assert_eq!(c.post(&server, &format!("{path}/leave"), Value::Null).await.0, StatusCode::NO_CONTENT);
    assert_eq!(a.get(&server, &path).await.1["leader"], a.xuid);
    assert_eq!(a.post(&server, &format!("{path}/leave"), Value::Null).await.0, StatusCode::NO_CONTENT);
    assert_eq!(a.get(&server, &path).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.get(&server, "/v1/me").await.1["party_id"], Value::Null);
}

#[tokio::test]
async fn joining_a_party_leaves_the_last_and_eight_fill_it() {
    let server = Server::start().await;
    let leader = server.player("Leader").await;
    let mut others = Vec::new();
    for n in 0..8 {
        let other = server.player(&format!("Member {n}")).await;
        server.friends(&leader, &other).await;
        others.push(other);
    }
    let old = server.party(&others[0], &[]).await;
    let (status, body) = others[0].post(&server, "/v1/parties", json!({})).await;
    assert_eq!((status, code(&body)), (StatusCode::CONFLICT, "in_party"));

    let id = server.party(&leader, &others[..7].iter().collect::<Vec<_>>()).await;
    assert_eq!(others[0].get(&server, &format!("/v1/parties/{old}")).await.0, StatusCode::NOT_FOUND);
    assert_eq!(others[0].get(&server, "/v1/me").await.1["party_id"], id.as_str());
    let (status, body) = others[7].post(&server, &format!("/v1/parties/{id}/join"), Value::Null).await;
    assert_eq!((status, code(&body)), (StatusCode::CONFLICT, "party_full"));
}

#[tokio::test]
async fn a_player_who_stays_away_loses_his_place() {
    let server = Server::with(|config| config.party_grace = Duration::from_millis(400)).await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    server.friends(&a, &b).await;
    let (a_socket, _) = a.connect(&server).await;
    let (mut b_socket, _) = b.connect(&server).await;
    let id = server.party(&a, &[&b]).await;
    b_socket.expect("party").await;

    drop(a_socket);
    assert_eq!(b_socket.expect("presence").await["player"]["online"], false);
    // Back within the time: still the leader.
    let (a_socket, hello) = a.connect(&server).await;
    assert_eq!((&hello["party"]["id"], &hello["party"]["leader"]), (&json!(id), &json!(a.xuid)));
    b_socket.expect("presence").await;
    drop(a_socket);
    b_socket.expect("presence").await;
    let left = b_socket.expect("party").await;
    assert_eq!((&left["event"], &left["party"]["leader"]), (&json!("left"), &json!(b.xuid)));
}

/// The whole database after a session of play: what is kept about a player is
/// what `PROTOCOL.md` specifies, and no address is among it.
#[tokio::test]
async fn nothing_kept_says_where_a_player_is() {
    let server = Server::start().await;
    let (a, b) = (server.player("Alpha").await, server.player("Bravo").await);
    server.friends(&a, &b).await;
    let (mut socket, _) = a.connect(&server).await;
    socket.say(playing(TITLE_A, "A line nobody keeps", Some(&session(3)))).await;
    socket.quiet().await;

    let db = rusqlite::Connection::open(&server.config.database).unwrap();
    let mut columns = Vec::new();
    let mut query = db
        .prepare(
            "SELECT m.name || '.' || p.name FROM sqlite_schema m, pragma_table_info(m.name) p
             WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%' ORDER BY m.name, p.cid",
        )
        .unwrap();
    for column in query.query_map([], |row| row.get::<_, String>(0)).unwrap() {
        columns.push(column.unwrap());
    }
    assert_eq!(
        columns.iter().filter(|c| c.starts_with("users.")).map(String::as_str).collect::<Vec<_>>(),
        [
            "users.xuid",
            "users.public_key",
            "users.friend_code",
            "users.gamertag",
            "users.motto",
            "users.bio",
            "users.avatar_id",
            "users.zone",
            "users.appearance",
            "users.created_at"
        ]
    );
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    let file = std::fs::read(&server.config.database).unwrap();
    let holds = |text: &str| file.windows(text.len()).any(|part| part == text.as_bytes());
    assert!(holds("Alpha"));
    assert!(!holds("127.0.0.1") && !holds("A line nobody keeps"));
}
