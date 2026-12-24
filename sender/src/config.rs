//! 環境固有の設定。リポジトリや配布物には含めず、インストール先とも別の場所に置く。

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use serde::Deserialize;

const RETRY_INTERVAL: Duration = Duration::from_secs(10);

// token を含むので Debug は実装しない。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub signaling_url: String,
    pub token: String,
    /// receiver がこの PC を識別する ID。省略するとコンピューター名。
    #[serde(default = "computer_name")]
    pub id: String,
    /// receiver に表示する名前。
    pub name: Option<String>,
}

fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "sender".to_owned())
}

/// 設定ファイルが正しく置かれるまで待つ（通知は出さず、ログにだけ残す）。
pub async fn wait_until_valid() -> Config {
    let path = path();
    let mut last_error = String::new();
    loop {
        match load(&path).await {
            Ok(config) => return config,
            Err(e) => {
                let error = format!("{e:#}");
                if error != last_error {
                    tracing::error!("設定を読み込めません: {error}");
                    last_error = error;
                }
            }
        }
        tokio::time::sleep(RETRY_INTERVAL).await;
    }
}

/// 既定は `%ProgramData%\remote-view\sender.toml`。開発時は環境変数で差し替えられる。
fn path() -> PathBuf {
    if let Some(path) = std::env::var_os("REMOTE_VIEW_CONFIG") {
        return path.into();
    }
    let base = std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into());
    Path::new(&base).join("remote-view").join("sender.toml")
}

async fn load(path: &Path) -> Result<Config> {
    let text = tokio::fs::read_to_string(path)
        .await
        .with_context(|| path.display().to_string())?;
    parse(&text).with_context(|| path.display().to_string())
}

fn parse(text: &str) -> Result<Config> {
    // toml のエラー全文は該当行（token を含みうる）を引用するため、要点だけを使う。
    let config: Config = toml::from_str(text).map_err(|e| anyhow::anyhow!("{}", e.message()))?;
    ensure!(
        config.signaling_url.starts_with("wss://") || config.signaling_url.starts_with("ws://"),
        "signaling_url は wss:// で始めてください"
    );
    ensure!(!config.token.is_empty(), "token が空です");
    ensure!(!config.id.is_empty(), "id が空です");
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_file_is_valid() {
        let config = parse(include_str!("../sender.example.toml")).unwrap();
        assert_eq!(config.signaling_url, "wss://rv.example.com/ws");
        assert_eq!(config.id, computer_name());
    }

    #[test]
    fn errors_do_not_leak_token() {
        for text in [
            "signaling_url = 'wss://a'\ntoken = 'secret' x\nid = 'a'",
            "signaling_url = 'https://a'\ntoken = 'secret'\nid = 'a'",
            "signaling_url = 'wss://a'\ntoken = 'secret'\nid = ''",
        ] {
            let error = format!("{:#}", parse(text).err().unwrap());
            assert!(!error.contains("secret"), "{error}");
        }
    }
}
