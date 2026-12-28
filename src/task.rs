//! Installing, updating, checking and pre-downloading the game.

use crate::t;
use crate::i18n::tr;
use crate::api::{Api, Release, Versions};
use crate::engine::{self, Job, Limit, Outcome, Progress};
use crate::game::{self, Version};
use crate::index::{Entry, Index};
use anyhow::{bail, Context, Result};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Bring the game to the current version: from nothing, from a part of
    /// it, or from the version before.
    Install,
    /// Check every byte and fetch anew what is wrong.
    Repair,
    /// Fetch what the next version changes, beside the game.
    Preload,
    /// Fetch what the game would download itself, see `resources`.
    Resources,
    /// Fetch the parts of the official launcher, see `parts`.
    Parts,
}

impl Kind {
    /// What is done to the game, and is gone on with after an update of the
    /// launcher. The parts are seen to at every start as it is.
    pub const ALL: [Kind; 4] = [Kind::Install, Kind::Repair, Kind::Preload, Kind::Resources];

    /// As a command line has it.
    pub fn id(self) -> &'static str {
        match self {
            Kind::Install => "install",
            Kind::Repair => "repair",
            Kind::Preload => "preload",
            Kind::Resources => "resources",
            Kind::Parts => "parts",
        }
    }

    /// Whether the game can be played while this is paused.
    pub fn can_wait(self) -> bool {
        matches!(self, Kind::Preload | Kind::Resources)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Preparing,
    Checking,
    Downloading,
    Finishing,
}

pub struct Task {
    pub kind: Kind,
    pub phase: Mutex<Phase>,
    pub progress: Arc<Progress>,
    /// Of the check: bytes looked at, and bytes there are.
    pub checked: AtomicU64,
    pub to_check: AtomicU64,
    pub cancel: CancellationToken,
}

impl Task {
    pub fn new(kind: Kind) -> Arc<Self> {
        Arc::new(Self {
            kind,
            phase: Mutex::new(Phase::Preparing),
            progress: Default::default(),
            checked: Default::default(),
            to_check: Default::default(),
            cancel: CancellationToken::new(),
        })
    }

    pub fn phase(&self) -> Phase {
        *self.phase.lock()
    }
}

/// Files that were found or made right, by what they were then: a file that
/// still has that size and time need not be read again. In the folder the
/// official launcher keeps its own records in and leaves others alone.
struct Verified {
    known: HashMap<String, (String, u64, u128)>,
    out: Mutex<Option<std::fs::File>>,
}

fn stamp(path: &Path) -> Option<(u64, u128)> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    Some((meta.len(), meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos()))
}

impl Verified {
    fn open(path: PathBuf, forget: bool) -> Self {
        // After a power cut a file can have its size and time and not its
        // contents: then nothing that is noted here counts.
        let written = stamp(&path).map(|(_, t)| (t / 1_000_000_000) as i64);
        let forget = forget || written.is_some_and(crate::util::crashed_since);
        let mut known = HashMap::new();
        if forget {
            let _ = std::fs::remove_file(&path);
        }
        for line in std::fs::read_to_string(&path).unwrap_or_default().lines() {
            let mut parts = line.splitn(4, ' ');
            if let (Some(md5), Some(Ok(size)), Some(Ok(time)), Some(name)) =
                (parts.next(), parts.next().map(str::parse), parts.next().map(str::parse), parts.next())
            {
                known.insert(name.to_string(), (md5.to_string(), size, time));
            }
        }
        let out = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok();
        Self { known, out: Mutex::new(out) }
    }

    fn has(&self, name: &str, md5: &str, now: (u64, u128)) -> bool {
        self.known.get(name).is_some_and(|(m, size, time)| m == md5 && (*size, *time) == now)
    }

    fn note(&self, name: &str, md5: &[u8; 16], path: &Path) {
        let Some((size, time)) = stamp(path) else { return };
        let line = format!("{} {} {} {}\n", crate::util::hex(md5), size, time, name);
        if let Some(out) = self.out.lock().as_mut() {
            let _ = out.write_all(line.as_bytes());
        }
    }
}

