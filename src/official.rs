//! The official launcher that is installed on this PC.
//!
//! The service that says which version is current wants its requests signed,
//! and the list of the game's files comes encrypted. Both are left to the
//! official launcher's own code: its program can run a script instead of
//! opening its window (Electron's Node mode), and `official_helper.js` has it
//! sign a text or unpack a list. No key is kept in this launcher or shown by
//! it, and an official launcher that signs differently after an update goes on
//! working here. What this costs is that the official launcher has to be
//! there. It need not run, and where it is not installed the few files this
//! takes are fetched instead (`parts.rs`).

use crate::i18n::tr;
use crate::region::Region;
use crate::t;
use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const HELPER: &str = include_str!("official_helper.js");
/// Where Windows notes what is installed, for all and for this user.
const PLACES: [(bool, &str); 3] = [
    (true, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
    (true, "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
    (false, "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
];
/// How long the official program may take over one request.
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct Official {
    pub region: Region,
    /// `AzurPromilia_35_C000`: what it calls itself in the registry.
    pub key: Option<String>,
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
    pub app_id: String,
    pub channel_code: String,
    pub signs: Vec<String>,
}

/// The official launcher that was found is of another region.
#[derive(Debug)]
pub struct WrongRegion(Region);

impl std::fmt::Display for WrongRegion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", t!("所选的官方启动器不是{}的，请在设置里重新选择", self.0.name()))
    }
}

impl std::error::Error for WrongRegion {}

/// There is no official launcher of this region, nor its parts.
#[derive(Debug)]
pub struct Missing(pub Region);

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", t!("没有找到{}的官方启动器。查询版本需要用到它自带的组件，请先安装它（安装后不必打开）。", self.0.name()))
    }
}

impl std::error::Error for Missing {}

/// `AzurPromilia_35_C000`: a name, the game's number and the channel.
fn is_key(name: &str, region: Region) -> bool {
    name.to_lowercase().contains("promilia") && name.rsplit('_').next() == Some(region.channel()) && name.matches('_').count() >= 2
}

/// The official launcher of `region` as Windows has it: its key and its folder.
fn installed(region: Region) -> Option<(String, Option<PathBuf>)> {
    PLACES.iter().find_map(|(machine, place)| {
        let name = crate::reg::names(*machine, place).into_iter().find(|n| is_key(n, region))?;
        let path = format!("{}\\{}", place, name);
        let key = if *machine { crate::reg::Key::open_machine(&path) } else { crate::reg::Key::open(&path, false) };
        let dir = key.and_then(|k| k.get_string("InstallLocation")).filter(|p| !p.is_empty()).map(PathBuf::from);
        Some((name, dir))
    })
}

pub fn numbers(version: &str) -> Vec<u64> {
    version.split('.').map(|part| part.parse().unwrap_or(0)).collect()
}

impl Official {
    /// Look for it where its installer says it is, then in its default place,
    /// and then for the parts of it that this launcher has fetched itself.
    /// PROMILIA_DEBUG_NO_OFFICIAL: as on a PC it is not installed on.
    pub fn find(region: Region, chosen: Option<&Path>) -> Result<Self> {
        let (key, dir) = installed(region).unzip();
        let key = key.or((region == Region::Cn).then(|| "AzurPromilia_35_C000".into()));
        let usual = (region == Region::Cn).then(|| PathBuf::from("C:\\AzurPromilia"));
        let places = [chosen.map(Path::to_path_buf), dir.flatten(), usual, Some(crate::parts::base(region))];
        let installed = if std::env::var_os("PROMILIA_DEBUG_NO_OFFICIAL").is_some() { 3 } else { 0 };
        places
            .into_iter()
            .skip(installed)
            .flatten()
            .find_map(|base| Self::at(region, &base))
            .map(|found| Self { key, ..found })
            .ok_or_else(|| Missing(region).into())
    }

