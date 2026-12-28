//! The download engine: many files over many connections at once.
//!
//! The official launcher fetches four files at a time, each over one
//! connection and one after the other, which leaves most of a fast line
//! unused. Here every connection takes the next piece of work as soon as it
//! is free: a whole file, or a piece of one that is large (`PIECE`). The
//! small files, tens of thousands of them, wait more than they load; a
//! quarter of the connections see to them while the rest keep the line full.
//!
//! Every file is written beside its place (`.~pl`), checked against the
//! list, and only then put there. What is in its place is therefore always
//! whole. Of a large file the pieces that are done are written down
//! (`.~pl.seg`), so a download that was interrupted goes on with the rest.
//!
//! The servers are reached at several addresses each. How fast each of them
//! has been decides how often it is asked.

use crate::t;
use crate::i18n::tr;
use crate::fsx::patiently;
use anyhow::{anyhow, bail, Context, Result};
use md5::{Digest, Md5};
use parking_lot::Mutex;
use std::collections::{HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

pub const MOST_CONNECTIONS: usize = 128;
const PIECE: u64 = 4 << 20;
/// Files from this size on are fetched in pieces.
const LARGE: u64 = 8 << 20;
const SMALL: u64 = 1 << 20;
/// A server that sends all of a file where a piece was asked for is put up
/// with to this size: the rest is read and dropped. Taiwan's does so with the
/// list of the game's files, which it takes for a text.
const RESENT: u64 = 64 << 20;
/// How much of a piece is gathered before it goes to the disk.
const WRITE: usize = 128 << 10;
/// Nothing at all came in for this long, over no connection: the line is
/// down, and the download ends with that as its reason.
const GIVE_UP: Duration = Duration::from_secs(120);
const SILENCE: Duration = Duration::from_secs(15);

#[derive(Clone, Debug)]
pub struct Job {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    /// None where nobody says what it is: whoever asks for the file then has
    /// another way to tell whether it is right.
    pub md5: Option<[u8; 16]>,
    pub remote: String,
}

impl Job {
    /// Tells the pieces of this file from those of another one that was to
    /// go to the same place.
    fn mark(&self) -> String {
        crate::util::hex(&self.md5.unwrap_or_else(|| Md5::digest(&self.remote).into()))
    }
}

/// The speed limit all connections share. 0: none.
#[derive(Default)]
pub struct Limit {
    pub rate: AtomicU64,
    bucket: Mutex<Option<(f64, Instant)>>,
}

impl Limit {
    async fn take(&self, n: usize) {
        let rate = self.rate.load(Relaxed) as f64;
        if rate <= 0.0 {
            return;
        }
        let wait = {
            let now = Instant::now();
            let mut bucket = self.bucket.lock();
            let (left, since) = bucket.unwrap_or((0.0, now));
            // At most a quarter of a second is saved up, so that the line
            // is not run at full speed after a pause.
            let left = (left + now.duration_since(since).as_secs_f64() * rate).min(rate / 4.0) - n as f64;
            *bucket = Some((left, now));
            (-left / rate).max(0.0)
        };
        if wait > 0.0 {
            tokio::time::sleep(Duration::from_secs_f64(wait)).await;
        }
    }
}

#[derive(Default)]
pub struct Progress {
    pub total: AtomicU64,
    pub files: AtomicU64,
    /// Bytes that are on the disk for good or on their way there. Goes
    /// back by what has to be fetched again.
    pub done: AtomicU64,
    pub files_done: AtomicU64,
    /// Bytes that came over the line, whatever became of them.
    pub received: AtomicU64,
    /// Nothing gets through right now; it is being tried again.
    pub stuck: AtomicBool,
}

type Tell = Box<dyn Fn(&Job) + Send + Sync>;

/// Who is told of each file, from many threads.
pub struct Told {
    /// It is in its place.
    pub finished: Tell,
    /// The servers say there is no such file, and it is done without. None:
    /// that is a failure like any other.
    pub gone: Option<Tell>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Stopped,
}

/// One address of one server.
struct Edge {
    /// Its address, for the log.
    at: String,
    base: String,
    client: reqwest::Client,
    /// Bytes per second of one connection, as it has been of late.
    speed: Mutex<f64>,
    rest_until: Mutex<Option<Instant>>,
}

impl Edge {
    fn new(base: &str, at: String, client: reqwest::Client) -> Self {
        Self { at, base: base.to_string(), client, speed: Mutex::new(0.0), rest_until: Mutex::new(None) }
    }

    fn worked(&self, bytes: u64, took: Duration) {
        // A small file says how long an answer takes, not how fast it comes.
        if bytes >= SMALL / 2 {
            let now = bytes as f64 / took.as_secs_f64().max(0.001);
            let mut speed = self.speed.lock();
            *speed = if *speed == 0.0 { now } else { *speed * 0.8 + now * 0.2 };
        }
        *self.rest_until.lock() = None;
    }

    fn failed(&self) {
        *self.speed.lock() *= 0.5;
        *self.rest_until.lock() = Some(Instant::now() + Duration::from_secs(3));
    }

    fn resting(&self) -> bool {
        self.rest_until.lock().is_some_and(|t| t > Instant::now())
    }
}

/// The edge a connection goes to next. It stays where it is, on a connection
/// that is open and up to speed, as long as that edge keeps up with the best
/// one. Otherwise the faster of two drawn by lot: never all to the same one,
/// which would not be the fastest for long. Now and then one goes and sees
/// how the others are doing.
fn choose(edges: &[Arc<Edge>], mine: Option<&Arc<Edge>>, lot: u64) -> Arc<Edge> {
    let speed = |e: &Edge| *e.speed.lock();
    let awake: Vec<&Arc<Edge>> = edges.iter().filter(|e| !e.resting()).collect();
    let from = if awake.is_empty() { edges.iter().collect() } else { awake };
    let best = from.iter().map(|e| speed(e)).fold(0.0, f64::max);
    let look_around = lot >> 58 == 0;
    if let Some(mine) = mine.filter(|m| !look_around && !m.resting() && speed(m) >= best * 0.6) {
        return mine.clone();
    }
    let n = from.len() as u64;
    let (a, b) = (from[(lot % n) as usize], from[(lot / n % n) as usize]);
    if look_around || speed(a) >= speed(b) { a.clone() } else { b.clone() }
}

fn client(host: &str) -> reqwest::ClientBuilder {
    let builder = crate::trust::with_windows(reqwest::Client::builder());
    // Bilibili's servers turn away whoever gives no name.
    let builder = if host.ends_with(".biligame.com") { builder.user_agent(crate::update::USER_AGENT) } else { builder };
    builder
        // Many separate connections carry more than one that is shared.
        .http1_only()
        .tcp_nodelay(true)
        .pool_max_idle_per_host(MOST_CONNECTIONS)
        .connect_timeout(Duration::from_secs(8))
        .read_timeout(SILENCE)
}

async fn edges(hosts: &[String]) -> Result<Vec<Arc<Edge>>> {
    let mut found = Vec::new();
    for base in hosts {
        let url = reqwest::Url::parse(base).with_context(|| t!("下载地址无法识别：{}", base))?;
        let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else { continue };
        let looked = tokio::time::timeout(Duration::from_secs(8), tokio::net::lookup_host((host, port))).await;
        let all: Vec<SocketAddr> = looked.ok().and_then(|r| r.ok()).map(|a| a.collect()).unwrap_or_default();
        let v4: HashSet<SocketAddr> = all.iter().copied().filter(|a| a.is_ipv4()).collect();
        for addr in v4.into_iter().take(12) {
            found.push(Arc::new(Edge::new(base, addr.ip().to_string(), client(host).resolve(host, addr).build()?)));
        }
        if !all.iter().any(|a| a.is_ipv4()) {
            // No address to pick from (IPv6 only, a proxy, no answer yet):
            // left to the HTTP client to find.
            found.push(Arc::new(Edge::new(base, host.to_string(), client(host).build()?)));
        }
    }
    if found.is_empty() {
        bail!(tr("没有可用的下载服务器"));
    }
    Ok(found)
}

struct Open {
    job: Job,
    /// Pieces not on the disk yet. 1 for a file that is fetched whole.
    left: AtomicUsize,
    /// How often the whole of it came out wrong.
    wrong: AtomicU32,
    /// Given up, see `Told::gone`.
    gone: AtomicBool,
    record: Mutex<()>,
}

impl Open {
    fn part(&self) -> PathBuf {
        beside(&self.job.path, ".~pl")
    }
    fn pieces(&self) -> usize {
        pieces_of(self.job.size)
    }
}

pub fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(end);
    PathBuf::from(name)
}

