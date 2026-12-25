use rustgres::{AppState, config::Config, http::router, pg::connect::ConnConfig, store::Store};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    process::ExitCode,
    time::Duration,
};

fn main() -> ExitCode {
    // `args` would print one that is not UTF-8.
    let command = std::env::args_os().nth(1);
    match command.as_ref().map(|command| command.to_str()) {
        None | Some(Some("serve")) => serve(),
        Some(Some("healthcheck")) => healthcheck(),
        // Not repeated, because it can be an address with a password.
        Some(_) => fail("Unknown command. Use serve or healthcheck."),
    }
}

fn fail(message: &str) -> ExitCode {
    eprintln!("{message}");
    ExitCode::from(2)
}

fn serve() -> ExitCode {
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(message) => return fail(&message),
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => return fail(&format!("Cannot start: {e}")),
    };
    match runtime.block_on(run(config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => fail(&message),
    }
}

async fn run(config: Config) -> Result<(), String> {
    let port = config.port;
    if let Some(url) = &config.database_url {
        ConnConfig::from_url(url.expose()).map_err(|e| format!("DATABASE_URL: {e}"))?;
    }
    let key = config.key.as_ref().map(|key| *key.expose());
    let store = Store::open(&config.data_dir, key).map_err(|e| e.to_string())?;
    let app = router(AppState::new(config, store));
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port))
        .await
        .map_err(|e| format!("Cannot listen on port {port}: {e}"))?;
    println!("Rustgres is ready on port {port}.");
    // Open streams must not delay exit, so stop on the signal instead of draining connections.
    tokio::select! {
        result = async { axum::serve(listener, app).await } => result.map_err(|e| e.to_string()),
        () = stop_signal() => Ok(()),
    }
}

async fn stop_signal() {
    let interrupt = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = interrupt => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = interrupt.await;
}

fn healthcheck() -> ExitCode {
    let port = std::env::var("RUSTGRES_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8432);
    let healthy = (|| -> std::io::Result<bool> {
        let timeout = Duration::from_secs(2);
        let mut stream =
            TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.write_all(b"GET /healthz HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        Ok(response.split(' ').nth(1) == Some("200"))
    })();
    if healthy.unwrap_or(false) { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
