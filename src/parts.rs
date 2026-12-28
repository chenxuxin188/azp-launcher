//! The parts of the official launcher that this one needs, for a PC the
//! official launcher is not installed on.
//!
//! The game's website, or for Bilibili its game centre, says where the
//! installer is. It is downloaded, its
//! signature is checked, and the few files `official.rs` works with are taken
//! out of it; the installer itself is never run. They are laid out as an
//! installed launcher is, so that everything else works with them the same.
//!
//! The signature is asked of the installer as a whole and not only of the
//! programs in it: among the files is a script, which has none of its own.
//! Whose region the parts are for they are asked themselves, before they are
//! put to use: the same maker signs those of China and of Bilibili.
//! They are kept in the cache, which goes when the launcher is uninstalled.

use crate::engine::{self, Job, Limit, Outcome};
use crate::i18n::tr;
use crate::official::{numbers, Official, WrongRegion};
use crate::region::{Region, Site};
use crate::t;
use crate::task::{Kind, Phase, Task};
use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// All that is taken out of the installer: 250 MB of the 370 an installed
/// one has.
const PARTS: [&str; 10] = [
    "launcher.exe",
    "ffmpeg.dll",
    "icudtl.dat",
    "snapshot_blob.bin",
    "v8_context_snapshot.bin",
    "res/app_config.dat",
    "resources/app.asar",
    "resources/app.asar.unpacked/node_modules/napi-cutils/package.json",
    "resources/app.asar.unpacked/node_modules/napi-cutils/dist/index.js",
    "resources/app.asar.unpacked/node_modules/napi-cutils/build/Release/cutils.node",
];
/// Beside the parts: the address of the installer they are from.
const ORIGIN: &str = "origin.txt";
const CONNECTIONS: usize = 16;
/// Nothing near this is an installer of the launcher (190 MB).
const LARGEST: u64 = 1 << 30;

fn store() -> PathBuf {
    crate::util::cache_dir().join("official")
}

/// Where the parts for `region` are, in a folder named after their version.
pub fn base(region: Region) -> PathBuf {
    store().join(region.id())
}

/// The installer the website has on offer.
#[derive(Clone, Debug, PartialEq)]
pub struct Installer {
    /// None where its name does not say.
    version: Option<String>,
    host: String,
    remote: String,
    size: u64,
}

