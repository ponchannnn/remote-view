//! ログ。画面には出さず、日ごとのファイルに書く。

use std::path::{Path, PathBuf};

use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::{
    filter::{LevelFilter, Targets},
    prelude::*,
};

const MAX_FILES: usize = 14;

pub fn init() {
    // WebRTC の各 crate は、使えない経路への送信失敗などを大量に出すので絞る。
    let filter = Targets::new()
        .with_default(LevelFilter::ERROR)
        .with_target("webrtc::peer_connection::driver", LevelFilter::OFF)
        .with_target(env!("CARGO_CRATE_NAME"), LevelFilter::INFO);
    let directory = directory();
    // フォルダがないと、tracing-appender が標準エラーに書いてしまう。
    let _ = std::fs::create_dir_all(&directory);
    // ファイルを作れなくても、知らせる先がないのでそのまま動かす。
    let file = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("sender")
        .filename_suffix("log")
        .max_log_files(MAX_FILES)
        .build(directory)
        .ok()
        .map(|file| {
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(file)
        });
    // 開発用のビルドだけ、コンソールにも出す。
    let console = cfg!(debug_assertions).then(tracing_subscriber::fmt::layer);
    tracing_subscriber::registry()
        .with(file)
        .with(console)
        .with(filter)
        .init();

    // FFmpeg は標準エラーに直接書く。失敗は戻り値で受け取ってこちらのログに出す。
    ffmpeg_next::log::set_level(ffmpeg_next::log::Level::Quiet);
    std::panic::set_hook(Box::new(|info| {
        let thread = std::thread::current();
        tracing::error!("panic ({}): {info}", thread.name().unwrap_or("無名"));
    }));
}

/// 既定は `%LOCALAPPDATA%\remote-view\logs`。開発時は環境変数で差し替えられる。
fn directory() -> PathBuf {
    if let Some(directory) = std::env::var_os("REMOTE_VIEW_LOG_DIR") {
        return directory.into();
    }
    let base = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    base.join(Path::new("remote-view").join("logs"))
}
