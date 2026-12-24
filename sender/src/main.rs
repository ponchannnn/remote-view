// 開発用のビルドだけ、ログを見るためにコンソールを残す。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod bandwidth;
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
mod update;
#[allow(dead_code)] // launcher と共有していて、片方だけが使う関数がある。
mod update_state;
mod video;

use std::{net::UdpSocket, panic::catch_unwind, time::Duration};

use windows::Win32::System::Diagnostics::Debug::{
    SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX,
};

/// ファイアウォールの確認画面を出すだけで終わる（scripts/install.ps1 が使う）。
const REQUEST_FIREWALL_ARG: &str = "--request-firewall";
const RESTART_DELAY: Duration = Duration::from_secs(5);

/// プロセスごと落ちたときは、タスクスケジューラが launcher から起動し直す（scripts/install.ps1）。
fn main() {
    // 異常終了しても、Windows のエラー画面を出さない。
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX)
    };
    if std::env::args().any(|arg| arg == REQUEST_FIREWALL_ARG) {
        return request_firewall();
    }
    logging::init();
    tracing::info!("起動しました (v{})", env!("CARGO_PKG_VERSION"));
    update::start();
    loop {
        // panic の内容は logging で設定したフックが記録する。
        if let Ok(Err(e)) = catch_unwind(run) {
            tracing::error!("ランタイムを作成できません: {e}");
        }
        tracing::warn!("{}秒後に内部で再起動します", RESTART_DELAY.as_secs());
        std::thread::sleep(RESTART_DELAY);
    }
}

/// Windows は、許可されていないプログラムが初めて待ち受けたときに確認画面を出す。
/// 最初の視聴まで待たずに済むよう、WebRTC と同じ待ち受けを短時間だけ行う。
fn request_firewall() {
    if let Ok(socket) = UdpSocket::bind("0.0.0.0:0") {
        let _ = socket.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = socket.recv(&mut [0; 1]);
    }
}

/// 前回の状態を引き継がないよう、毎回ランタイムから作り直す。
fn run() -> std::io::Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(signaling::run());
    Ok(())
}
