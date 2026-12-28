use super::*;
use std::io::Write;

/// A zip archive of `files`, each packed or as it is.
fn zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
    let (mut out, mut list) = (Vec::new(), Vec::new());
    for (name, plain, pack) in files {
        let mut crc = flate2::Crc::new();
        crc.update(plain);
        let data = if *pack {
            let mut packer = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
            packer.write_all(plain).unwrap();
            packer.finish().unwrap()
        } else {
            plain.to_vec()
        };
        let mut about = Vec::new();
        about.extend([20u16, 0, if *pack { 8 } else { 0 }, 0, 0].map(u16::to_le_bytes).concat());
        about.extend([crc.sum(), data.len() as u32, plain.len() as u32].map(u32::to_le_bytes).concat());
        about.extend([name.len() as u16, 0].map(u16::to_le_bytes).concat());
        let place = out.len() as u32;
        out.extend([b"PK\x03\x04", &about[..], name.as_bytes(), &data].concat());
        list.extend([b"PK\x01\x02", &[20, 0][..], &about, &[0; 10], &place.to_le_bytes(), name.as_bytes()].concat());
    }
    let (n, place) = (files.len() as u16, out.len() as u32);
    out.extend(&list);
    out.extend([b"PK\x05\x06", &[0; 4][..], &n.to_le_bytes(), &n.to_le_bytes(), &(list.len() as u32).to_le_bytes(), &place.to_le_bytes(), &[0; 2]].concat());
    out
}

fn dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("promilia-parts-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn the_parts_are_found_among_everything_else_in_the_installer() {
    let long = b"the same again and again ".repeat(9000);
    // Named with the other stroke, as some packers do.
    let names = PARTS.map(|p| p.replace('/', "\\"));
    let mut files: Vec<(&str, &[u8], bool)> = names.iter().enumerate().map(|(n, name)| (name.as_str(), &long[n..], n % 2 == 0)).collect();
    files.push(("d3dcompiler_47.dll", b"not needed", false));
    let looks = zip(&[("img\\bg.png", b"picture", false)]);
    let installer = [&b"MZ program"[..], &looks, b"\0", &zip(&files), b"PK\x05\x06 only looks like an end", &[0xff; 40], &looks, b"tail"].concat();

    let items = parts_in(&installer).unwrap();
    assert_eq!(items.len(), PARTS.len());
    let root = dir("found");
    items.iter().for_each(|i| i.write(&root).unwrap());
    for (n, part) in PARTS.iter().enumerate() {
        assert!(std::fs::read(root.join(part)).unwrap() == long[n..], "{}", part);
    }
    assert!(!root.join("d3dcompiler_47.dll").exists());
    std::fs::remove_dir_all(&root).unwrap();

    files.remove(3);
    assert!(parts_in(&zip(&files)).is_none(), "one is missing");
    assert!(parts_in(b"").is_none() && parts_in(b"PK\x05\x06").is_none() && parts_in(&[0xff; 100]).is_none());
}

