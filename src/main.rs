#![forbid(unsafe_code)]
//! The `xenon-live` server binary. Configured via three environment variables:
//! `XENON_LIVE_LISTEN` (`127.0.0.1:3078`), `XENON_LIVE_DB` (`xenon-live.db`),
//! and `XENON_LIVE_AUDIENCE` (`localhost`).

use std::{error::Error, net::SocketAddr};

use xenon_live::{App, Config, router};

/// Default loopback bind address (intended behind a TLS reverse proxy).
const LISTEN: &str = "127.0.0.1:3078";

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut config = Config::default();
    if let Ok(path) = std::env::var("XENON_LIVE_DB") {
        config.database = path.into();
    }
    if let Ok(audience) = std::env::var("XENON_LIVE_AUDIENCE") {
        config.audience = audience;
    }
    let listen = std::env::var("XENON_LIVE_LISTEN").unwrap_or_else(|_| LISTEN.to_owned());

    let app = App::new(config)?;
    let listener = tokio::net::TcpListener::bind(&listen).await?;
    println!("xenon-live: listening on {}, audience {}", listener.local_addr()?, app.config.audience);
    tokio::spawn(app.clone().sweep());
    let service = router(app).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, service).with_graceful_shutdown(asked_to_stop()).await?;
    Ok(())
}

async fn asked_to_stop() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("a SIGTERM handler");
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await.expect("a Ctrl+C handler");
}
