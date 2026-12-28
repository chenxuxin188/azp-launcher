//! What the game itself downloads after it has been started.
//!
//! The version that is installed comes with resources of its own; those that
//! changed since are fetched by the game, over few connections. Which ones
//! it needs is in the lists (YooAsset's manifests) it saves before that, so
//! once it has been started after an update, the launcher can fetch the rest
//! over many connections and put it where the game would have. The game goes
//! through that folder when it starts and takes what it finds.
//!
//! Only the lists and the public download servers are used. Which version is
//! current is asked by the game, not here: that takes its account.

use crate::engine::{self, Job, Limit, Outcome, Told};
use crate::i18n::tr;
use crate::region::Region;
use crate::t;
use crate::task::{Phase, Task};
use anyhow::{bail, Context, Result};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const PACKAGES: [&str; 4] = ["raw_base_package", "default_package", "raw_streaming_package", "raw_nostreaming_package"];
/// How much of the end of a list is read for its table: room for 170,000
/// files, where the longest list has 27,000.
const TAIL: u64 = 8 << 20;
const RECORD: usize = 48;
/// What the names of the lists begin with: China's, and Taiwan's.
const PREFIXES: [&str; 2] = ["00_", "0release_"];
/// When the servers have none of this many files, it is not the files.
const REFUSED: usize = 20;
/// The names are numbers to this base, twelve letters in each.
const LETTERS: &[u8; 38] = b"\x000123456789abcdefghijklmnopqrstuvwxyz.";
const WORD: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Bundle {
    name: String,
    size: u64,
    crc: u32,
}

/// A file the game is going to download, and the folder it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Need {
    bundle: Bundle,
    folder: PathBuf,
    version: String,
}

fn word(mut number: u64) -> Option<String> {
    let mut letters = Vec::with_capacity(WORD);
    while number > 0 {
        match LETTERS[(number % 38) as usize] {
            0 => return None,
            letter => letters.push(letter),
        }
        number /= 38;
    }
    letters.reverse();
    String::from_utf8(letters).ok()
}

fn name(high: u64, low: u64) -> Option<String> {
    let (high, low) = (word(high)?, word(low)?);
    (high.is_empty() || low.len() == WORD).then(|| high + &low)
}

/// One record: the file's name, the name without its ending, the size, a
/// number that is of no use here, and the CRC-32.
fn bundle(record: &[u8]) -> Option<Bundle> {
    let long = |n: usize| u64::from_le_bytes(record[n * 8..n * 8 + 8].try_into().unwrap());
    let (file, stem, size) = (name(long(0), long(1))?, name(long(2), long(3))?, long(4));
    // It becomes part of a path and of an address.
    let plain = !stem.is_empty() && !stem.contains('.') && file.strip_suffix(".r") == Some(&stem);
    let crc = u32::from_le_bytes(record[44..48].try_into().unwrap());
    (plain && size < 1 << 40).then_some(Bundle { name: file, size, crc })
}

/// The table a list ends with. How long it is stands before it, so it is
/// found by going back from the end, a record at a time.
fn table(tail: &[u8]) -> Option<Vec<Bundle>> {
    (1..=tail.len().checked_sub(4)? / RECORD).find_map(|n| {
        let from = tail.len() - n * RECORD;
        let count = u32::from_le_bytes(tail[from - 4..from].try_into().unwrap());
        if count as usize != n {
            return None;
        }
        tail[from..].as_chunks::<RECORD>().0.iter().map(|r| bundle(r)).collect()
    })
}

fn read_table(path: &Path) -> Result<Vec<Bundle>> {
    let wrong = || t!("无法识别游戏的资源清单 {}，可能是游戏更换了格式", path.display());
    let mut file = std::fs::File::open(path).with_context(wrong)?;
    let mut magic = [0; 4];
    file.read_exact(&mut magic).with_context(wrong)?;
    if &magic != b"OOY\0" {
        bail!(wrong());
    }
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(TAIL)))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    table(&tail).with_context(wrong)
}

