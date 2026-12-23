mod audio;
mod config;
mod control;
mod converter;
mod encoder;
mod keyframe_requests;
mod media_track;
mod monitors;
mod session;
mod signaling;
mod video;

use tracing_subscriber::{
    filter::{LevelFilter, Targets},
    prelude::*,
};

#[tokio::main]
async fn main() {
    // WebRTC の各 crate は、使えない経路への送信失敗などを大量に出すので絞る。
    let filter = Targets::new()
        .with_default(LevelFilter::ERROR)
        .with_target("webrtc::peer_connection::driver", LevelFilter::OFF)
        .with_target(env!("CARGO_CRATE_NAME"), LevelFilter::INFO);
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(filter)
        .init();
    // FFmpeg は標準エラーに直接書く。失敗は戻り値で受け取ってこちらのログに出す。
    ffmpeg_next::log::set_level(ffmpeg_next::log::Level::Quiet);
    let config = config::wait_until_valid().await;
    signaling::run(config).await;
}
