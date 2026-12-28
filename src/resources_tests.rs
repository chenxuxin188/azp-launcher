use super::*;
use crate::region::Region;
use crate::task::Kind;
use md5::{Digest, Md5};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The first record of a list of the game's, as it is there.
const REAL: &str = "d8772ff7e1050000965305dd3fcf192a544ffc0a01000000a748413af6e6552df41deb080000000005000000ac314ad3";

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn number(s: &str) -> u64 {
    s.bytes().fold(0, |n, c| n * 38 + LETTERS.iter().position(|l| *l == c).unwrap() as u64)
}

fn long(s: &str) -> [u8; 16] {
    let (high, low) = s.split_at(s.len().saturating_sub(WORD));
    [number(high).to_le_bytes(), number(low).to_le_bytes()].concat().try_into().unwrap()
}

fn listed(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut list = b"OOY\0\x05\x002.3.1 and what comes before the table".to_vec();
    list.extend((files.len() as u32).to_le_bytes());
    for (stem, data) in files {
        list.extend(long(&format!("{}.r", stem)));
        list.extend(long(stem));
        list.extend((data.len() as u64).to_le_bytes());
        list.extend(7u32.to_le_bytes());
        list.extend(crc32fast::hash(data).to_le_bytes());
    }
    list
}

struct Game(PathBuf);

impl Game {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("promilia-resources-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("_index")).unwrap();
        Self(dir)
    }

    fn own(&self) -> PathBuf {
        self.0.join("AzurPromilia_Data\\.res\\default_package")
    }

    fn save(&self, version: &str, list: &[u8]) {
        let dir = self.own().join("ManifestFiles");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("00_default_package_{}.bytes", version)), list).unwrap();
        std::fs::write(dir.join(format!("00_default_package_{}.hash", version)), crate::util::hex(&Md5::digest(list))).unwrap();
    }

    fn put(&self, folder: &str, name: &str, data: &[u8]) {
        let dir = self.0.join("AzurPromilia_Data").join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), data).unwrap();
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = needed(&self.0, true).unwrap().into_iter().map(|n| n.bundle.name).collect();
        names.sort();
        names
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Answers with the files it has, with 404 for others, or with what Taiwan's
/// servers say if the name begins with "denied". Contents are wrong as often
/// as `spoiled` says.
async fn serve(files: HashMap<String, Vec<u8>>, spoiled: usize) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let (files, spoiled) = (Arc::new(files), Arc::new(std::sync::atomic::AtomicUsize::new(spoiled)));
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let (files, spoiled) = (files.clone(), spoiled.clone());
            tokio::spawn(async move {
                let mut head = Vec::new();
                while let Ok(b) = s.read_u8().await {
                    head.push(b);
                    if !head.ends_with(b"\r\n\r\n") {
                        continue;
                    }
                    let text = String::from_utf8_lossy(&std::mem::take(&mut head)).to_lowercase();
                    let asked = &text.split(' ').nth(1).unwrap()[1..];
                    let whole = files.get(asked);
                    let range = text.lines().find_map(|l| l.strip_prefix("range: bytes=")).and_then(|r| r.split_once('-'));
                    let mut body = match (whole, range) {
                        (Some(all), Some((a, b))) => all[a.parse().unwrap()..=b.parse().unwrap()].to_vec(),
                        (Some(all), None) => all.clone(),
                        _ => Vec::new(),
                    };
                    if !body.is_empty() && spoiled.try_update(Relaxed, Relaxed, |n| n.checked_sub(1)).is_ok() {
                        body[0] ^= 1;
                    }
                    let (status, kind) = match whole {
                        None if asked.starts_with("x/denied") => (403, "application/xml"),
                        None => (404, "text/html"),
                        Some(_) => (if range.is_some() { 206 } else { 200 }, "binary/octet-stream"),
                    };
                    let _ = s.write_all(format!("HTTP/1.1 {} X\r\nContent-Type: {}\r\nContent-Length: {}\r\n\r\n", status, kind, body.len()).as_bytes()).await;
                    let _ = s.write_all(&body).await;
                }
            });
        }
    });
    base
}

async fn get(game: &Game, files: &[(&str, &[u8])], spoiled: usize) -> Result<Outcome> {
    let base = serve(files.iter().map(|(n, d)| (format!("x/{}.r", n), d.to_vec())).collect(), spoiled).await;
    fetch(&game.0, &[base], "x/", 8, Default::default(), &Task::new(Kind::Resources)).await
}

#[test]
fn a_record_of_the_game_is_read() {
    let read = bundle(&unhex(REAL)).unwrap();
    assert_eq!(read, Bundle { name: "0hj6bwlcpbq6xpjntdq.r".into(), size: 149_626_356, crc: 0xd34a_31ac });
    // A name that does not go with the other one, or that is not a file's.
    for at in [0, 8, 16, 24] {
        let mut wrong = unhex(REAL);
        wrong[at] ^= 1;
        assert_eq!(bundle(&wrong), None, "byte {}", at);
    }
}