/// What a version consists of: its list, kept in the game's folder under the
/// name the official launcher gives it.
async fn index_of(api: &Api, game: &Path, release: &Release, cancel: &CancellationToken) -> Result<Index> {
    if !crate::util::plain_name(&release.version_code, 64) {
        bail!("{}", t!("服务器给出的版本号不正常：{}", release.version_code));
    }
    let package = release.index()?.clone();
    let dir = game::index_dir(game);
    let path = dir.join(&release.version_code);
    let md5 = crate::util::hex_to_md5(&package.file_md5).context(tr("服务器给出的文件清单校验值不正常"))?;
    let never = CancellationToken::new();
    let there = stamp(&path).is_some_and(|(size, _)| size == package.file_size);
    if !there || !engine::md5_of(&path, &never, |_| {}).is_ok_and(|d| d == md5) {
        std::fs::create_dir_all(&dir).with_context(|| t!("无法创建文件夹 {}", dir.display()))?;
        hide(&dir);
        // Over several connections like everything else: 15 MB over one
        // took twenty seconds where it was measured.
        let job = Job { name: tr("文件清单").into(), path: path.clone(), size: package.file_size, md5: Some(md5), remote: package.download_url };
        engine::run(vec![job], &release.hosts()?, 16, Default::default(), Default::default(), cancel.clone(), |_| {}).await?;
        if cancel.is_cancelled() {
            bail!(tr("已取消"));
        }
    }
    read_index(api, path).await
}

async fn read_index(api: &Api, path: PathBuf) -> Result<Index> {
    let official = api.official.clone();
    tokio::task::spawn_blocking(move || Index::parse(&official.unpack_index(&path)?)).await?
}

fn hide(dir: &Path) {
    use windows_sys::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN};
    unsafe { SetFileAttributesW(crate::util::wide(dir).as_ptr(), FILE_ATTRIBUTE_HIDDEN) };
}

/// Of `files`, those that are missing below `root` or are not what the list
/// says. `same`: files the version before had just the same, which are only
/// looked at for their size, as reading the whole game takes minutes.
fn missing(root: &Path, files: &[Entry], same: &HashSet<&str>, verified: &Verified, task: &Task) -> Result<Vec<Entry>> {
    task.checked.store(0, Relaxed);
    task.to_check.store(files.iter().map(|f| f.size).sum(), Relaxed);
    *task.phase.lock() = Phase::Checking;
    let next = AtomicUsize::new(0);
    let found = Mutex::new(Vec::new());
    // A hard disk is only slowed down by being asked for several files at once.
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let threads = if crate::fsx::seeks(root) == Some(true) { 1 } else { cores.div_ceil(2).clamp(2, 8) };
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some((nth, file)) = Some(next.fetch_add(1, Relaxed)).and_then(|n| Some((n, files.get(n)?))) {
                    if task.cancel.is_cancelled() {
                        return;
                    }
                    let path = crate::util::safe_join(root, &file.name).expect("checked when the list was read");
                    let md5 = crate::util::hex(&file.md5);
                    let now = stamp(&path).filter(|(size, _)| *size == file.size);
                    let right = now.is_some_and(|now| {
                        if same.contains(file.name.as_str()) || verified.has(&file.name, &md5, now) {
                            task.checked.fetch_add(file.size, Relaxed);
                            return true;
                        }
                        let read = engine::md5_of(&path, &task.cancel, |n| {
                            task.checked.fetch_add(n, Relaxed);
                        });
                        let right = read.is_ok_and(|d| d == file.md5);
                        if right {
                            verified.note(&file.name, &file.md5, &path);
                        }
                        right
                    });
                    if now.is_none() {
                        task.checked.fetch_add(file.size, Relaxed);
                    }
                    if !right {
                        found.lock().push(nth);
                    }
                }
            });
        }
    });
    if task.cancel.is_cancelled() {
        return Ok(Vec::new());
    }
    let mut found = found.into_inner();
    found.sort_unstable();
    Ok(found.into_iter().map(|n| files[n].clone()).collect())
}

fn jobs(root: &Path, files: Vec<Entry>) -> Vec<Job> {
    let job = |f: Entry| Job { path: crate::util::safe_join(root, &f.name).expect("checked when the list was read"), name: f.name, size: f.size, md5: Some(f.md5), remote: f.remote };
    files.into_iter().map(job).collect()
}

pub fn room(root: &Path, jobs: &[Job]) -> Result<()> {
    // What is replaced makes room only once the new file is there.
    let wanted: u64 = jobs.iter().map(|j| j.size.saturating_sub(std::fs::metadata(&j.path).map_or(0, |m| m.len()))).sum::<u64>() + (1 << 30);
    match crate::util::disk_free(root) {
        Some(free) if free < wanted => bail!("{}", t!("磁盘空间不足：还需要 {}，剩余 {}", crate::util::fmt_bytes(wanted), crate::util::fmt_bytes(free))),
        _ => Ok(()),
    }
}

