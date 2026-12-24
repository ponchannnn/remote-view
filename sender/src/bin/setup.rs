//! 1つのファイルで配る sender のセットアップ。
//!
//! 末尾に配布用の zip が付いている（scripts/package.ps1）。それを一時フォルダに展開して
//! scripts/install.ps1 を実行し、終わったら消す。引数はそのまま渡す。

use std::{env, fs, io, path::Path, process::Command};

fn main() {
    let dir = env::temp_dir().join(format!("remote-view-setup-{}", std::process::id()));
    let result = install(&dir);
    // 設定入りで作った zip には token があるので、必ず消す。
    let _ = fs::remove_dir_all(&dir);
    let is_ok = match result {
        Ok(is_ok) => is_ok,
        Err(e) => {
            println!("セットアップを始められません: {e}");
            false
        }
    };
    if !is_ok {
        println!("\n途中で止まりました。上の表示を確認して、もう一度実行してください。");
    }
    println!("\nEnter キーを押すと閉じます。");
    let _ = io::stdin().read_line(&mut String::new());
    std::process::exit(i32::from(!is_ok));
}

fn install(dir: &Path) -> io::Result<bool> {
    println!("ファイルを展開しています…");
    let exe = fs::File::open(env::current_exe()?)?;
    zip::ZipArchive::new(io::BufReader::new(exe))
        .and_then(|mut archive| archive.extract(dir))
        .map_err(io::Error::other)?;
    let status = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(dir.join(r"remote-view-sender\scripts\install.ps1"))
        .args(env::args_os().skip(1))
        .status()?;
    Ok(status.success())
}
