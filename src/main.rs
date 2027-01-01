#![forbid(unsafe_code)]
//! The `xenon-live` server binary, configured by the environment variables that
//! `README.md` lists.

use std::{error::Error, net::SocketAddr};

use xenon_live::{App, Config, demo, router, titles::Titles};

/// Default loopback bind address (intended behind a TLS reverse proxy).
const LISTEN: &str = "127.0.0.1:3078";

/// A variable that is `1` or `0`.
fn switch(name: &str, default: bool) -> Result<bool, String> {
    match std::env::var(name).as_deref() {
        Err(_) | Ok("") => Ok(default),
        Ok("1") => Ok(true),
        Ok("0") => Ok(false),
        Ok(other) => Err(format!("{name} is 1 or 0, not {other:?}")),
    }
}

const USAGE: &str = "usage: xenon-live [--demo]

Without arguments, the server, configured by environment variables (README.md).
--demo  a showcase: the web pages with made-up players, in memory and read-only.
        XENON_LIVE_LISTEN is the only variable it reads.";

fn from_environment() -> Result<Config, Box<dyn Error>> {
    let mut config = Config::default();
    if let Ok(path) = std::env::var("XENON_LIVE_DB") {
        config.database = path.into();
    }
    if let Ok(audience) = std::env::var("XENON_LIVE_AUDIENCE") {
        config.audience = audience;
    }
    if let Some(folder) = std::env::var_os("XENON_LIVE_TITLES_DIR").filter(|folder| !folder.is_empty()) {
        config.titles = Titles::load(folder.as_ref())?;
    }
    config.mw2_auth = switch("XENON_LIVE_MW2_AUTH", config.mw2_auth)?;
    config.web = switch("XENON_LIVE_PUBLIC_WEB", config.web)?;
    config.saves = switch("XENON_LIVE_SAVES_ENABLED", config.saves)?;
    if let Ok(size) = std::env::var("XENON_LIVE_SAVES_TOTAL_MB") {
        let size: u32 = size.parse().map_err(|_| "XENON_LIVE_SAVES_TOTAL_MB is a number of MiB")?;
        config.saves_total = i64::from(size) << 20;
    }
    Ok(config)
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let app = match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => App::new(from_environment()?)?,
        ["--demo"] => demo::app()?,
        ["--help" | "-h"] => {
            println!("{USAGE}");
            return Ok(());
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    let listen = std::env::var("XENON_LIVE_LISTEN").unwrap_or_else(|_| LISTEN.to_owned());
    let listener = tokio::net::TcpListener::bind(&listen).await?;
    println!("xenon-live: listening on {}, audience {}", listener.local_addr()?, app.config.audience);
    if app.config.demo {
        println!("xenon-live: a showcase with made-up players: http://{}/", listener.local_addr()?);
    }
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
