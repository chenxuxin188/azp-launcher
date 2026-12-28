//! The official launcher that is installed on this PC.
//!
//! The service that says which version is current wants its requests signed,
//! and the list of the game's files comes encrypted. Both are left to the
//! official launcher's own code: its program can run a script instead of
//! opening its window (Electron's Node mode), and `official_helper.js` has it
//! sign a text or unpack a list. No key is kept in this launcher or shown by
//! it, and an official launcher that signs differently after an update goes on
//! working here. What this costs is that the official launcher has to stay
//! installed; it need not run.

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const HELPER: &str = include_str!("official_helper.js");
const UNINSTALL: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\AzurPromilia_35_C000";
/// How long the official program may take over one request.
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct Official {
    /// `C:\AzurPromilia`: the folder it was installed to.
    pub base: PathBuf,
    /// `C:\AzurPromilia\1.0.2.2`: its program, of the newest version there is.
    pub root: PathBuf,
}

/// Which launcher and channel the official one is, and the signatures asked for.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Signed {
    pub launcher_id: String,
    pub game_id: String,
    pub app_id: String,
    pub channel_code: String,
    pub signs: Vec<String>,
}

fn numbers(version: &str) -> Vec<u64> {
    version.split('.').map(|part| part.parse().unwrap_or(0)).collect()
}

impl Official {
    /// Look for it where its installer says it is, then in its default place.
    pub fn find(chosen: Option<&Path>) -> Result<Self> {
        let installed = || {
            let key = crate::reg::Key::open_machine(UNINSTALL).or_else(|| crate::reg::Key::open(UNINSTALL, false))?;
            key.get_string("InstallLocation").filter(|p| !p.is_empty()).map(PathBuf::from)
        };
        let places = [chosen.map(Path::to_path_buf), installed(), Some(PathBuf::from("C:\\AzurPromilia"))];
        places
            .into_iter()
            .flatten()
            .find_map(|base| Self::at(&base))
            .ok_or_else(|| anyhow!("没有找到官方启动器。查询版本需要用到它自带的组件，请先安装官方启动器（安装后不必打开）。"))
    }

    pub fn at(base: &Path) -> Option<Self> {
        let whole = |dir: &Path| dir.join("launcher.exe").is_file() && dir.join("resources\\app.asar").is_file();
        let newest = std::fs::read_dir(base)
            .ok()?
            .flatten()
            .filter(|e| whole(&e.path()))
            .max_by_key(|e| numbers(&e.file_name().to_string_lossy()))?;
        Some(Self { base: base.to_path_buf(), root: newest.path() })
    }

    pub fn exe(&self) -> PathBuf {
        self.root.join("launcher.exe")
    }

    pub fn version(&self) -> String {
        self.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// Whether its window (or its tray icon) is there: it may be downloading
    /// into the same folder, and deletes files it has not fetched itself.
    pub fn is_running(&self) -> bool {
        crate::fsx::is_running(&self.exe())
    }

    /// Signatures for `items`; `{launcherId}` in them is filled in.
    pub fn sign(&self, items: &[String]) -> Result<Signed> {
        let answer = self.ask(&serde_json::json!({ "op": "sign", "items": items }))?;
        let signed: Signed = serde_json::from_value(answer).context("官方组件返回了无法识别的签名结果")?;
        if signed.signs.len() != items.len() || signed.signs.iter().any(|s| s.is_empty()) {
            bail!("官方组件没有返回签名");
        }
        Ok(signed)
    }

    /// The text of the file list at `file`.
    pub fn unpack_index(&self, file: &Path) -> Result<String> {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = crate::util::cache_dir();
        std::fs::create_dir_all(&dir)?;
        let plain = dir.join(format!("index-{}-{}.txt", std::process::id(), n));
        let done = self.ask(&serde_json::json!({ "op": "index", "from": file, "to": plain }));
        let text = done.and_then(|_| std::fs::read_to_string(&plain).context("读取解开的文件清单失败"));
        let _ = std::fs::remove_file(&plain);
        text
    }

    fn ask(&self, request: &serde_json::Value) -> Result<serde_json::Value> {
        let mut command = Command::new(self.exe());
        command
            .arg("-e")
            .arg(HELPER)
            .arg(&self.root)
            .arg(request.to_string())
            .env("ELECTRON_RUN_AS_NODE", "1")
            // Its manifest asks for administrator rights where there are
            // any to have; signing needs none, and no prompt.
            .env("__COMPAT_LAYER", "RunAsInvoker")
            .env_remove("NODE_OPTIONS")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = command.spawn().with_context(|| format!("无法运行官方组件 {}", self.exe().display()))?;
        let mut out = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = std::io::Read::read_to_end(&mut out, &mut text);
            text
        });
        let begun = Instant::now();
        while child.try_wait()?.is_none() {
            if begun.elapsed() > PATIENCE {
                let _ = child.kill();
                let _ = child.wait();
                bail!("官方组件没有响应");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let text = reader.join().unwrap_or_default();
        parse_answer(&String::from_utf8_lossy(&text))
    }
}

fn parse_answer(text: &str) -> Result<serde_json::Value> {
    let line = text.lines().rev().find_map(|l| l.strip_prefix("@@")).ok_or_else(|| anyhow!("官方组件没有给出结果，可能是官方启动器更新后不再支持这种调用"))?;
    let value: serde_json::Value = serde_json::from_str(line)?;
    match value.get("error").and_then(|e| e.as_str()) {
        Some(why) => bail!("官方组件出错：{}", why),
        None => Ok(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_version_is_the_highest_not_the_last_in_the_alphabet() {
        let dir = std::env::temp_dir().join(format!("promilia-official-{}", std::process::id()));
        for v in ["1.0.9.0", "1.0.10.0", "AppData"] {
            std::fs::create_dir_all(dir.join(v).join("resources")).unwrap();
        }
        for v in ["1.0.9.0", "1.0.10.0"] {
            std::fs::write(dir.join(v).join("launcher.exe"), b"").unwrap();
            std::fs::write(dir.join(v).join("resources\\app.asar"), b"").unwrap();
        }
        let found = Official::at(&dir).unwrap();
        assert_eq!(found.version(), "1.0.10.0");
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(Official::at(&dir).is_none());
    }

    #[test]
    fn an_answer_is_found_among_other_output() {
        assert_eq!(parse_answer("noise\n@@{\"ok\":true}\n").unwrap()["ok"], true);
        assert!(parse_answer("@@{\"error\":\"x\"}").unwrap_err().to_string().contains('x'));
        assert!(parse_answer("nothing").is_err());
    }
}
