//! sender を起動し、新版が用意されていれば入れ替える。タスクスケジューラはこれを起動する。
//!
//! 動作中の実行ファイルは上書きできないので、入れ替えは別のプロセスから行う。ファイアウォールの許可は
//! 実行ファイルの場所ごとなので、sender の場所は変えない。このプログラム自体は自動では更新されないため、
//! 処理は最小限にする。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[path = "../update_state.rs"]
#[allow(dead_code)]
mod update_state;

use std::{
    ffi::OsStr,
    fs, io,
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread::sleep,
    time::{Duration, Instant},
};

use update_state::{write_synced, State, UpdateDir, LAUNCHER_ENV};
use windows::Win32::{
    Foundation::HANDLE,
    System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    },
};

const SENDER: &str = "remote-view-sender.exe";
/// 新版がこの時間内にサーバーへ登録できなければ、旧版へ戻す。
const TRIAL_TIME: Duration = Duration::from_secs(5 * 60);
const POLL_INTERVAL: Duration = Duration::from_millis(500);
/// ウイルス対策ソフトなどがファイルを一時的に開いていることがある。
const COPY_ATTEMPTS: u32 = 20;

fn main() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let dir = exe.parent().expect("exe is in a directory");
    let job = Job::new()?;
    run(dir, TRIAL_TIME, || {
        let mut command = Command::new(dir.join(SENDER));
        command.current_dir(dir).env(LAUNCHER_ENV, "1");
        let child = command.spawn()?;
        job.add(&child)?;
        Ok(child)
    })
}

/// 更新を進めながら sender を動かす。更新以外で sender が終わったら戻る（タスクが起動し直す）。
fn run(dir: &Path, trial_time: Duration, start: impl Fn() -> io::Result<Child>) -> io::Result<()> {
    let update = UpdateDir::new(dir);
    let previous = dir.join("update").join("previous");
    loop {
        match update.state() {
            State::Idle => {
                start()?.wait()?;
                if update.state() == State::Idle {
                    return Ok(());
                }
            }
            State::Ready => {
                let next = match back_up(dir, &previous) {
                    Ok(()) => State::Applying,
                    Err(e) => {
                        log(&format!("旧版を退避できないため、更新しません: {e}"));
                        mark_failed(dir, &update)?;
                        State::Idle
                    }
                };
                update.set_state(next)?;
            }
            State::Applying => {
                let next = match copy_files(&update.staged(), dir) {
                    Ok(()) => State::Trial,
                    Err(e) => {
                        log(&format!("新版を置けません: {e}"));
                        State::RollingBack
                    }
                };
                update.set_state(next)?;
            }
            State::Trial => {
                log(&format!("v{} を試します", update.staged_version()));
                if try_new_version(&update, trial_time, &start)? {
                    log("更新しました");
                } else {
                    log("新版がサーバーに登録できないため、旧版へ戻します");
                    update.set_state(State::RollingBack)?;
                }
            }
            State::RollingBack => {
                // 失敗したら状態を残して終わる。次の起動で続きから行う。
                copy_files(&previous, dir)?;
                mark_failed(dir, &update)?;
                update.set_state(State::Idle)?;
                log("旧版へ戻しました");
            }
        }
    }
}

/// sender は登録できると状態を Idle に戻す。その後は、終わるまで待って true を返す。
fn try_new_version(
    update: &UpdateDir,
    trial_time: Duration,
    start: impl Fn() -> io::Result<Child>,
) -> io::Result<bool> {
    // 壊れた実行ファイルは起動自体に失敗する。
    let Ok(mut child) = start() else {
        return Ok(false);
    };
    let deadline = Instant::now() + trial_time;
    while update.state() == State::Trial {
        if child.try_wait()?.is_some() {
            return Ok(update.state() != State::Trial);
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Ok(false);
        }
        sleep(POLL_INTERVAL);
    }
    child.wait()?;
    Ok(true)
}

fn mark_failed(dir: &Path, update: &UpdateDir) -> io::Result<()> {
    write_synced(
        &dir.join("update").join("failed"),
        update.staged_version().as_bytes(),
    )
}

/// sender と DLL を退避する。launcher 自身は入れ替えないので含めない。
fn back_up(dir: &Path, previous: &Path) -> io::Result<()> {
    if previous.exists() {
        fs::remove_dir_all(previous)?;
    }
    fs::create_dir_all(previous)?;
    for path in files(dir)? {
        if path.file_name() == Some(OsStr::new(SENDER))
            || path.extension() == Some(OsStr::new("dll"))
        {
            copy(&path, previous)?;
        }
    }
    Ok(())
}

fn copy_files(from: &Path, to: &Path) -> io::Result<()> {
    files(from)?.iter().try_for_each(|path| copy(path, to))
}

fn files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            files.push(entry.path());
        }
    }
    Ok(files)
}