    pub fn at(region: Region, base: &Path) -> Option<Self> {
        let whole = |dir: &Path| dir.join("launcher.exe").is_file() && dir.join("resources\\app.asar").is_file();
        let newest = std::fs::read_dir(base)
            .ok()?
            .flatten()
            .filter(|e| whole(&e.path()))
            .max_by_key(|e| numbers(&e.file_name().to_string_lossy()))?;
        Some(Self { region, key: None, base: base.to_path_buf(), root: newest.path() })
    }

    /// Whether these are only the parts, fetched by this launcher.
    pub fn is_only_parts(&self) -> bool {
        self.base == crate::parts::base(self.region)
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

    /// How it was come by, which it tells the service and the game.
    pub fn origin(&self) -> serde_json::Value {
        let read = std::fs::read(self.base.join("AppData\\delyinfo.json")).ok();
        read.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Where it keeps what it has installed, below HKEY_CURRENT_USER.
    pub fn game_key(&self) -> Option<String> {
        game_key(self.key.as_deref()?)
    }

    /// Signatures for `items`; `{launcherId}` in them is filled in.
    pub fn sign(&self, items: &[String]) -> Result<Signed> {
        let answer = self.ask(&serde_json::json!({ "op": "sign", "items": items }))?;
        let signed: Signed = serde_json::from_value(answer).context(tr("官方组件返回了无法识别的签名结果"))?;
        if signed.channel_code != self.region.channel() {
            bail!(WrongRegion(self.region));
        }
        if signed.signs.len() != items.len() || signed.signs.iter().any(|s| s.is_empty()) {
            bail!(tr("官方组件没有返回签名"));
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
        let text = done.and_then(|_| std::fs::read_to_string(&plain).context(tr("读取解开的文件清单失败")));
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
        let mut child = command.spawn().with_context(|| t!("无法运行官方组件 {}", self.exe().display()))?;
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
                bail!(tr("官方组件没有响应"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let text = reader.join().unwrap_or_default();
        parse_answer(&String::from_utf8_lossy(&text))
    }
}

/// `AzurPromilia_35_C000` is `Software\AzurPromilia\35_C000` there.
pub fn game_key(name: &str) -> Option<String> {
    let mut parts = name.rsplitn(3, '_');
    let (channel, game, maker) = (parts.next()?, parts.next()?, parts.next()?);
    Some(format!("Software\\{}\\{}_{}", maker, game, channel))
}

fn parse_answer(text: &str) -> Result<serde_json::Value> {
    let line = text.lines().rev().find_map(|l| l.strip_prefix("@@")).ok_or_else(|| anyhow!(tr("官方组件没有给出结果，可能是官方启动器更新后不再支持这种调用")))?;
    let value: serde_json::Value = serde_json::from_str(line)?;
    match value.get("error").and_then(|e| e.as_str()) {
        Some(why) => bail!("{}", t!("官方组件出错：{}", why)),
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
        let found = Official::at(Region::Tc, &dir).unwrap();
        assert_eq!(found.version(), "1.0.10.0");
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(Official::at(Region::Tc, &dir).is_none());
    }

    #[test]
    fn a_region_is_told_by_the_key_of_its_launcher() {
        assert!(is_key("AzurPromilia_35_C000", Region::Cn) && !is_key("AzurPromilia_35_C000", Region::Bili));
        assert!(is_key("AzurPromilia_1_C500", Region::Tc) && !is_key("Other_1_C500", Region::Tc) && !is_key("AzurPromilia_C500", Region::Tc));
        assert_eq!(game_key("AzurPromilia_35_C000").unwrap(), "Software\\AzurPromilia\\35_C000");
        assert!(game_key("AzurPromilia_C000").is_none());
    }

    #[test]
    fn an_answer_is_found_among_other_output() {
        assert_eq!(parse_answer("noise\n@@{\"ok\":true}\n").unwrap()["ok"], true);
        assert!(parse_answer("@@{\"error\":\"x\"}").unwrap_err().to_string().contains('x'));
        assert!(parse_answer("nothing").is_err());
    }
}