/// The list the game saved last for a package, and the version it is of.
fn list(folder: &Path, package: &str) -> Option<(PathBuf, String)> {
    let files = std::fs::read_dir(folder.join("ManifestFiles")).ok()?.flatten();
    let known = files.filter_map(|f| {
        let name = f.file_name().into_string().ok()?;
        let version = PREFIXES.iter().find_map(|p| name.strip_prefix(p))?.strip_prefix(package)?.strip_prefix('_')?.strip_suffix(".bytes")?;
        let digits = !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit());
        digits.then_some((f.metadata().ok()?.modified().ok()?, f.path(), version.to_string()))
    });
    known.max().map(|(_, path, version)| (path, version))
}

/// Whether a list is all there: its MD5 is beside it.
fn whole(list: &Path) -> bool {
    let said = std::fs::read_to_string(list.with_extension("hash")).ok().and_then(|h| crate::util::hex_to_md5(h.trim()));
    said.is_some() && engine::md5_of(list, &CancellationToken::new(), |_| {}).ok() == said
}

fn sizes(folder: &Path) -> HashMap<String, u64> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    files.filter_map(|f| Some((f.file_name().into_string().ok()?, f.metadata().ok()?.len()))).collect()
}

/// Files the lists name and the servers do not have, by version. The game
/// does without them as well.
fn gone_note(game: &Path) -> PathBuf {
    crate::game::index_dir(game).join("promilia-resources-gone.txt")
}

/// What the game would download at its next start, as far as its lists tell.
/// `careful`: make sure of the lists first, which reads all of them.
fn needed(game: &Path, careful: bool) -> Result<Vec<Need>> {
    let data = game.join("AzurPromilia_Data");
    let gone = std::fs::read_to_string(gone_note(game)).unwrap_or_default();
    let gone: HashSet<&str> = gone.lines().collect();
    let mut all = Vec::new();
    for package in PACKAGES {
        let own = data.join(".res").join(package);
        let Some((path, version)) = list(&own, package) else { continue };
        if careful && !whole(&path) {
            bail!(tr("游戏的资源清单不完整，请再进入一次游戏，看到下载提示后退出"));
        }
        let folder = own.join("BundleFiles");
        let (shipped, fetched) = (sizes(&data.join("StreamingAssets\\.res").join(package)), sizes(&folder));
        let there = |b: &Bundle| [&shipped, &fetched].iter().any(|have| have.get(&b.name) == Some(&b.size));
        let wanted = read_table(&path)?.into_iter().filter(|b| !there(b) && !gone.contains(format!("{} {}", version, b.name).as_str()));
        all.extend(wanted.map(|bundle| Need { bundle, folder: folder.clone(), version: version.clone() }));
    }
    Ok(all)
}

/// How many bytes the game would download at its next start. 0 as well where
/// that cannot be told.
pub fn pending(game: &Path, region: Region) -> u64 {
    if region.resources().is_none() {
        return 0;
    }
    match needed(game, false) {
        Ok(all) => all.iter().map(|n| n.bundle.size).sum(),
        Err(e) => {
            crate::note!("the game's resources: {:#}", e);
            0
        }
    }
}

fn crc_of(path: &Path) -> std::io::Result<u32> {
    let (mut file, mut hasher, mut buffer) = (std::fs::File::open(path)?, crc32fast::Hasher::new(), vec![0; 1 << 20]);
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hasher.finalize()),
            n => hasher.update(&buffer[..n]),
        }
    }
}

/// Fetch what the game would. `Stopped` when it was paused; running it again
/// goes on from there.
pub async fn run(game: &Path, region: Region, connections: usize, limit: Arc<Limit>, task: &Arc<Task>) -> Result<Outcome> {
    let (hosts, folder) = region.resources().context(tr("这个区服还不支持下载游戏内资源"))?;
    let hosts: Vec<String> = hosts.iter().map(|h| h.to_string()).collect();
    fetch(game, &hosts, folder, connections, limit, task).await
}

