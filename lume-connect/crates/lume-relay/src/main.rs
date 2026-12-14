use std::path::PathBuf;

use clap::Parser;
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(name = "lume-relay", about = "Lean WebSocket relay for lume-connect")]
struct Args {
    /// Address to bind (place behind Caddy/Nginx TLS for WSS on :443).
    #[arg(long, env = "LUME_RELAY_BIND", default_value = "127.0.0.1:4781")]
    bind: String,

    /// Shared secret token (or pass --token-file).
    #[arg(long, env = "LUME_TOKEN")]
    token: Option<String>,

    /// Path to file containing shared secret token.
    #[arg(long, env = "LUME_TOKEN_FILE")]
    token_file: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let args = Args::parse();
    let token = match (args.token, args.token_file) {
        (Some(t), _) => t.trim().to_string(),
        (None, Some(path)) => std::fs::read_to_string(path)?.trim().to_string(),
        (None, None) => {
            return Err("provide --token / LUME_TOKEN or --token-file / LUME_TOKEN_FILE".into());
        }
    };
    if token.is_empty() {
        return Err("token must not be empty".into());
    }

    let listener = TcpListener::bind(&args.bind).await?;
    info!(bind = %args.bind, "lume-relay listening");
    lume_relay::run_server(listener, token).await?;
    Ok(())
}