fn pieces_of(size: u64) -> usize {
    if size < LARGE { 1 } else { size.div_ceil(PIECE) as usize }
}

struct Piece {
    file: Arc<Open>,
    nth: usize,
    tries: u32,
}

impl Piece {
    fn range(&self) -> (u64, u64) {
        match self.file.pieces() {
            1 => (0, self.file.job.size),
            _ => {
                let from = self.nth as u64 * PIECE;
                (from, (self.file.job.size - from).min(PIECE))
            }
        }
    }
}

/// Pieces of `job` that an earlier download has left on the disk.
fn left_over(job: &Job) -> HashSet<usize> {
    let (part, record) = (beside(&job.path, ".~pl"), beside(&job.path, ".~pl.seg"));
    let whole = std::fs::metadata(&part).is_ok_and(|m| m.len() == job.size);
    let text = std::fs::read_to_string(&record).unwrap_or_default();
    let mut lines = text.lines();
    if !whole || lines.next() != Some(&job.mark()) {
        return HashSet::new();
    }
    lines.filter_map(|l| l.parse().ok()).filter(|n| *n < pieces_of(job.size)).collect()
}

struct Run {
    large: Mutex<VecDeque<Piece>>,
    small: Mutex<VecDeque<Piece>>,
    edges: Vec<Arc<Edge>>,
    progress: Arc<Progress>,
    limit: Arc<Limit>,
    /// Stops every connection: the user's wish, or a failure.
    stop: CancellationToken,
    failure: Mutex<Option<anyhow::Error>>,
    files_left: AtomicUsize,
    lots: AtomicU64,
    /// When something last came in, in ms since `begun`.
    heard: AtomicU64,
    begun: Instant,
    /// What went wrong last, to be told if the line stays down.
    trouble: Mutex<String>,
    /// Where the files were to go that the servers do not have.
    given_up: Mutex<Vec<PathBuf>>,
    told: Told,
}

