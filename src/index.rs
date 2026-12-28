//! The list of the files a version of the game is made of.
//!
//! One line each: `number,size,md5,path,address,`; folders have no address.
//! The first line gives how many lines, files and folders there are.

use crate::t;
use crate::util::{hex_to_md5, safe_join};
use anyhow::{bail, Result};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The path in the game's folder, as the list has it (`\` between parts).
    pub name: String,
    pub size: u64,
    pub md5: [u8; 16],
    /// The address below each of the download servers.
    pub remote: String,
}

#[derive(Clone, Debug, Default)]
pub struct Index {
    pub files: Vec<Entry>,
    pub dirs: Vec<String>,
}

impl Index {
    /// A list that is cut short, or that names a place outside the game's
    /// folder, is refused as a whole.
    pub fn parse(text: &str) -> Result<Self> {
        let mut index = Index::default();
        let mut promised = None;
        for line in text.lines() {
            let line = line.trim();
            let line = line.strip_suffix(',').unwrap_or(line);
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split(',').collect();
            match parts[..] {
                [_, files, _] if promised.is_none() => promised = files.parse::<usize>().ok(),
                [_, _, _, dir] => {
                    check_name(dir)?;
                    index.dirs.push(dir.to_string());
                }
                [_, size, md5, name, remote] => {
                    check_name(name)?;
                    let (Ok(size), Some(md5)) = (size.parse(), hex_to_md5(md5)) else {
                        bail!("{}", t!("文件清单有一行无法识别：{}", line));
                    };
                    if remote.is_empty() || remote.contains("://") || remote.starts_with('/') || remote.split('/').any(|p| p == "..") {
                        bail!("{}", t!("文件清单里的下载地址不正常：{}", remote));
                    }
                    index.files.push(Entry { name: name.to_string(), size, md5, remote: remote.to_string() });
                }
                _ => bail!("{}", t!("文件清单有一行无法识别：{}", line)),
            }
        }
        if index.files.is_empty() || promised.is_some_and(|n| n != index.files.len()) {
            bail!("{}", t!("文件清单不完整（{} 个文件，应有 {}）", index.files.len(), promised.unwrap_or(0)));
        }
        Ok(index)
    }
}

fn check_name(name: &str) -> Result<()> {
    match safe_join(Path::new("C:\\g"), name) {
        Some(_) => Ok(()),
        None => bail!("{}", t!("文件清单里的路径不正常：{}", name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD5: &str = "f2956394eb8a8474c79b7de83af4d473";

    #[test]
    fn files_and_folders_are_told_apart() {
        let index = Index::parse(&format!("3,2,1\r\n0,0,{0},Data,\r\n1,5,{0},Data\\a.r,x/Data/a.r\r\n2,7,{0},b.dll,x/b.dll,\r\n", MD5)).unwrap();
        assert_eq!(index.dirs, ["Data"]);
        assert_eq!(index.files.len(), 2);
        assert_eq!(index.files[0].name, "Data\\a.r");
        assert_eq!(index.files[1].remote, "x/b.dll");
        assert_eq!(index.files.iter().map(|f| f.size).sum::<u64>(), 12);
    }

    #[test]
    fn a_list_cut_short_is_refused() {
        assert!(Index::parse(&format!("3,2,1\n1,5,{},a,x/a\n", MD5)).is_err());
        assert!(Index::parse("").is_err());
    }

    #[test]
    fn a_list_that_points_elsewhere_is_refused() {
        for (name, remote) in [("..\\a", "x/a"), ("C:\\a", "x/a"), ("a", "https://e/a"), ("a", "x/../a"), ("a", "/a")] {
            assert!(Index::parse(&format!("1,1,0\n1,5,{},{},{}\n", MD5, name, remote)).is_err(), "{} {}", name, remote);
        }
    }
}
