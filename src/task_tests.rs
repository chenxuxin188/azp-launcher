use super::*;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("promilia-task-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
    fn put(&self, name: &str, data: &[u8]) {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }
    fn has(&self, name: &str) -> bool {
        self.0.join(name).exists()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn entry(name: &str, data: &[u8]) -> Entry {
    use md5::Digest;
    Entry { name: name.into(), size: data.len() as u64, md5: md5::Md5::digest(data).into(), remote: format!("x/{}", name) }
}

fn names(found: Vec<Entry>) -> Vec<String> {
    found.into_iter().map(|e| e.name).collect()
}

#[test]
fn what_is_missing_short_or_changed_is_found() {
    let dir = Dir::new("missing");
    dir.put("a", b"right");
    dir.put("sub\\b", b"wrong");
    dir.put("c", b"short");
    let files = [entry("a", b"right"), entry("sub\\b", b"other"), entry("c", b"longer than that"), entry("d", b"none")];
    let verified = Verified::open(dir.0.join("v.txt"), false);
    let task = Task::new(Kind::Install);
    assert_eq!(names(missing(&dir.0, &files, &HashSet::new(), &verified, &task).unwrap()), ["sub\\b", "c", "d"]);
    assert_eq!(task.checked.load(Relaxed), task.to_check.load(Relaxed));
}

#[test]
fn a_verified_file_is_not_read_again_until_it_changes() {
    let dir = Dir::new("verified");
    dir.put("a", b"right");
    let files = [entry("a", b"right")];
    let look = |forget| {
        let verified = Verified::open(dir.0.join("v.txt"), forget);
        let known = verified.has("a", &crate::util::hex(&files[0].md5), stamp(&dir.0.join("a")).unwrap());
        (known, missing(&dir.0, &files, &HashSet::new(), &verified, &Task::new(Kind::Install)).unwrap().len())
    };
    assert_eq!(look(false), (false, 0));
    assert_eq!(look(false), (true, 0));
    assert_eq!(look(true), (false, 0), "a repair reads everything");
    std::thread::sleep(std::time::Duration::from_millis(30));
    dir.put("a", b"wrong");
    assert_eq!(look(false), (false, 1));
}

#[test]
fn only_what_the_old_version_alone_had_is_removed() {
    let dir = Dir::new("clean");
    for f in ["keep", "old\\gone", "stay\\gone", "stay\\users", "Case"] {
        dir.put(f, b"1");
    }
    let index = |files: &[&str], dirs: &[&str]| Index { files: files.iter().map(|f| entry(f, b"1")).collect(), dirs: dirs.iter().map(|d| d.to_string()).collect() };
    clean(&dir.0, &index(&["keep", "old\\gone", "stay\\gone", "Case"], &["old", "stay"]), &index(&["keep", "case"], &[]));
    assert!(dir.has("keep") && dir.has("Case") && dir.has("stay\\users"));
    assert!(!dir.has("old") && !dir.has("stay\\gone"));
}

#[test]
fn only_right_files_are_taken_over_from_a_preload() {
    let dir = Dir::new("ahead");
    dir.put("ahead\\sub\\a", b"new a");
    dir.put("ahead\\b", b"broke");
    dir.put("sub\\a", b"old a");
    dir.put("b", b"old b");
    let verified = Verified::open(dir.0.join("v.txt"), false);
    take_over_preload(&dir.0.join("ahead"), &[entry("sub\\a", b"new a"), entry("b", b"new b")], &dir.0, &verified);
    assert_eq!(std::fs::read(dir.0.join("sub\\a")).unwrap(), b"new a");
    assert_eq!(std::fs::read(dir.0.join("b")).unwrap(), b"old b");
}
