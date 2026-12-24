//! 自動更新。GitHub Releases の新版を取得して署名を検証し、視聴していないときに launcher へ渡す。

use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use ring::{digest, signature};
use serde::Deserialize;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::update_state::{write_synced, State, UpdateDir, LAUNCHER_ENV};

const RELEASE_URL: &str = "https://github.com/ponchannnn/remote-view/releases/latest/download";
/// 対になる秘密鍵は GitHub Actions の `release` 環境にある（docs/release.md）。receiver と同じ値。
const PUBLIC_KEY: [u8; 32] = [
    0xe0, 0x66, 0x01, 0x4d, 0x37, 0xc1, 0x80, 0x55, 0x84, 0x9c, 0x81, 0x05, 0x99, 0x2e, 0xa4, 0xe5,
    0x9a, 0x7f, 0x45, 0xcd, 0xe7, 0xaf, 0xb3, 0x50, 0x53, 0xb0, 0x6e, 0xfb, 0x13, 0xee, 0xd1, 0xa8,
];
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(60);
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const IDLE_POLL_INTERVAL: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const MAX_MANIFEST_SIZE: u64 = 64 * 1024;
const MAX_PACKAGE_SIZE: u64 = 512 * 1024 * 1024;
/// zip の中で、入れ替えるファイルがあるフォルダ。
const PACKAGE_APP_DIR: &str = "remote-view-sender/app/";
const LAUNCHER: &str = "remote-view-launcher.exe";

static VIEWERS: AtomicUsize = AtomicUsize::new(0);

/// 視聴中であることを示す。破棄すると終わる。
pub struct Viewing(());

impl Viewing {
    pub fn start() -> Self {
        VIEWERS.fetch_add(1, Ordering::SeqCst);
        Self(())
    }
}

impl Drop for Viewing {
    fn drop(&mut self) {
        VIEWERS.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    sender: Package,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    sha256: String,
}

/// サーバーに登録できたので、新版が動くとみなす。
pub fn confirm() {
    let Some(update) = managed_dir() else { return };
    if update.state() == State::Trial {
        match update.set_state(State::Idle) {
            Ok(()) => tracing::info!("update: v{} に更新しました", env!("CARGO_PKG_VERSION")),
            Err(e) => tracing::error!("update: 更新を確定できません: {e}"),
        }
    }
}

/// launcher から起動されたときだけ、定期的に確認する。
pub fn start() {
    let Some(update) = managed_dir() else { return };
    std::thread::spawn(move || {
        std::thread::sleep(FIRST_CHECK_DELAY);
        loop {
            match prepare(&update) {
                Ok(true) => hand_over(&update),
                Ok(false) => {}
                Err(e) => tracing::warn!("update: {e:#}"),
            }
            std::thread::sleep(CHECK_INTERVAL);
        }
    });
}

fn managed_dir() -> Option<UpdateDir> {
    std::env::var_os(LAUNCHER_ENV)?;
    let exe = std::env::current_exe().ok()?;
    Some(UpdateDir::new(exe.parent()?))
}

/// 視聴が終わるのを待って終了する。続きは launcher が行う。
fn hand_over(update: &UpdateDir) {
    while VIEWERS.load(Ordering::SeqCst) > 0 {
        std::thread::sleep(IDLE_POLL_INTERVAL);
    }
    match update.set_state(State::Ready) {
        Ok(()) => {
            tracing::info!("update: 入れ替えのため終了します");
            std::process::exit(0);
        }
        Err(e) => tracing::error!("update: 更新を始められません: {e}"),
    }
}

/// 新版があれば取得し、検証して `staged` に置く。
fn prepare(update: &UpdateDir) -> Result<bool> {
    // 前の更新を確かめている間は、次に進まない。
    if update.state() != State::Idle {
        return Ok(false);
    }
    // 署名を検証するので、取得元は変えられてもよい（試験用）。
    let base = std::env::var("REMOTE_VIEW_UPDATE_URL").unwrap_or_else(|_| RELEASE_URL.to_owned());
    let agent = agent();
    let get = |name: &str, limit| {
        download(&agent, &format!("{base}/{name}"), limit).with_context(|| name.to_owned())
    };

    let manifest = get("update.json", MAX_MANIFEST_SIZE)?;
    let manifest = verify(&manifest, &get("update.json.sig", MAX_MANIFEST_SIZE)?)?;
    let current = parse_version(env!("CARGO_PKG_VERSION"))?;
    // 古い版の署名も有効なので、戻すことは認めない。
    if parse_version(&manifest.version)? <= current || update.has_failed_recently(&manifest.version)
    {
        return Ok(false);
    }

    tracing::info!("update: v{} を取得します", manifest.version);
    let package = get(&manifest.sender.name, MAX_PACKAGE_SIZE)?;
    ensure!(
        hex(digest::digest(&digest::SHA256, &package).as_ref()) == manifest.sender.sha256,
        "取得したファイルが壊れています"
    );
    extract(&package, &update.staged())?;
    update.set_staged_version(&manifest.version)?;
    Ok(true)
}

fn agent() -> ureq::Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(REQUEST_TIMEOUT))
        .build()
        .into()
}