impl Installer {
    /// Whether it has other parts than those of version `have`, which came
    /// from the address `origin`.
    fn is_news(&self, have: &str, origin: Option<&str>) -> bool {
        match &self.version {
            Some(version) => numbers(version) > numbers(have),
            None => origin != Some(self.remote.as_str()),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Downloads {
    #[serde(rename = "nativeLauncherDownloadUrl", alias = "pc_download_link")]
    url: String,
}

/// `AzurPromilia_setup_1.0.2.2_TC.exe` is of version 1.0.2.2.
fn version_in(name: &str) -> Option<&str> {
    let is_version = |part: &&str| part.split('.').count() == 4 && part.split('.').all(|n| !n.is_empty() && n.len() < 9 && n.bytes().all(|b| b.is_ascii_digit()));
    name.trim_end_matches(".exe").split(['_', '-']).find(is_version)
}

/// Server and path of the installer at `url`, and its version if it is named
/// after that.
fn take_apart(url: &str) -> Option<(String, String, Option<String>)> {
    let url = reqwest::Url::parse(url).ok().filter(|u| u.scheme() == "https")?;
    let version = version_in(url.path_segments()?.next_back().filter(|name| name.ends_with(".exe"))?).map(str::to_string);
    let host = format!("{}/", url.origin().ascii_serialization());
    let remote = url.as_str().strip_prefix(&host)?.to_string();
    Some((host, remote, version))
}

/// Ask the website, the way its download button does.
pub async fn look(region: Region) -> Result<Installer> {
    let http = crate::trust::with_windows(reqwest::Client::builder()).https_only(true).connect_timeout(Duration::from_secs(5)).timeout(Duration::from_secs(15));
    let (http, game) = match region.site() {
        Site::Own(game) => (http.build()?, game),
        Site::Bilibili(game) => {
            // It turns away whoever gives no name.
            let http = http.user_agent(crate::update::USER_AGENT).build()?;
            let ask = http.get("https://line1-h5-pc-api.biligame.com/game/detail/gameinfo").query(&[("game_base_id", game)]);
            return offered(&http, ask).await;
        }
    };
    let mut last = anyhow!(tr("没有可用的服务器"));
    for base in region.bases() {
        match offered(&http, question(&http, base, region, game)).await {
            Ok(found) => return Ok(found),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// What the game's own website asks its server `base`.
fn question(http: &reqwest::Client, base: &str, region: Region, game: &str) -> reqwest::RequestBuilder {
    use md5::Digest;
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis().to_string();
    // A checksum of the question, which every visitor's browser works out;
    // there is no key to it, unlike what the launcher's service asks for.
    let sum = crate::util::hex(&md5::Md5::digest(format!("{}gameId={}", at, game)));
    http.get(format!("{}/activity/web/download/info", base))
        .query(&[("gameId", game)])
        .header("timestamp", at)
        .header("sign", sum)
        .header("grp-channel-code", region.channel())
        .header("lang", region.lang())
}

/// The installer that the answer to `ask` names.
async fn offered(http: &reqwest::Client, ask: reqwest::RequestBuilder) -> Result<Installer> {
    let response = ask.send().await.context(tr("连接不上官方服务器"))?;
    let Downloads { url } = crate::api::unwrap(response.json().await.context(tr("官方服务器的回答无法识别"))?)?;
    let (host, remote, version) = take_apart(&url).ok_or_else(|| anyhow!("{}", t!("官网给出的安装包地址无法识别：{}", url)))?;
    let head = http.head(&url).send().await.and_then(|r| r.error_for_status()).context(tr("连接不上官方服务器"))?;
    let size = head.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse().ok()).filter(|n| (1..LARGEST).contains(n));
    let size = size.ok_or_else(|| anyhow!(tr("服务器给出的大小不对")))?;
    Ok(Installer { version, host, remote, size })
}

/// Download the installer and take the parts out of it. A download that is
/// stopped goes on the next time where it was.
pub async fn fetch(region: Region, found: &Installer, limit: Arc<Limit>, task: &Task) -> Result<Outcome> {
    crate::note!("fetching the official parts for {}: {}", region.id(), found.remote);
    let file = store().join(format!("installer-{}.exe", region.id()));
    let job = Job { name: tr("官方安装包").into(), path: file.clone(), size: found.size, md5: None, remote: found.remote.clone() };
    *task.phase.lock() = Phase::Downloading;
    let hosts = std::slice::from_ref(&found.host);
    if engine::run(vec![job], hosts, CONNECTIONS, limit, task.progress.clone(), task.cancel.clone(), |_| {}).await? == Outcome::Stopped {
        return Ok(Outcome::Stopped);
    }
    *task.phase.lock() = Phase::Finishing;
    let from = found.clone();
    let version = tokio::task::spawn_blocking(move || {
        let done = unpack(region, &file, &from);
        // Of no more use, and if it was not right it has to be fetched anew.
        let _ = std::fs::remove_file(&file);
        done
    })
    .await??;
    crate::note!("the official parts {} for {} are in place", version, region.id());
    Ok(Outcome::Done)
}

/// Fetch the parts again if there are newer ones than `have`: an old launcher
/// may one day not be answered any more. Returns whether there were.
pub async fn renew(region: Region, have: &str, limit: Arc<Limit>) -> Result<bool> {
    let found = look(region).await?;
    let origin = std::fs::read_to_string(base(region).join(have).join(ORIGIN)).ok();
    if !found.is_news(have, origin.as_deref()) {
        return Ok(false);
    }
    Ok(fetch(region, &found, limit, &Task::new(Kind::Parts)).await? == Outcome::Done)
}

/// Delete parts that newer ones have taken the place of, and what an
/// interrupted run has left. At the start, when nothing uses them.
pub fn prune() {
    let within = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    for region in Region::ALL {
        let Some(newest) = Official::at(region, &base(region)) else { continue };
        for old in within(&base(region)).into_iter().filter(|p| *p != newest.root) {
            let _ = std::fs::remove_dir_all(old);
        }
    }
    for left in within(&store()) {
        let unfinished = left.file_name().is_some_and(|n| n.to_string_lossy().starts_with("unpacking-"));
        // Not one that another launcher is at this very moment.
        let idle = std::fs::metadata(&left).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|t| t > Duration::from_secs(3600)));
        if unfinished && idle {
            let _ = std::fs::remove_dir_all(left);
        }
    }
}

/// The version the program `exe` says it is of.
fn version_of(exe: &Path) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO};
    let exe = crate::util::wide(exe);
    let size = unsafe { GetFileVersionInfoSizeW(exe.as_ptr(), std::ptr::null_mut()) };
    // Of a type that stands where the structure within may.
    let mut block = vec![0u32; size.div_ceil(4) as usize];
    let (mut at, mut len) = (std::ptr::null_mut(), 0u32);
    let root = crate::util::wide("\\");
    let found = size > 0
        && unsafe { GetFileVersionInfoW(exe.as_ptr(), 0, size, block.as_mut_ptr().cast()) != 0 }
        && unsafe { VerQueryValueW(block.as_ptr().cast(), root.as_ptr(), &mut at, &mut len) != 0 }
        && len as usize >= std::mem::size_of::<VS_FIXEDFILEINFO>();
    let (high, low) = found.then(|| unsafe { &*(at as *const VS_FIXEDFILEINFO) }).map(|i| (i.dwFileVersionMS, i.dwFileVersionLS))?;
    Some(format!("{}.{}.{}.{}", high >> 16, high & 0xffff, low >> 16, low & 0xffff))
}

/// Have the parts in `root` sign something, which shows that they work here
/// and whose they are.
fn try_out(region: Region, root: &Path) -> Result<()> {
    let parts = Official { region, key: None, base: base(region), root: root.to_path_buf() };
    match parts.sign(&["-".into()]) {
        Ok(_) => Ok(()),
        Err(e) if e.is::<WrongRegion>() => bail!("{}", t!("下载到的安装包不是{}的，没有使用它", region.name())),
        Err(e) => Err(e),
    }
}

/// Take the parts out of the installer `file`, if it is the maker's own.
/// Returns their version.
fn unpack(region: Region, file: &Path, from: &Installer) -> Result<String> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    // Nobody else can write to it from here until the parts are out.
    let opened = crate::fsx::patiently("opening", file, || std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(file));
    let opened = opened.with_context(|| t!("无法打开 {}", file.display()))?;
    let signer = crate::signer::organization(&opened, file).context(tr("官方安装包没有通过签名校验"))?;
    if region.maker() != signer {
        bail!("{}", t!("安装包的签名者是“{}”，不是{}的运营方，没有使用它", signer, region.name()));
    }
    let map = unsafe { memmap2::Mmap::map(&opened) }.with_context(|| t!("无法打开 {}", file.display()))?;
    let items = signed_part(&map).and_then(parts_in).ok_or_else(|| anyhow!(tr("安装包里没有找到所需的组件，可能是官方更换了打包方式")))?;

