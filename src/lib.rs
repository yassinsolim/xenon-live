#![forbid(unsafe_code)]
//! Lightweight self-hostable Xbox Live-style friends, presence, invitations,
//! and parties server for Xbox 360 static recompilations and homebrew ports.
//! See `PROTOCOL.md` for the HTTP and WebSocket specification.

pub mod api;
pub mod auth;
pub mod db;
pub mod limit;
pub mod models;
pub mod ws;

use std::{
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    http::{HeaderValue, StatusCode, header::RETRY_AFTER},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};

use crate::{
    auth::{Challenges, Tokens},
    db::Db,
    limit::{Limiter, Rate},
    models::Xuid,
    ws::Hub,
};

#[derive(Clone, Debug)]
pub struct Config {
    pub database: PathBuf,
    /// The host name clients are configured to reach; signed during authentication.
    pub audience: String,
    pub challenge_ttl: Duration,
    pub token_ttl: Duration,
    pub invite_ttl: Duration,
    /// How long a party keeps the place of a player who is not connected.
    pub party_grace: Duration,
    pub sweep_every: Duration,
    pub ping_every: Duration,
    /// A socket that says nothing for this long, not even a pong, is gone.
    pub silence: Duration,
    pub max_users: u64,
    pub max_sockets: usize,
    /// Per address: challenges and sign-ins.
    pub auth_rate: Rate,
    /// Per address: new players.
    pub register_rate: Rate,
    /// Per player: every signed-in request.
    pub user_rate: Rate,
    /// Per socket: messages from the client.
    pub socket_rate: Rate,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            database: "xenon-live.db".into(),
            audience: "localhost".into(),
            challenge_ttl: Duration::from_secs(60),
            token_ttl: Duration::from_secs(24 * 3600),
            invite_ttl: Duration::from_secs(600),
            party_grace: Duration::from_secs(900),
            sweep_every: Duration::from_secs(30),
            ping_every: Duration::from_secs(30),
            silence: Duration::from_secs(75),
            max_users: 100_000,
            max_sockets: 2000,
            auth_rate: Rate { burst: 30.0, per_minute: 20.0 },
            register_rate: Rate { burst: 10.0, per_minute: 0.2 },
            user_rate: Rate { burst: 60.0, per_minute: 120.0 },
            socket_rate: Rate { burst: 20.0, per_minute: 60.0 },
        }
    }
}

pub struct Limits {
    pub auth: Limiter<IpAddr>,
    pub register: Limiter<IpAddr>,
    pub user: Limiter<Xuid>,
}

/// What changes under one lock, so that what is stored, who is connected and
/// the order of what they are told never disagree. Every hold is a few SQLite
/// statements on a WAL file that does not wait for the disk.
pub struct Core {
    pub db: Db,
    pub hub: Hub,
}

pub struct App {
    pub config: Config,
    pub tokens: Tokens,
    pub limits: Limits,
    challenges: Mutex<Challenges>,
    core: Mutex<Core>,
}

impl App {
    pub fn new(config: Config) -> rusqlite::Result<Arc<Self>> {
        let db = Db::open(&config.database)?;
        Ok(Arc::new(Self {
            tokens: Tokens::new(&db.token_key()?, config.token_ttl),
            limits: Limits {
                auth: Limiter::new(config.auth_rate),
                register: Limiter::new(config.register_rate),
                user: Limiter::new(config.user_rate),
            },
            challenges: Mutex::default(),
            core: Mutex::new(Core { db, hub: Hub::new(config.invite_ttl) }),
            config,
        }))
    }

    /// Never held over an await: the guard is not `Send`, so that does not compile.
    pub fn core(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn challenges(&self) -> MutexGuard<'_, Challenges> {
        self.challenges.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forgets what is over, for as long as the server runs.
    pub async fn sweep(self: Arc<Self>) {
        let mut every = tokio::time::interval(self.config.sweep_every);
        loop {
            every.tick().await;
            self.limits.auth.forget();
            self.limits.register.forget();
            self.limits.user.forget();
            if let Err(error) = self.core().sweep(self.config.party_grace) {
                eprintln!("xenon-live: sweep: {}", error.message);
            }
        }
    }
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/health", get(api::health))
        .route("/v1/auth/challenge", post(api::challenge))
        .route("/v1/auth/verify", post(api::verify))
        .route("/v1/me", get(api::me).patch(api::set_profile))
        .route("/v1/lookup", get(api::lookup))
        .route("/v1/friends", get(api::friends))
        .route("/v1/friends/request", post(api::request_friend))
        .route("/v1/friends/accept", post(api::accept_friend))
        .route("/v1/friends/decline", post(api::decline_friend))
        .route("/v1/friends/block", post(api::block))
        .route("/v1/friends/unblock", post(api::unblock))
        .route("/v1/friends/{xuid}", delete(api::remove_friend))
        .route("/v1/parties", post(api::create_party))
        .route("/v1/parties/{id}", get(api::party).patch(api::set_party))
        .route("/v1/parties/{id}/join", post(api::join_party))
        .route("/v1/parties/{id}/leave", post(api::leave_party))
        .route("/v1/parties/{id}/kick", post(api::kick))
        .route("/v1/parties/{id}/promote", post(api::promote))
        .route("/v1/parties/{id}/session", post(api::set_party_session))
        .route("/v1/invites", post(api::invite))
        .route("/v1/invites/{id}", delete(api::dismiss_invite))
        .route("/v1/ws", get(ws::upgrade))
        // Convenience alias when a reverse proxy strips a prefix (e.g. /social/ws -> /ws).
        .route("/ws", get(ws::upgrade))
        .layer(DefaultBodyLimit::max(8 * 1024))
        .with_state(app)
}

/// Random bytes from the system. It has none only when it is broken, and
/// then nothing made here could be trusted.
pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system's random source");
    bytes
}

/// An answer that is a refusal: `{"error":{"code":…,"message":…}}`. Clients go
/// by the code; the message is for whoever reads their log.
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self { status, code, message: message.into() }
    }

    pub fn bad(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    pub fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", "sign in: the token is missing, expired or not from here")
    }

    pub fn forbidden(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, code, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    pub fn too_many() -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "too many requests; try again shortly")
    }

    pub fn busy() -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "busy", "the server is full; try again later")
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(error: rusqlite::Error) -> Self {
        eprintln!("xenon-live: database: {error}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "the server failed")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Json(serde_json::json!({ "error": { "code": self.code, "message": self.message } }));
        let mut response = (self.status, body).into_response();
        if matches!(self.status, StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE) {
            response.headers_mut().insert(RETRY_AFTER, HeaderValue::from_static("10"));
        }
        response
    }
}