#[test]
fn a_damaged_part_is_not_taken() {
    let root = dir("damaged");
    let plain = b"some text, some more text".repeat(20);
    for pack in [false, true] {
        let mut bytes = zip(&[("a.txt", &plain, pack)]);
        let end = bytes.len() - 22;
        archive(&bytes, end).unwrap()[0].write(&root).unwrap();
        bytes[30 + 5 + 4] ^= 0x20;
        assert!(archive(&bytes, end).unwrap()[0].write(&root).is_err());
    }
    let away = zip(&[("..\\a.txt", b"x", false)]);
    assert!(archive(&away, away.len() - 22).unwrap()[0].write(&root).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn only_what_the_signature_speaks_for_is_looked_at() {
    let mut exe = vec![0u8; 600];
    exe[0x3c] = 0x80;
    exe[0x80..0x84].copy_from_slice(b"PE\0\0");
    for (magic, directories) in [(0x20bu16, 112), (0x10b, 96)] {
        let mut exe = exe.clone();
        exe[0x98..0x9a].copy_from_slice(&magic.to_le_bytes());
        assert!(signed_part(&exe).is_none(), "not signed");
        let at = 0x98 + directories + 32;
        exe[at..at + 4].copy_from_slice(&500u32.to_le_bytes());
        assert_eq!(signed_part(&exe).unwrap().len(), 500);
        exe[at..at + 4].copy_from_slice(&5000u32.to_le_bytes());
        assert!(signed_part(&exe).is_none(), "beyond the end");
    }
    assert!(signed_part(b"MZ").is_none() && signed_part(&[0xff; 200]).is_none());
}

#[test]
fn an_unsigned_installer_is_refused() {
    // This test itself: a program, and signed by nobody.
    let me = std::env::current_exe().unwrap();
    let from = Installer { version: None, host: String::new(), remote: String::new(), size: 1 };
    assert!(unpack(Region::Cn, &me, &from).is_err());
    // Signed, but by somebody else.
    let other = Path::new(&std::env::var("SystemRoot").unwrap()).join("System32\\ntdll.dll");
    let why = unpack(Region::Cn, &other, &from).unwrap_err().to_string();
    assert!(why.contains("Microsoft Corporation"), "{}", why);
}

#[test]
fn an_address_gives_server_path_and_version() {
    let url = "https://syncstation.example.com/azurpromilia/launcher/c000/2026_x/AzurPromilia_manjuu_installer_1.0.2.2_35_SC000_202611242140.exe";
    let (host, remote, version) = take_apart(url).unwrap();
    assert_eq!((host.as_str(), version.as_deref()), ("https://syncstation.example.com/", Some("1.0.2.2")));
    assert_eq!(host + &remote, url);
    assert_eq!(version_in("AzurPromilia_setup_1.0.10.2_TC.exe"), Some("1.0.10.2"));
    assert_eq!(version_in("AzurPromilia_setup_1.0.10.2.exe"), Some("1.0.10.2"));
    for unnamed in ["https://pkg.example.com/games/lsxylyPCb_bilibili_20261126_095403fe12c6.exe", "https://example.com/a_1.0.2.exe", "https://example.com/a_1.0..2.exe"] {
        assert_eq!(take_apart(unnamed).unwrap().2, None, "{}", unnamed);
    }
    for bad in ["", "http://plain.example.com/a_1.0.2.2.exe", "https://example.com/", "https://example.com/a_1.0.2.2.apk"] {
        assert!(take_apart(bad).is_none(), "{}", bad);
    }
}

#[test]
fn both_websites_are_understood() {
    for said in [r#"{"nativeLauncherDownloadUrl":"u","x":1}"#, r#"{"pc_download_link":"u","related_mobile_game":{"pc_download_link":""}}"#] {
        assert_eq!(serde_json::from_str::<Downloads>(said).unwrap().url, "u");
    }
}

#[test]
fn newer_parts_are_told_by_version_or_else_by_address() {
    let offer = |version: Option<&str>| Installer { version: version.map(Into::into), host: String::new(), remote: "games/b.exe".into(), size: 1 };
    assert!(offer(Some("1.0.10.0")).is_news("1.0.9.0", None));
    assert!(!offer(Some("1.0.9.0")).is_news("1.0.9.0", Some("games/a.exe")) && !offer(Some("1.0.8.0")).is_news("1.0.9.0", None));
    assert!(offer(None).is_news("1.0.9.0", None) && offer(None).is_news("1.0.9.0", Some("games/a.exe")));
    assert!(!offer(None).is_news("1.0.9.0", Some("games/b.exe")));
}

#[test]
fn a_program_says_its_version() {
    // This test itself, which has the launcher's.
    let numbers = env!("CARGO_PKG_VERSION").split('-').next().unwrap();
    assert_eq!(version_of(&std::env::current_exe().unwrap()), Some(format!("{}.0", numbers)));
    assert_eq!(version_of(Path::new("Cargo.toml")), None);
}