impl Run {
    fn next(&self, small_first: bool) -> Option<Piece> {
        let (a, b) = if small_first { (&self.small, &self.large) } else { (&self.large, &self.small) };
        let found = a.lock().pop_front();
        found.or_else(|| b.lock().pop_front())
    }

    fn put(&self, piece: Piece) {
        let queue = if piece.file.job.size < SMALL { &self.small } else { &self.large };
        queue.lock().push_back(piece);
    }

    fn fail(&self, e: anyhow::Error) {
        self.failure.lock().get_or_insert(e);
        self.stop.cancel();
    }

    fn quiet(&self) -> Duration {
        self.begun.elapsed().saturating_sub(Duration::from_millis(self.heard.load(Relaxed)))
    }

    fn lot(&self) -> u64 {
        // SplitMix64: evenly spread, and nothing here depends on luck.
        let mut z = self.lots.fetch_add(0x9e37_79b9_7f4a_7c15, Relaxed);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// Fetch `jobs` from `hosts` over `connections` connections. `finished` is
/// called for each file once it is in its place, from many threads.
pub async fn run(
    jobs: Vec<Job>,
    hosts: &[String],
    connections: usize,
    limit: Arc<Limit>,
    progress: Arc<Progress>,
    cancel: CancellationToken,
    finished: impl Fn(&Job) + Send + Sync + 'static,
) -> Result<Outcome> {
    run_telling(jobs, hosts, connections, limit, progress, cancel, Told { finished: Box::new(finished), gone: None }).await
}

pub async fn run_telling(jobs: Vec<Job>, hosts: &[String], connections: usize, limit: Arc<Limit>, progress: Arc<Progress>, cancel: CancellationToken, told: Told) -> Result<Outcome> {
    progress.total.store(jobs.iter().map(|j| j.size).sum(), Relaxed);
    progress.files.store(jobs.len() as u64, Relaxed);
    if jobs.is_empty() {
        return Ok(Outcome::Done);
    }
    let known = progress.clone();
    let prepared = tokio::task::spawn_blocking(move || prepare(jobs, &known)).await?;
    let (large, small, whole, count) = prepared?;
    let run = Arc::new(Run {
        large: Mutex::new(large),
        small: Mutex::new(small),
        edges: edges(hosts).await?,
        progress,
        limit,
        stop: cancel.child_token(),
        failure: Mutex::new(None),
        files_left: AtomicUsize::new(count),
        lots: AtomicU64::new(crate::util::now_unix() as u64),
        heard: AtomicU64::new(0),
        begun: Instant::now(),
        trouble: Mutex::new(String::new()),
        given_up: Mutex::new(Vec::new()),
        told,
    });
    // Files whose pieces were all there already, and only want checking.
    for file in whole {
        let run = run.clone();
        tokio::task::spawn_blocking(move || complete(&run, file, None)).await?;
    }
    let mut workers = tokio::task::JoinSet::new();
    for me in 0..connections.clamp(1, MOST_CONNECTIONS) {
        workers.spawn(work(run.clone(), me));
    }
    let watch = {
        let run = run.clone();
        async move {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let quiet = run.quiet();
                run.progress.stuck.store(quiet > Duration::from_secs(5), Relaxed);
                if quiet > GIVE_UP {
                    let why = run.trouble.lock().clone();
                    run.fail(anyhow!("{}", t!("网络中断，连续两分钟没有收到数据（{}）。已下载的部分都保留着，恢复网络后可以继续。", why)));
                }
            }
        }
    };
    let all = async { while workers.join_next().await.is_some() {} };
    tokio::select! { _ = all => {}, _ = watch => {} }
    run.progress.stuck.store(false, Relaxed);
    // Only now: a piece that was on its way would have made the file anew.
    for path in run.given_up.lock().drain(..) {
        let _ = std::fs::remove_file(beside(&path, ".~pl"));
        let _ = std::fs::remove_file(beside(&path, ".~pl.seg"));
    }
    let of_edges: Vec<String> = run.edges.iter().map(|e| format!("{} {:.1}", e.at, *e.speed.lock() / 1e6)).collect();
    crate::note!("MB/s of one connection, by address: {}", of_edges.join(", "));
    if let Some(e) = run.failure.lock().take() {
        return Err(e);
    }
    match run.files_left.load(Relaxed) {
        0 => Ok(Outcome::Done),
        _ if cancel.is_cancelled() => Ok(Outcome::Stopped),
        n => bail!("{}", t!("下载提前结束，还有 {} 个文件", n)),
    }
}

type Prepared = (VecDeque<Piece>, VecDeque<Piece>, Vec<Arc<Open>>, usize);

/// Make the folders and sort the work.
fn prepare(jobs: Vec<Job>, progress: &Progress) -> Result<Prepared> {
    let folders: HashSet<&Path> = jobs.iter().filter_map(|j| j.path.parent()).collect();
    for folder in folders {
        std::fs::create_dir_all(folder).with_context(|| t!("无法创建文件夹 {}", folder.display()))?;
    }
    let count = jobs.len();
    let (mut large, mut small, mut whole) = (VecDeque::new(), VecDeque::new(), Vec::new());
    for job in jobs {
        let there = if pieces_of(job.size) > 1 { left_over(&job) } else { HashSet::new() };
        let file = Arc::new(Open { left: AtomicUsize::new(pieces_of(job.size) - there.len()), job, wrong: AtomicU32::new(0), gone: AtomicBool::new(false), record: Mutex::new(()) });
        for nth in 0..file.pieces() {
            let piece = Piece { file: file.clone(), nth, tries: 0 };
            if there.contains(&nth) {
                progress.done.fetch_add(piece.range().1, Relaxed);
            } else if file.job.size < SMALL {
                small.push_back(piece);
            } else {
                large.push_back(piece);
            }
        }
        if file.left.load(Relaxed) == 0 {
            whole.push(file);
        }
    }
    Ok((large, small, whole, count))
}

async fn work(run: Arc<Run>, me: usize) {
    // Spread evenly to begin with: nothing is known of any of them yet.
    let mut edge = run.edges[me % run.edges.len()].clone();
    loop {
        if run.stop.is_cancelled() || run.files_left.load(Relaxed) == 0 {
            return;
        }
        let Some(mut piece) = run.next(me % 4 == 3) else {
            // Others are at the last pieces, one of which may come back.
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        if piece.file.gone.load(Relaxed) {
            continue;
        }
        edge = choose(&run.edges, Some(&edge), run.lot());
        let counted = Arc::new(AtomicU64::new(0));
        let begun = Instant::now();
        let fetched = tokio::select! {
            r = fetch(&run, &piece, &edge, &counted) => r,
            _ = run.stop.cancelled() => Err(Trouble::Stopped),
        };
        match fetched {
            Ok(digest) => {
                edge.worked(piece.range().1, begun.elapsed());
                let run = run.clone();
                let _ = tokio::task::spawn_blocking(move || landed(&run, piece, digest)).await;
            }
            Err(trouble) => {
                run.progress.done.fetch_sub(counted.load(Relaxed), Relaxed);
                match trouble {
                    Trouble::Stopped => return,
                    Trouble::Disk(e) => return run.fail(e),
                    // Asked more than once: a server may not have it yet.
                    Trouble::Gone(_) if piece.tries >= 2 && run.told.gone.is_some() => give_up(&run, &piece.file),
                    Trouble::Gone(_) | Trouble::Net(_) => {
                        let e = match trouble {
                            Trouble::Net(e) => e,
                            Trouble::Gone(status) => t!("服务器返回 {}", status),
                            _ => unreachable!(),
                        };
                        edge.failed();
                        *run.trouble.lock() = e.clone();
                        piece.tries += 1;
                        // Tries only count while the line works for others.
                        if piece.tries >= 12 && run.quiet() < Duration::from_secs(5) {
                            return run.fail(anyhow!("{}", t!("{} 下载失败：{}", piece.file.job.name, e)));
                        }
                        let pause = Duration::from_millis(200 << piece.tries.min(4));
                        run.put(piece);
                        tokio::select! { _ = tokio::time::sleep(pause) => {}, _ = run.stop.cancelled() => return }
                    }
                }
            }
        }
    }
}

/// Do without a file the servers do not have.
fn give_up(run: &Run, file: &Open) {
    // Its other pieces are not there either.
    if file.gone.swap(true, Relaxed) {
        return;
    }
    run.given_up.lock().push(file.job.path.clone());
    if let Some(gone) = &run.told.gone {
        gone(&file.job);
    }
    run.progress.total.fetch_sub(file.job.size, Relaxed);
    run.progress.files.fetch_sub(1, Relaxed);
    run.files_left.fetch_sub(1, Relaxed);
}

enum Trouble {
    Stopped,
    /// There is no such file on the server, which said so with this status.
    Gone(u16),
    Net(String),
    Disk(anyhow::Error),
}

/// Whether an answer means that there is no such file. Taiwan's servers keep
/// the files in a store (S3) that says "denied" for what it does not have, in
/// XML; a refusal by anything else is a page.
fn absent(status: u16, kind: &[u8]) -> bool {
    status == 404 || (status == 403 && kind.starts_with(b"application/xml"))
}

/// Bring one piece to its place in the unfinished file. For a file that is
/// fetched whole, its MD5.
async fn fetch(run: &Arc<Run>, piece: &Piece, edge: &Edge, counted: &AtomicU64) -> std::result::Result<Option<[u8; 16]>, Trouble> {
    let (from, len) = piece.range();
    let whole = piece.file.pieces() == 1;
    let path = piece.file.part();
    let (size, name) = (piece.file.job.size, piece.file.job.name.clone());
    let disk = move |e: std::io::Error| Trouble::Disk(disk_error(&name, e));
    let opened = tokio::task::spawn_blocking(move || {
        let file = patiently("opening", &path, || std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(&path))?;
        if file.metadata()?.len() != size {
            file.set_len(size)?;
        }
        Ok(file)
    });
    let file = Arc::new(opened.await.map_err(|e| Trouble::Net(e.to_string()))?.map_err(&disk)?);
    if len == 0 {
        return Ok(Some(Md5::digest(b"").into()));
    }

    let mut request = edge.client.get(format!("{}{}", edge.base, piece.file.job.remote));
    if !whole {
        request = request.header("Range", format!("bytes={}-{}", from, from + len - 1));
    }
    let net = |e: reqwest::Error| Trouble::Net(plain(&e));
    let mut response = request.send().await.map_err(net)?;
    let wanted = if whole { 200 } else { 206 };
    let status = response.status().as_u16();
    if absent(status, response.headers().get("content-type").map_or(b"", |t| t.as_bytes())) {
        return Err(Trouble::Gone(status));
    }
    let resent = !whole && status == 200 && size <= RESENT;
    if status != wanted && !resent {
        return Err(Trouble::Net(t!("服务器返回 {}", status)));
    }
    if response.content_length().is_some_and(|n| n != if resent { size } else { len }) {
        return Err(Trouble::Net(tr("服务器给出的大小不对").into()));
    }

    let mut hasher = whole.then(Md5::new);
    let (mut buffer, mut at) = (Vec::with_capacity(WRITE.min(len as usize)), from);
    let end = from + len;
    let mut second = (Instant::now(), 0u64);
    let mut before = if resent { from as usize } else { 0 };
    loop {
        let mut chunk = response.chunk().await.map_err(net)?;
        if let Some(chunk) = &mut chunk {
            let came = chunk.len();
            if resent {
                let skipped = before.min(came);
                before -= skipped;
                let left = (end - at) as usize - buffer.len();
                *chunk = chunk.slice(skipped..came.min(skipped + left));
            }
            if at + (buffer.len() + chunk.len()) as u64 > end {
                return Err(Trouble::Net(tr("服务器给出的内容过长").into()));
            }
            run.limit.take(came).await;
            run.heard.store(run.begun.elapsed().as_millis() as u64, Relaxed);
            run.progress.received.fetch_add(came as u64, Relaxed);
            run.progress.done.fetch_add(chunk.len() as u64, Relaxed);
            counted.fetch_add(chunk.len() as u64, Relaxed);
            buffer.extend_from_slice(chunk);
            second.1 += came as u64;
        }
        let last = chunk.is_none() || (resent && at + buffer.len() as u64 == end);
        // A connection that only trickles while the server's others run is
        // given up for a new one.
        if second.0.elapsed() > Duration::from_secs(10) {
            let speed = second.1 as f64 / second.0.elapsed().as_secs_f64();
            if run.limit.rate.load(Relaxed) == 0 && speed < 32.0 * 1024.0 && *edge.speed.lock() > speed * 8.0 {
                return Err(Trouble::Net(tr("连接过慢").into()));
            }
            second = (Instant::now(), 0);
        }
        if buffer.len() >= WRITE || (last && !buffer.is_empty()) {
            let (file, mut taken, mut hash, place) = (file.clone(), std::mem::take(&mut buffer), hasher.take(), at);
            at += taken.len() as u64;
            let written = tokio::task::spawn_blocking(move || {
                if let Some(h) = hash.as_mut() {
                    h.update(&taken);
                }
                let done = crate::fsx::write_all_at(&file, &taken, place);
                taken.clear();
                (done, taken, hash)
            });
            let (done, empty, hash) = written.await.map_err(|e| Trouble::Net(e.to_string()))?;
            done.map_err(&disk)?;
            (buffer, hasher) = (empty, hash);
        }
        if last {
            break;
        }
    }
    if at != end {
        return Err(Trouble::Net(tr("连接提前断开").into()));
    }
    Ok(hasher.map(|h| h.finalize().into()))
}

/// The innermost cause, which is the one that says something, and no address.
fn plain(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        return tr("连接超时").into();
    }
    let mut cause: &dyn std::error::Error = e;
    while let Some(inner) = cause.source() {
        cause = inner;
    }
    cause.to_string()
}

pub fn disk_error(name: &str, e: std::io::Error) -> anyhow::Error {
    match e.raw_os_error() {
        Some(112 | 39) => anyhow!(tr("磁盘空间不足")),
        Some(5) => anyhow!("{}", t!("没有权限写入 {}，请检查文件夹权限，或关闭占用它的程序", name)),
        Some(32 | 33) => anyhow!("{}", t!("{} 正被其他程序占用", name)),
        _ => anyhow!("{}", t!("写入 {} 失败：{}", name, e)),
    }
}

/// A piece is on the disk: write that down, and see to the file if it was
/// its last one.
fn landed(run: &Run, piece: Piece, digest: Option<[u8; 16]>) {
    let file = piece.file.clone();
    if file.pieces() > 1 {
        let _one = file.record.lock();
        let path = beside(&file.job.path, ".~pl.seg");
        let fresh = file.left.load(Relaxed) == file.pieces();
        let noted = std::fs::OpenOptions::new().create(true).write(true).append(!fresh).truncate(fresh).open(&path).and_then(|mut f| {
            let head = if fresh { format!("{}\n", file.job.mark()) } else { String::new() };
            f.write_all(format!("{}{}\n", head, piece.nth).as_bytes())
        });
        // Without the note the piece is fetched again after an
        // interruption, and that is all.
        if let Err(e) = noted {
            crate::note!("{}: {}", path.display(), e);
        }
        if file.left.fetch_sub(1, Relaxed) > 1 {
            return;
        }
    }
    complete(run, file, digest);
}

/// All of a file is there: check it and put it in its place.
fn complete(run: &Run, file: Arc<Open>, digest: Option<[u8; 16]>) {
    let job = &file.job;
    let part = file.part();
    let digest = match digest {
        _ if job.md5.is_none() => Ok(None),
        Some(d) => Ok(Some(d)),
        None => md5_of(&part, &run.stop, |_| {}).map(Some),
    };
    let digest = match digest {
        Ok(d) => d,
        Err(_) if run.stop.is_cancelled() => return,
        Err(e) => return run.fail(disk_error(&job.name, e)),
    };
    let record = beside(&job.path, ".~pl.seg");
    if digest != job.md5 {
        run.progress.done.fetch_sub(job.size, Relaxed);
        let _ = std::fs::remove_file(&record);
        let times = file.wrong.fetch_add(1, Relaxed) + 1;
        crate::note!("{} came out wrong ({} times)", job.name, times);
        if times >= 4 {
            return run.fail(anyhow!("{}", t!("{} 多次下载后校验仍不通过", job.name)));
        }
        file.left.store(file.pieces(), Relaxed);
        for nth in 0..file.pieces() {
            run.put(Piece { file: file.clone(), nth, tries: 0 });
        }
        return;
    }
    if let Err(e) = patiently("putting in place", &job.path, || std::fs::rename(&part, &job.path)) {
        return run.fail(disk_error(&job.name, e));
    }
    let _ = std::fs::remove_file(&record);
    (run.told.finished)(job);
    run.progress.files_done.fetch_add(1, Relaxed);
    run.files_left.fetch_sub(1, Relaxed);
}

/// The MD5 of a file. `read` is told of each part as it has been read.
pub fn md5_of(path: &Path, stop: &CancellationToken, mut read: impl FnMut(u64)) -> std::io::Result<[u8; 16]> {
    let mut file = patiently("opening", path, || std::fs::File::open(path))?;
    let (mut hasher, mut buffer) = (Md5::new(), vec![0u8; 1 << 20]);
    loop {
        if stop.is_cancelled() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(hasher.finalize().into());
        }
        hasher.update(&buffer[..n]);
        read(n as u64);
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
