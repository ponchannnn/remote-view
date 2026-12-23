// 開発用のビルドだけ、ログを見るためにコンソールを残す。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod config;
mod control;
mod converter;
mod encoder;
mod keyframe_requests;
mod logging;
mod media_track;
mod monitors;
mod session;
mod signaling;
mod video;

use std::{panic::catch_unwind, time::Duration};

use windows::Win32::System::Diagnostics::Debug::{
    SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX,
};

const RESTART_DELAY: Duration = Duration::from_secs(5);

/// プロセスごと落ちたときは、タスクスケジューラが起動し直す（scripts/install.ps1）。
fn main() {
    // 異常終了しても、Windows のエラー画面を出さない。
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX)
    };
    logging::init();
    tracing::info!("起動しました (v{})", env!("CARGO_PKG_VERSION"));
    loop {
        // panic の内容は logging で設定したフックが記録する。
        if let Ok(Err(e)) = catch_unwind(run) {
            tracing::error!("ランタイムを作成できません: {e}");
        }
        tracing::warn!("{}秒後に内部で再起動します", RESTART_DELAY.as_secs());
        std::thread::sleep(RESTART_DELAY);
    }
}

/// 前回の状態を引き継がないよう、毎回ランタイムから作り直す。
fn run() -> std::io::Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(signaling::run());
    Ok(())
}