async fn fetch(game: &Path, hosts: &[String], remote: &str, connections: usize, limit: Arc<Limit>, task: &Arc<Task>) -> Result<Outcome> {
    if crate::game::is_running(game) {
        bail!(tr("游戏正在运行，请先退出游戏"));
    }
    let root = game.to_path_buf();
    let mut left = tokio::task::spawn_blocking(move || needed(&root, true)).await??;
    let bytes = left.iter().map(|n| n.bundle.size).sum();
    crate::note!("Resources: {} files to fetch, {}", left.len(), crate::util::fmt_bytes(bytes));
    // Not beside the game's own files: it is not to come upon half a one.
    let stage = crate::game::index_dir(game).join("resources");
    let begun = std::time::Instant::now();
    for round in 0..4 {
        if left.is_empty() {
            break;
        }
        // A server that gives something else than the list says.
        if round == 3 {
            bail!("{}", t!("{} 多次下载后校验仍不通过", left[0].bundle.name));
        }
        let job = |n: &Need| Job { name: n.bundle.name.clone(), path: stage.join(&n.bundle.name), size: n.bundle.size, md5: None, remote: format!("{}{}", remote, n.bundle.name) };
        let jobs: Vec<Job> = left.iter().map(job).collect();
        crate::task::room(game, &jobs)?;
        let asked = jobs.len();
        *task.phase.lock() = Phase::Downloading;
        task.progress.done.store(0, Relaxed);
        task.progress.files_done.store(0, Relaxed);

        let by_name: Arc<HashMap<String, Need>> = Arc::new(left.drain(..).map(|n| (n.bundle.name.clone(), n)).collect());
        let (wrong, missing, trouble) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(None)));
        let stop = task.cancel.child_token();
        let told = Told {
            finished: {
                let (by_name, wrong, trouble, stop) = (by_name.clone(), wrong.clone(), trouble.clone(), stop.clone());
                Box::new(move |job: &Job| {
                    let need = &by_name[&job.name];
                    match settle(&job.path, need) {
                        Ok(true) => {}
                        Ok(false) => wrong.lock().push(need.clone()),
                        Err(e) => {
                            trouble.lock().get_or_insert(engine::disk_error(&job.name, e));
                            stop.cancel();
                        }
                    }
                })
            },
            gone: Some({
                let (by_name, missing) = (by_name.clone(), missing.clone());
                Box::new(move |job: &Job| missing.lock().push(by_name[&job.name].clone()))
            }),
        };
        let outcome = engine::run_telling(jobs, hosts, connections, limit.clone(), task.progress.clone(), stop, told).await;
        if let Some(e) = trouble.lock().take() {
            return Err(e);
        }
        // Noting these would keep them from ever being asked for again.
        if asked >= REFUSED && missing.lock().len() == asked {
            bail!(tr("下载服务器没有提供清单里的任何文件，请再进入一次游戏，看到下载提示后退出，然后重试"));
        }
        note_gone(game, &missing.lock());
        if outcome? == Outcome::Stopped {
            return Ok(Outcome::Stopped);
        }
        left = std::mem::take(&mut *wrong.lock());
    }
    let _ = std::fs::remove_dir(&stage); // Only goes if it is empty.
    crate::note!("Resources: {} in {:.0} s", crate::util::fmt_bytes(task.progress.received.load(Relaxed)), begun.elapsed().as_secs_f64());
    Ok(Outcome::Done)
}

/// Put a file that has come in where the game looks for it, if it is right.
fn settle(from: &Path, need: &Need) -> std::io::Result<bool> {
    if crc_of(from)? != need.bundle.crc {
        crate::note!("{} came out wrong", need.bundle.name);
        std::fs::remove_file(from)?;
        return Ok(false);
    }
    std::fs::create_dir_all(&need.folder)?;
    let to = need.folder.join(&need.bundle.name);
    crate::fsx::patiently("putting in place", &to, || std::fs::rename(from, &to))?;
    Ok(true)
}

/// Written anew each time: what an earlier version lacked is of no use.
fn note_gone(game: &Path, missing: &[Need]) {
    if missing.is_empty() {
        return;
    }
    let path = gone_note(game);
    let now: HashSet<&str> = missing.iter().map(|n| n.version.as_str()).collect();
    let before = std::fs::read_to_string(&path).unwrap_or_default();
    let kept = before.lines().filter(|l| l.split(' ').next().is_some_and(|v| now.contains(v))).map(str::to_string);
    let mut lines: Vec<String> = kept.chain(missing.iter().map(|n| format!("{} {}", n.version, n.bundle.name))).collect();
    lines.sort();
    lines.dedup();
    crate::note!("Resources: the servers do not have {}", missing.iter().map(|n| n.bundle.name.as_str()).collect::<Vec<_>>().join(", "));
    if let Err(e) = std::fs::write(&path, lines.join("\n") + "\n") {
        crate::note!("{}: {}", path.display(), e);
    }
}

#[cfg(test)]
#[path = "resources_tests.rs"]
mod tests;