#[test]
fn a_table_is_found_from_the_end() {
    let read = table(&listed(&[("a", b"1"), ("0123456789abcdefghijk", b"22")])).unwrap();
    assert_eq!(read.iter().map(|b| (b.name.as_str(), b.size)).collect::<Vec<_>>(), [("a.r", 1), ("0123456789abcdefghijk.r", 2)]);
    let mut short = listed(&[("a", b"1"), ("b", b"2")]);
    short.truncate(short.len() - 1);
    assert_eq!(table(&short), None);
    assert_eq!(table(b""), None);
}

#[test]
fn only_what_neither_folder_has_is_needed() {
    let game = Game::new("needed");
    assert!(game.names().is_empty(), "the game has not been started yet");
    game.save("5", &listed(&[("shipped", b"1"), ("fetched", b"22"), ("half", b"333"), ("new", b"4444")]));
    game.put("StreamingAssets\\.res\\default_package", "shipped.r", b"1");
    game.put(".res\\default_package\\BundleFiles", "fetched.r", b"22");
    game.put(".res\\default_package\\BundleFiles", "half.r", b"3");
    assert_eq!(game.names(), ["half.r", "new.r"]);
    assert_eq!(pending(&game.0, Region::Cn), 7);
    assert_eq!(pending(&game.0, Region::Tc), 7);
    assert_eq!(pending(&game.0, Region::Bili), 0);
    // A list that is cut short is not gone by.
    std::fs::write(game.own().join("ManifestFiles\\00_default_package_5.hash"), "0".repeat(32)).unwrap();
    assert!(needed(&game.0, true).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn files_go_where_the_game_looks_for_them() {
    let game = Game::new("fetch");
    let large: Vec<u8> = (0..9 << 20).map(|i: u32| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let files: [(&str, &[u8]); 3] = [("small", b"abc"), ("large", &large), ("none", b"")];
    game.save("5", &listed(&files));
    // The first two answers are wrong: that is found out and made good.
    assert_eq!(get(&game, &files, 2).await.unwrap(), Outcome::Done);
    for (name, data) in files {
        assert!(std::fs::read(game.own().join("BundleFiles").join(format!("{}.r", name))).unwrap() == data, "{}", name);
    }
    assert!(game.names().is_empty() && !game.0.join("_index\\resources").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_the_servers_do_not_have_is_done_without() {
    let game = Game::new("gone");
    game.save("5", &listed(&[("there", b"abc"), ("gone", b"defg")]));
    assert_eq!(get(&game, &[("there", b"abc")], 0).await.unwrap(), Outcome::Done);
    assert!(game.names().is_empty(), "it is not asked for again");
    assert_eq!(std::fs::read(game.own().join("BundleFiles\\there.r")).unwrap(), b"abc");
    assert!(!game.own().join("BundleFiles\\gone.r").exists());
    // The next version is another matter.
    std::fs::remove_file(game.own().join("ManifestFiles\\00_default_package_5.bytes")).unwrap();
    game.save("6", &listed(&[("gone", b"defg")]));
    assert_eq!(game.names(), ["gone.r"]);
}

#[test]
fn the_lists_of_taiwan_are_found_too() {
    let game = Game::new("taiwan");
    game.save("5", &listed(&[("new", b"4444")]));
    for end in ["bytes", "hash"] {
        let dir = game.own().join("ManifestFiles");
        std::fs::rename(dir.join(format!("00_default_package_5.{}", end)), dir.join(format!("0release_default_package_5.{}", end))).unwrap();
    }
    assert_eq!(game.names(), ["new.r"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_taiwan_denies_is_one_it_does_not_have() {
    let game = Game::new("denied");
    game.save("5", &listed(&[("there", b"abc"), ("denied", b"defg")]));
    assert_eq!(get(&game, &[("there", b"abc")], 0).await.unwrap(), Outcome::Done);
    assert!(game.names().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_left_of_a_large_file_that_is_not_there() {
    let game = Game::new("remains");
    let large = vec![7; 60 << 20];
    game.save("5", &listed(&[("denied", &large), ("there", b"abc")]));
    assert_eq!(get(&game, &[("there", b"abc")], 0).await.unwrap(), Outcome::Done);
    assert!(!game.0.join("_index\resources").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn servers_that_have_nothing_are_not_believed() {
    let game = Game::new("nothing");
    let names: Vec<String> = (0..REFUSED).map(|n| format!("denied{}", n)).collect();
    let files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), b"abc" as &[u8])).collect();
    game.save("5", &listed(&files));
    assert!(get(&game, &[], 0).await.is_err());
    assert_eq!(game.names().len(), REFUSED, "they are still wanted");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_stays_wrong_never_gets_to_the_game() {
    let game = Game::new("wrong");
    game.save("5", &listed(&[("bad", b"abc")]));
    assert!(get(&game, &[("bad", b"abc")], 99).await.is_err());
    assert!(!game.own().join("BundleFiles\\bad.r").exists());
}