/// Files that were fetched ahead are moved to their places. One that does
/// not go is left: the check that follows finds it missing.
fn take_over_preload(from: &Path, files: &[Entry], root: &Path, verified: &Verified) {
    for file in files {
        let (Some(a), Some(b)) = (crate::util::safe_join(from, &file.name), crate::util::safe_join(root, &file.name)) else { continue };
        let Some((size, _)) = stamp(&a) else { continue };
        let right = size == file.size && engine::md5_of(&a, &CancellationToken::new(), |_| {}).is_ok_and(|d| d == file.md5);
        if !right {
            continue;
        }
        if let Some(dir) = b.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if crate::fsx::patiently("putting in place", &b, || std::fs::rename(&a, &b)).is_ok() {
            verified.note(&file.name, &file.md5, &b);
        }
    }
}

/// Remove what only the version before had: files its list names, and
/// folders that are empty after that.
fn clean(root: &Path, old: &Index, new: &Index) {
    let lower = |n: &str| n.to_lowercase();
    let kept: HashSet<String> = new.files.iter().map(|f| lower(&f.name)).collect();
    for file in old.files.iter().filter(|f| !kept.contains(&lower(&f.name))) {
        if let Some(path) = crate::util::safe_join(root, &file.name) {
            let _ = std::fs::remove_file(path);
        }
    }
    let dirs: HashSet<String> = new.dirs.iter().map(|d| lower(d)).collect();
    for dir in old.dirs.iter().rev().filter(|d| !dirs.contains(&lower(d))) {
        if let Some(path) = crate::util::safe_join(root, dir) {
            let _ = std::fs::remove_dir(path); // Only goes if it is empty.
        }
    }
}