fn copy(file: &Path, to: &Path) -> io::Result<()> {
    let target = to.join(file.file_name().expect("listed files have names"));
    let mut attempt = 1;
    loop {
        let result = fs::read(file).and_then(|data| write_synced(&target, &data));
        match result {
            Err(_) if attempt < COPY_ATTEMPTS => attempt += 1,
            result => return result,
        }
        sleep(POLL_INTERVAL);
    }
}

/// 更新のときだけ書くので、大きくならない。
fn log(message: &str) {
    let Some(base) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let dir = std::env::var_os("REMOTE_VIEW_LOG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(&base).join("remote-view").join("logs"));
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let _ = fs::create_dir_all(&dir);
    if let Ok(mut file) = fs::File::options()
        .create(true)
        .append(true)
        .open(dir.join("launcher.txt"))
    {
        let _ = io::Write::write_all(&mut file, format!("{at} {message}\r\n").as_bytes());
    }
}

/// launcher が終わると、中の sender も終わる。タスクを止めたときに sender だけが残るのを防ぐ。
struct Job(HANDLE);

impl Job {
    fn new() -> io::Result<Self> {
        // SAFETY: info はこの呼び出しの間だけ参照される。ハンドルは終了まで閉じない。
        unsafe {
            let job = CreateJobObjectW(None, None)?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of_val(&info) as u32,
            )?;
            Ok(Self(job))
        }
    }

    fn add(&self, child: &Child) -> io::Result<()> {
        // SAFETY: child のハンドルは有効。
        unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle()))? };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// 起動した時点の sender の中身を記録し、`behave` の動作をする sender の代わりを起動する。
    struct Fixture {
        dir: PathBuf,
        started: RefCell<Vec<String>>,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("rv-launcher-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("update/staged")).unwrap();
            fs::write(dir.join(SENDER), "old").unwrap();
            fs::write(dir.join("a.dll"), "old").unwrap();
            fs::write(dir.join("update/staged").join(SENDER), "new").unwrap();
            fs::write(dir.join("update/staged/a.dll"), "new").unwrap();
            fs::write(dir.join("update/staged/b.dll"), "new").unwrap();
            let update = UpdateDir::new(&dir);
            update.set_staged_version("9.9.9").unwrap();
            Self {
                dir,
                started: RefCell::default(),
            }
        }

        fn update(&self) -> UpdateDir {
            UpdateDir::new(&self.dir)
        }

        fn run(&self, behave: impl Fn(&str) -> &'static str) {
            std::env::set_var("REMOTE_VIEW_LOG_DIR", self.dir.join("logs"));
            run(&self.dir, Duration::from_secs(1), || {
                let version = fs::read_to_string(self.dir.join(SENDER))?;
                self.started.borrow_mut().push(version.clone());
                match behave(&version) {
                    "register" => self.update().set_state(State::Idle)?,
                    "corrupt" => return Err(io::ErrorKind::InvalidData.into()),
                    "hang" => {
                        return Command::new("ping")
                            .args(["-n", "30", "127.0.0.1"])
                            .stdout(std::process::Stdio::null())
                            .spawn()
                    }
                    _ => {}
                }
                Command::new("cmd").args(["/c", "exit"]).spawn()
            })
            .unwrap();
        }

        fn contents(&self) -> [String; 2] {
            [SENDER, "a.dll"].map(|name| fs::read_to_string(self.dir.join(name)).unwrap())
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn new_version_stays_once_it_registers() {
        let fixture = Fixture::new("ok");
        fixture.update().set_state(State::Ready).unwrap();
        fixture.run(|_| "register");
        assert_eq!(fixture.contents(), ["new", "new"]);
        assert!(!fixture.update().has_failed_recently("9.9.9"));
        assert_eq!(fixture.started.borrow()[0], "new");
    }

    #[test]
    fn broken_versions_are_rolled_back() {
        for failure in ["exit", "corrupt", "hang"] {
            let fixture = Fixture::new(failure);
            fixture.update().set_state(State::Ready).unwrap();
            fixture.run(|version| if version == "new" { failure } else { "exit" });
            assert_eq!(fixture.contents(), ["old", "old"], "{failure}");
            assert_eq!(*fixture.started.borrow(), ["new", "old"], "{failure}");
            assert!(fixture.update().has_failed_recently("9.9.9"));
            assert!(!fixture.update().has_failed_recently("9.9.10"));
        }
    }

    /// 上書きの途中で電源が切れても、残りを置き直す。
    #[test]
    fn interrupted_steps_are_resumed() {
        let fixture = Fixture::new("resume");
        back_up(&fixture.dir, &fixture.dir.join("update/previous")).unwrap();
        fs::write(fixture.dir.join(SENDER), "ha").unwrap();
        fixture.update().set_state(State::Applying).unwrap();
        fixture.run(|_| "register");
        assert_eq!(fixture.contents(), ["new", "new"]);

        fs::write(fixture.dir.join(SENDER), "ha").unwrap();
        fixture.update().set_state(State::RollingBack).unwrap();
        fixture.run(|_| "exit");
        assert_eq!(fixture.contents(), ["old", "old"]);
    }
}