    let fresh = store().join(format!("unpacking-{}-{}", region.id(), std::process::id()));
    let _ = std::fs::remove_dir_all(&fresh);
    let written = items.iter().try_for_each(|item| item.write(&fresh)).context(tr("解出官方组件失败"));
    let placed = written.and_then(|()| try_out(region, &fresh)).and_then(|()| place(region, &fresh, from).context(tr("解出官方组件失败")));
    // Gone already, if they were put in place.
    let _ = std::fs::remove_dir_all(&fresh);
    placed
}

/// Put the parts in `fresh` where `Official` finds them. Returns the version
/// that is in use then.
fn place(region: Region, fresh: &Path, from: &Installer) -> Result<String> {
    let version = from.version.clone().or_else(|| version_of(&fresh.join("launcher.exe"))).context("no version")?;
    // The address alone can change, and those that are there may be at work.
    if let Some(have) = Official::at(region, &base(region)).filter(|have| numbers(&have.version()) >= numbers(&version)) {
        std::fs::write(have.root.join(ORIGIN), &from.remote)?;
        return Ok(have.version());
    }
    std::fs::write(fresh.join(ORIGIN), &from.remote)?;
    let place = base(region).join(&version);
    std::fs::create_dir_all(base(region))?;
    if place.exists() {
        std::fs::remove_dir_all(&place)?;
    }
    // A virus scanner may still be at the programs just written.
    crate::fsx::patiently("putting in place", &place, || std::fs::rename(fresh, &place))?;
    Ok(version)
}

