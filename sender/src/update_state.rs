//! 更新の進み具合。sender が新版を用意し、launcher が入れ替える。ファイルに残すので、途中で電源が
//! 切れても続きから再開できる。

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

/// launcher が sender に渡す。これがなければ（開発中の起動など）、sender は更新しない。
pub const LAUNCHER_ENV: &str = "REMOTE_VIEW_LAUNCHER";
/// 失敗した版を、もう一度試すまでの時間。回線断のせいで失敗した可能性もある。
const RETRY_FAILED_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    /// 検証済みの新版が `staged` に揃っている。
    Ready,
    /// 旧版は `previous` に退避済みで、新版を上書きしている。
    Applying,
    /// 新版を起動し、サーバーに登録できるのを待っている。
    Trial,
    /// 旧版を書き戻している。
    RollingBack,
}

const NAMES: [(State, &str); 4] = [
    (State::Ready, "ready"),
    (State::Applying, "applying"),
    (State::Trial, "trial"),
    (State::RollingBack, "rolling-back"),
];

/// インストール先の `update` フォルダ。
pub struct UpdateDir(PathBuf);

impl UpdateDir {
    pub fn new(install_dir: &Path) -> Self {
        Self(install_dir.join("update"))
    }

    pub fn staged(&self) -> PathBuf {
        self.0.join("staged")
    }

    pub fn state(&self) -> State {
        let text = fs::read_to_string(self.0.join("state")).unwrap_or_default();
        NAMES
            .iter()
            .find(|(_, name)| *name == text)
            .map_or(State::Idle, |(state, _)| *state)
    }

    pub fn set_state(&self, state: State) -> io::Result<()> {
        let path = self.0.join("state");
        let Some((_, name)) = NAMES.iter().find(|(s, _)| *s == state) else {
            return match fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        };
        // 書きかけの内容を読まれないよう、別名で書いてから置き換える。
        let temporary = self.0.join("state.tmp");
        write_synced(&temporary, name.as_bytes())?;
        fs::rename(temporary, path)
    }

    /// `staged` の版。
    pub fn staged_version(&self) -> String {
        fs::read_to_string(self.0.join("version")).unwrap_or_default()
    }

    pub fn set_staged_version(&self, version: &str) -> io::Result<()> {
        write_synced(&self.0.join("version"), version.as_bytes())
    }

    pub fn has_failed_recently(&self, version: &str) -> bool {
        let path = self.0.join("failed");
        let is_recent = fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            // 時計が戻されて経過時間が負になったときは、最近とみなす。
            .is_ok_and(|at| at.elapsed().unwrap_or_default() < RETRY_FAILED_AFTER);
        is_recent && fs::read_to_string(path).is_ok_and(|failed| failed == version)
    }
}

pub fn write_synced(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    io::Write::write_all(&mut file, data)?;
    file.sync_all()
}
