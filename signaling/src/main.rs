use std::process::ExitCode;

use remote_view_signaling::{router, Config};
use tokio::net::TcpListener;

const DEFAULT_LISTEN: &str = "127.0.0.1:8080";
const MIN_TOKEN_LEN: usize = 32;

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt().with_ansi(false).init();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let token = std::env::var("REMOTE_VIEW_TOKEN")
        .map_err(|_| "環境変数 REMOTE_VIEW_TOKEN が設定されていません")?;
    if token.len() < MIN_TOKEN_LEN {
        return Err(format!(
            "REMOTE_VIEW_TOKEN は{MIN_TOKEN_LEN}文字以上にしてください（例: openssl rand -hex 32）"
        ));
    }
    let listen = std::env::var("REMOTE_VIEW_LISTEN").unwrap_or_else(|_| DEFAULT_LISTEN.into());

    let listener = TcpListener::bind(&listen)
        .await
        .map_err(|e| format!("{listen} で待ち受けできません: {e}"))?;
    tracing::info!("listening on {listen}");
    axum::serve(listener, router(Config::new(token)))
        .await
        .map_err(|e| e.to_string())
}