fn u16_at(bytes: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn u32_at(bytes: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// Of a signed program, what comes before the signature. What is in the
/// signature's own place, or after it, the signature does not speak for.
fn signed_part(exe: &[u8]) -> Option<&[u8]> {
    let head = u32_at(exe, 0x3c)?;
    if exe.get(head..head + 4)? != b"PE\0\0" {
        return None;
    }
    // The directories stand further back in a 64-bit program; the
    // signature's is the fifth of them.
    let options = head + 24;
    let directories = options + if u16_at(exe, options)? == 0x20b { 112 } else { 96 };
    match u32_at(exe, directories + 4 * 8)? {
        0 => None,
        signature => exe.get(..signature),
    }
}

/// A file in a zip archive.
struct Item<'a> {
    name: String,
    method: usize,
    crc: u32,
    size: u64,
    data: &'a [u8],
}

impl Item<'_> {
    fn write(&self, root: &Path) -> Result<()> {
        let path = crate::util::safe_join(root, &self.name).context("a path that leads elsewhere")?;
        std::fs::create_dir_all(path.parent().unwrap_or(root))?;
        let plain: Box<dyn Read + '_> = match self.method {
            0 => Box::new(self.data),
            8 => Box::new(flate2::read::DeflateDecoder::new(self.data)),
            other => bail!("{}: unknown compression {}", self.name, other),
        };
        let mut read = flate2::CrcReader::new(plain);
        let mut file = std::fs::File::create(&path)?;
        let written = std::io::copy(&mut read.by_ref().take(self.size + 1), &mut file)?;
        if written != self.size || read.crc().sum() != self.crc {
            bail!("{}: damaged", self.name);
        }
        Ok(())
    }
}

/// The parts, from the archive in `bytes` that has them all. The installer
/// carries several, one after the other and with other things in between:
/// each is found by the record at its end, beginning with the last.
fn parts_in(bytes: &[u8]) -> Option<Vec<Item<'_>>> {
    (0..bytes.len().saturating_sub(21)).rev().filter(|at| bytes[*at..].starts_with(b"PK\x05\x06")).find_map(|end| {
        let mut items = archive(bytes, end)?;
        items.retain(|i| PARTS.contains(&i.name.as_str()));
        (items.len() == PARTS.len()).then_some(items)
    })
}

/// The files of the zip archive whose end record is at `end`; none if that
/// only looked like one.
fn archive(bytes: &[u8], end: usize) -> Option<Vec<Item<'_>>> {
    let mut at = end.checked_sub(u32_at(bytes, end + 12)?)?;
    // Places are given from the beginning of the archive, not of the file.
    let begin = at.checked_sub(u32_at(bytes, end + 16)?)?;
    let mut items = Vec::new();
    for _ in 0..u16_at(bytes, end + 10)? {
        if !bytes.get(at..)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        let name = bytes.get(at + 46..at + 46 + u16_at(bytes, at + 28)?)?;
        let local = begin + u32_at(bytes, at + 42)?;
        if !bytes.get(local..)?.starts_with(b"PK\x03\x04") {
            return None;
        }
        let from = local + 30 + u16_at(bytes, local + 26)? + u16_at(bytes, local + 28)?;
        items.push(Item {
            name: String::from_utf8_lossy(name).replace('\\', "/"),
            method: u16_at(bytes, at + 10)?,
            crc: u32_at(bytes, at + 16)? as u32,
            size: u32_at(bytes, at + 24)? as u64,
            data: bytes.get(from..from + u32_at(bytes, at + 20)?)?,
        });
        at += 46 + name.len() + u16_at(bytes, at + 30)? + u16_at(bytes, at + 32)?;
    }
    Some(items)
}

#[cfg(test)]
#[path = "parts_tests.rs"]
mod tests;
