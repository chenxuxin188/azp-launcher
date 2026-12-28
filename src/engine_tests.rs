use super::*;
use std::collections::HashMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A download server for tests. `spoil` is asked before each answer: the
/// address and how often it was asked for before.
#[derive(Clone, Copy, PartialEq)]
enum Spoil {
    No,
    Status(u16),
    /// Ends the connection half way.
    Cut,
    /// The right size with wrong contents.
    Wrong,
    /// All of the file, whichever part of it was asked for.
    Whole,
}

struct Server {
    base: String,
    asked: Arc<Mutex<HashMap<String, u32>>>,
    ranges: Arc<AtomicUsize>,
}

async fn serve(files: HashMap<String, Vec<u8>>, spoil: impl Fn(&str, u32) -> Spoil + Send + Sync + 'static) -> Server {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let (asked, ranges) = (Arc::new(Mutex::new(HashMap::new())), Arc::new(AtomicUsize::new(0)));
    let (files, spoil) = (Arc::new(files), Arc::new(spoil));
    let (a, r) = (asked.clone(), ranges.clone());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let (files, spoil, asked, ranges) = (files.clone(), spoil.clone(), a.clone(), r.clone());
            tokio::spawn(async move {
                let mut head = Vec::new();
                loop {
                    while !head.ends_with(b"\r\n\r\n") {
                        match s.read_u8().await {
                            Ok(b) => head.push(b),
                            Err(_) => return,
                        }
                    }
                    let text = String::from_utf8_lossy(&head).to_lowercase();
                    let path = text.split(' ').nth(1).unwrap()[1..].to_string();
                    let range = text.lines().find_map(|l| l.strip_prefix("range: bytes=")).map(|r| {
                        let (a, b) = r.split_once('-').unwrap();
                        (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap() + 1)
                    });
                    head.clear();
                    let n = {
                        let mut asked = asked.lock();
                        let n = asked.entry(path.clone()).or_insert(0);
                        *n += 1;
                        *n - 1
                    };
                    let whole = &files[&path];
                    let mut body = match range {
                        Some((a, b)) => {
                            ranges.fetch_add(1, Relaxed);
                            whole[a..b].to_vec()
                        }
                        None => whole.clone(),
                    };
                    let how = spoil(&path, n);
                    if how == Spoil::Whole {
                        body = whole.clone();
                    }
                    let status = match how {
                        Spoil::Status(s) => s,
                        Spoil::Whole => 200,
                        _ if range.is_some() => 206,
                        _ => 200,
                    };
                    if let (Spoil::Wrong, Some(b)) = (how, body.first_mut()) {
                        *b ^= 1;
                    }
                    let _ = s.write_all(format!("HTTP/1.1 {} X\r\nContent-Length: {}\r\n\r\n", status, body.len()).as_bytes()).await;
                    if how == Spoil::Cut {
                        let _ = s.write_all(&body[..body.len() / 2]).await;
                        return;
                    }
                    if s.write_all(&body).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    Server { base, asked, ranges }
}

fn bytes(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| (i as u32).wrapping_mul(2_654_435_761).to_be_bytes()[0] ^ seed).collect()
}

struct Case {
    dir: PathBuf,
    files: HashMap<String, Vec<u8>>,
    jobs: Vec<Job>,
}

impl Case {
    fn new(name: &str, sizes: &[usize]) -> Self {
        let dir = std::env::temp_dir().join(format!("promilia-engine-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut files = HashMap::new();
        let mut jobs = Vec::new();
        for (i, size) in sizes.iter().enumerate() {
            let data = bytes(*size, i as u8);
            let remote = format!("t/f{}", i);
            jobs.push(Job { name: format!("d{}\\f{}", i % 3, i), path: dir.join(format!("d{}", i % 3)).join(format!("f{}", i)), size: *size as u64, md5: Some(Md5::digest(&data).into()), remote: remote.clone() });
            files.insert(remote, data);
        }
        Self { dir, files, jobs }
    }

    fn right(&self) {
        for job in &self.jobs {
            assert!(std::fs::read(&job.path).unwrap() == self.files[&job.remote], "{}", job.name);
            assert!(!beside(&job.path, ".~pl").exists() && !beside(&job.path, ".~pl.seg").exists());
        }
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn go(case: &Case, server: &Server, progress: &Arc<Progress>, cancel: CancellationToken) -> Result<Outcome> {
    run(case.jobs.clone(), std::slice::from_ref(&server.base), 8, Default::default(), progress.clone(), cancel, |_| {}).await
}

const MB: usize = 1 << 20;

#[tokio::test(flavor = "multi_thread")]
async fn files_of_every_size_arrive_whole() {
    let mut sizes = vec![0, 1, WRITE, WRITE + 1, 3 * MB, 8 * MB - 1, 8 * MB, 9 * MB + 5];
    sizes.extend((0..200).map(|i| i * 37));
    let case = Case::new("sizes", &sizes);
    let server = serve(case.files.clone(), |_, _| Spoil::No).await;
    let progress = Arc::new(Progress::default());
    assert_eq!(go(&case, &server, &progress, CancellationToken::new()).await.unwrap(), Outcome::Done);
    case.right();
    assert_eq!(progress.done.load(Relaxed), progress.total.load(Relaxed));
    assert_eq!(progress.files_done.load(Relaxed), sizes.len() as u64);
    // 8 MB in two pieces and 9 MB + 5 in three; everything else whole.
    assert_eq!(server.ranges.load(Relaxed), 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_answer_is_asked_for_again() {
    let case = Case::new("bad", &[MB, 2 * MB, 9 * MB, 500, 70_000]);
    let server = serve(case.files.clone(), |path, n| match (path, n) {
        ("t/f0", 0) => Spoil::Status(503),
        ("t/f1", 0) => Spoil::Cut,
        ("t/f2", 1) => Spoil::Wrong,
        ("t/f3", 0..=1) => Spoil::Wrong,
        ("t/f4", 0) => Spoil::Cut,
        _ => Spoil::No,
    })
    .await;
    let progress = Arc::new(Progress::default());
    assert_eq!(go(&case, &server, &progress, CancellationToken::new()).await.unwrap(), Outcome::Done);
    case.right();
    assert_eq!(progress.done.load(Relaxed), progress.total.load(Relaxed), "what was fetched twice counts once");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_never_right_ends_the_download() {
    let case = Case::new("never", &[500, 600]);
    let server = serve(case.files.clone(), |path, _| if path == "t/f0" { Spoil::Wrong } else { Spoil::No }).await;
    let e = go(&case, &server, &Default::default(), CancellationToken::new()).await.unwrap_err();
    assert!(e.to_string().contains("校验"), "{}", e);
    assert!(!case.jobs[0].path.exists(), "nothing wrong is put in place");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_download_goes_on_with_the_pieces_it_has() {
    let case = Case::new("resume", &[40 * MB]);
    let server = serve(case.files.clone(), |_, _| Spoil::No).await;
    let progress = Arc::new(Progress::default());
    let limit = Arc::new(Limit::default());
    limit.rate.store(20 * MB as u64, Relaxed);
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        stop.cancel();
    });
    let first = run(case.jobs.clone(), std::slice::from_ref(&server.base), 2, limit, progress, cancel, |_| {}).await.unwrap();
    assert_eq!(first, Outcome::Stopped);
    let kept = left_over(&case.jobs[0]).len();
    assert!((1..10).contains(&kept), "{} pieces kept", kept);
    let before = server.asked.lock()["t/f0"];

    assert_eq!(go(&case, &server, &Default::default(), CancellationToken::new()).await.unwrap(), Outcome::Done);
    case.right();
    assert_eq!(server.asked.lock()["t/f0"] - before, 10 - kept as u32);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_nobody_has_the_checksum_of_goes_on_as_well() {
    let mut case = Case::new("unknown", &[9 * MB]);
    case.jobs[0].md5 = None;
    let job = &case.jobs[0];
    let whole = &case.files["t/f0"];
    std::fs::create_dir_all(job.path.parent().unwrap()).unwrap();
    std::fs::write(beside(&job.path, ".~pl"), whole).unwrap();
    // Of the same address, and then of another one.
    for (remote, asked) in [("t/f0", 1), ("t/older", 3)] {
        let mark = Job { remote: remote.into(), ..job.clone() }.mark();
        std::fs::write(beside(&job.path, ".~pl"), whole).unwrap();
        std::fs::write(beside(&job.path, ".~pl.seg"), format!("{}\n0\n2\n", mark)).unwrap();
        let server = serve(case.files.clone(), |_, _| Spoil::No).await;
        assert_eq!(go(&case, &server, &Default::default(), CancellationToken::new()).await.unwrap(), Outcome::Done);
        case.right();
        assert_eq!(server.asked.lock()["t/f0"], asked);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pieces_of_another_version_are_not_used() {
    let case = Case::new("other", &[9 * MB]);
    let job = &case.jobs[0];
    std::fs::create_dir_all(job.path.parent().unwrap()).unwrap();
    std::fs::write(beside(&job.path, ".~pl"), vec![7u8; 9 * MB]).unwrap();
    std::fs::write(beside(&job.path, ".~pl.seg"), format!("{}\n0\n1\n", "0".repeat(32))).unwrap();
    let server = serve(case.files.clone(), |_, _| Spoil::No).await;
    assert_eq!(go(&case, &server, &Default::default(), CancellationToken::new()).await.unwrap(), Outcome::Done);
    case.right();
}

#[test]
fn a_fast_address_is_preferred_and_one_that_fails_rests() {
    let edge = |speed: f64| {
        let e = Edge::new("x", "x".into(), reqwest::Client::new());
        *e.speed.lock() = speed;
        Arc::new(e)
    };
    let edges = [edge(100.0), edge(10.0)];
    let picks = |edges: &[Arc<Edge>]| (0..400u64).filter(|n| *choose(edges, None, (n * 7919) | (1 << 60)).speed.lock() == 100.0).count();
    assert!(picks(&edges) > 250);
    // One that keeps up is stayed with; one that does not is left.
    let near = [edge(100.0), edge(70.0), edge(10.0)];
    assert!(Arc::ptr_eq(&choose(&near, Some(&near[1]), 1 << 60), &near[1]));
    assert!((0..50u64).any(|n| !Arc::ptr_eq(&choose(&near, Some(&near[2]), (n * 7919) | (1 << 60)), &near[2])));
    edges[0].failed();
    assert_eq!(picks(&edges), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_always_sends_the_whole_file_will_do() {
    let case = Case::new("whole", &[15 * MB + 7, 500]);
    let server = serve(case.files.clone(), |_, _| Spoil::Whole).await;
    let progress = Arc::new(Progress::default());
    assert_eq!(go(&case, &server, &progress, CancellationToken::new()).await.unwrap(), Outcome::Done);
    case.right();
    assert_eq!(progress.done.load(Relaxed), progress.total.load(Relaxed));
}

#[test]
fn only_a_store_that_denies_says_there_is_no_file() {
    assert!(absent(404, b"text/html") && absent(403, b"application/xml"));
    // Something in between that refuses, and a server in trouble.
    assert!(!absent(403, b"text/html; charset=UTF-8") && !absent(403, b"") && !absent(503, b"application/xml"));
}