fn download(agent: &ureq::Agent, url: &str, limit: u64) -> Result<Vec<u8>> {
    let mut response = agent.get(url).call()?;
    Ok(response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()?)
}

/// 署名を確かめるまで、中身を解釈しない。
fn verify(manifest: &[u8], signature: &[u8]) -> Result<Manifest> {
    signature::UnparsedPublicKey::new(&signature::ED25519, PUBLIC_KEY)
        .verify(manifest, signature)
        .ok()
        .context("署名が正しくありません")?;
    Ok(serde_json::from_slice(manifest)?)
}

fn parse_version(text: &str) -> Result<[u64; 3]> {
    text.split('.')
        .map(str::parse)
        .collect::<Result<Vec<u64>, _>>()
        .ok()
        .and_then(|parts| parts.try_into().ok())
        .with_context(|| format!("版の形式が正しくありません: {text:?}"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn extract(package: &[u8], staged: &Path) -> Result<()> {
    if staged.exists() {
        std::fs::remove_dir_all(staged)?;
    }
    std::fs::create_dir_all(staged)?;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(package))?;
    let mut has_sender = false;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i)?;
        // Windows PowerShell の Compress-Archive は、区切りに \ を使う。
        let path = file.name()?.replace('\\', "/");
        let Some(name) = path.strip_prefix(PACKAGE_APP_DIR) else {
            continue;
        };
        // 動作中の launcher は上書きできない。
        if name.is_empty() || name == LAUNCHER {
            continue;
        }
        ensure!(
            Path::new(name).file_name() == Some(name.as_ref()),
            "想定外のファイル名です: {name:?}"
        );
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        let target: PathBuf = staged.join(name);
        write_synced(&target, &data)?;
        has_sender |= name == "remote-view-sender.exe";
    }
    ensure!(has_sender, "実行ファイルが入っていません");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // receiver のテストも同じファイルを読み、鍵と形式が揃っていることを確かめる。
    const MANIFEST: &[u8] = include_bytes!("../../docs/update-example/update.json");
    const SIGNATURE: &[u8] = include_bytes!("../../docs/update-example/update.json.sig");

    #[test]
    fn accepts_only_signed_manifests() {
        assert_eq!(verify(MANIFEST, SIGNATURE).unwrap().version, "0.0.1");
        let mut changed = MANIFEST.to_vec();
        *changed.last_mut().unwrap() ^= 1;
        assert!(verify(&changed, SIGNATURE).is_err());
        assert!(verify(MANIFEST, &SIGNATURE[1..]).is_err());
    }

    #[test]
    fn versions_are_compared_as_numbers() {
        let version = |text| parse_version(text).unwrap();
        assert!(version("0.10.0") > version("0.9.9"));
        assert!(version("1.0.0") > version("0.99.0"));
        for text in ["", "1.0", "1.0.0.0", "v1.0.0", "1.0.0-beta"] {
            assert!(parse_version(text).is_err(), "{text}");
        }
    }
}