/// `Stopped` when it was paused; running it again goes on from there.
pub async fn run(api: &Api, versions: &Versions, root: &Path, connections: usize, limit: Arc<Limit>, task: &Arc<Task>) -> Result<Outcome> {
    if game::is_running(root) {
        bail!(tr("游戏正在运行，请先退出游戏"));
    }
    let theirs = game::known_dir(&api.official);
    if theirs.is_some_and(|d| crate::util::same_path(&d, root)) && api.official.is_running() {
        bail!(tr("官方启动器正在运行。它会删除并重新下载这边已经补好的文件，请先把它完全退出（包括右下角托盘图标）"));
    }
    let release = match task.kind {
        Kind::Preload => versions.preload().context(tr("现在没有可以预下载的版本"))?,
        _ => versions.released.as_ref().context(tr("服务器没有给出当前版本"))?,
    };
    let new = match index_of(api, root, release, &task.cancel).await {
        Err(_) if task.cancel.is_cancelled() => return Ok(Outcome::Stopped),
        read => Arc::new(read?),
    };
    let before = game::installed(root);
    let old = match &before {
        Some(v) if v.version != release.version_code => {
            let path = game::index_dir(root).join(&v.version);
            // Without its list everything is read, and nothing is cleaned up.
            if path.is_file() { read_index(api, path).await.ok() } else { None }
        }
        _ => None,
    };
    let old = Arc::new(old);
    let ahead = root.join("_pre_download").join(&release.version_code);
    let target = if task.kind == Kind::Preload { ahead.clone() } else { root.to_path_buf() };

    let plan = {
        let (new, old, task, root, target, ahead) = (new.clone(), old.clone(), task.clone(), root.to_path_buf(), target.clone(), ahead.clone());
        let new_version = release.version_code.clone();
        tokio::task::spawn_blocking(move || -> Result<_> {
            let unchanged: HashSet<(&str, [u8; 16])> = old.iter().flat_map(|o| o.files.iter().map(|f| (f.name.as_str(), f.md5))).collect();
            let same: HashSet<&str> = new.files.iter().map(|f| (f.name.as_str(), f.md5)).filter(|f| unchanged.contains(f)).map(|f| f.0).collect();
            if task.kind == Kind::Preload {
                let changed: Vec<Entry> = new.files.iter().filter(|f| !same.contains(f.name.as_str())).cloned().collect();
                std::fs::create_dir_all(&target)?;
                hide(&root.join("_pre_download"));
                let verified = Verified::open(game::index_dir(&root).join(format!("promilia-ahead-{}.txt", new_version)), false);
                let gone = missing(&target, &changed, &HashSet::new(), &verified, &task)?;
                return Ok((gone, verified));
            }
            let verified = Verified::open(game::index_dir(&root).join("promilia-verified.txt"), task.kind == Kind::Repair);
            if ahead.is_dir() {
                take_over_preload(&ahead, &new.files, &root, &verified);
            }
            let same = if task.kind == Kind::Repair { HashSet::new() } else { same };
            let gone = missing(&root, &new.files, &same, &verified, &task)?;
            Ok((gone, verified))
        })
        .await??
    };
    let (gone, mut verified) = plan;
    if task.cancel.is_cancelled() {
        return Ok(Outcome::Stopped);
    }
    let jobs = jobs(&target, gone);
    // The download may take hours, and there are forty thousand files: only
    // what is still needed after it is kept.
    verified.known = HashMap::new();
    let mut new = Arc::try_unwrap(new).unwrap_or_else(|shared| (*shared).clone());
    new.files.iter_mut().for_each(|f| f.remote = String::new());
    room(root, &jobs)?;
    let wanted: u64 = jobs.iter().map(|j| j.size).sum();
    crate::note!("{:?} {}: {} of {} files to fetch, {}", task.kind, release.version_code, jobs.len(), new.files.len(), crate::util::fmt_bytes(wanted));

    *task.phase.lock() = Phase::Downloading;
    let begun = std::time::Instant::now();
    let verified = Arc::new(verified);
    let notes = verified.clone();
    let outcome = engine::run(jobs, &release.hosts()?, connections, limit, task.progress.clone(), task.cancel.clone(), move |job| {
        if let Some(md5) = &job.md5 {
            notes.note(&job.name, md5, &job.path);
        }
    })
    .await?;
    let got = task.progress.received.load(Relaxed);
    crate::note!("{:?}: {} in {:.0} s ({:?})", task.kind, crate::util::fmt_bytes(got), begun.elapsed().as_secs_f64(), outcome);
    if outcome == Outcome::Done && task.kind == Kind::Preload {
        set_preloaded(root, &release.version_code);
    }
    if outcome == Outcome::Stopped || task.kind == Kind::Preload {
        return Ok(outcome);
    }

    *task.phase.lock() = Phase::Finishing;
    let (root, version) = (root.to_path_buf(), Version { version: release.version_code.clone(), version_name: release.version_name.clone() });
    let official = api.official.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        finish(&root, old.as_ref().as_ref(), &new, before.as_ref(), &version)?;
        game::tell_official(&official, &root, &version);
        crate::note!("{} is installed", version.version);
        Ok(())
    })
    .await??;
    Ok(Outcome::Done)
}

/// Every file is in place: make the folders that hold none, clear away what
/// the version before had, and note the new one as installed.
fn finish(root: &Path, old: Option<&Index>, new: &Index, before: Option<&Version>, version: &Version) -> Result<()> {
    for path in new.dirs.iter().filter_map(|d| crate::util::safe_join(root, d)) {
        let _ = std::fs::create_dir_all(path);
    }
    if let Some(old) = old {
        clean(root, old, new);
    }
    game::set_installed(root, version)?;
    let index = game::index_dir(root);
    if let Some(before) = before.filter(|b| b.version != version.version) {
        let _ = std::fs::remove_file(index.join(&before.version));
    }
    // What is left of a pre-download was not needed.
    let ahead = root.join("_pre_download").join(&version.version);
    if ahead.is_dir() {
        let _ = std::fs::remove_dir_all(&ahead);
        let _ = std::fs::remove_dir(root.join("_pre_download")); // Only goes if it is empty.
    }
    for note in ["ahead", "preloaded"] {
        let _ = std::fs::remove_file(index.join(format!("promilia-{}-{}.txt", note, version.version)));
    }
    Ok(())
}

/// Whether everything the next version changes has been fetched: noted when
/// a pre-download ends.
pub fn preloaded(root: &Path, version: &str) -> bool {
    crate::util::plain_name(version, 64) && preload_note(root, version).is_file() && root.join("_pre_download").join(version).is_dir()
}

pub fn set_preloaded(root: &Path, version: &str) {
    let _ = std::fs::write(preload_note(root, version), b"");
}

fn preload_note(root: &Path, version: &str) -> PathBuf {
    game::index_dir(root).join(format!("promilia-preloaded-{}.txt", version))
}

#[cfg(test)]
#[path = "task_tests.rs"]
mod tests;
