//! モニタの列挙。ID には `\\\\.\\DISPLAY1` のようなデバイス名を使う。

use anyhow::{Context, Result};
use remote_view_protocol::MonitorInfo;
use windows_capture::monitor::Monitor;

pub fn list() -> Result<Vec<MonitorInfo>> {
    let primary = primary_id()?;
    let monitors = Monitor::enumerate()?;
    // 列挙と問い合わせの間に外されたモニタは飛ばす。
    Ok(monitors
        .into_iter()
        .filter_map(|monitor| {
            let id = monitor.device_name().ok()?;
            Some(MonitorInfo {
                name: monitor.name().unwrap_or_else(|_| id.clone()),
                width: monitor.width().ok()?,
                height: monitor.height().ok()?,
                primary: id == primary,
                id,
            })
        })
        .collect())
}

pub fn primary_id() -> Result<String> {
    Ok(Monitor::primary()?.device_name()?)
}

pub fn find(id: &str) -> Result<Monitor> {
    Monitor::enumerate()?
        .into_iter()
        .find(|monitor| monitor.device_name().is_ok_and(|name| name == id))
        .with_context(|| format!("モニタ {id} がありません"))
}
