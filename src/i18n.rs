//! The languages of the interface. The texts stand in the code in Simplified
//! Chinese, which is also what the others are looked up by (`texts.rs`).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Write;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lang {
    #[serde(rename = "zh-Hans")]
    Hans,
    #[serde(rename = "zh-Hant")]
    Hant,
    #[serde(rename = "ja")]
    Ja,
    #[serde(rename = "en")]
    En,
}

static NOW: AtomicU8 = AtomicU8::new(0);

impl Lang {
    pub const ALL: [Lang; 4] = [Lang::Hans, Lang::Hant, Lang::Ja, Lang::En];

    /// In the language itself.
    pub fn name(self) -> &'static str {
        match self {
            Lang::Hans => "简体中文",
            Lang::Hant => "繁體中文",
            Lang::Ja => "日本語",
            Lang::En => "English",
        }
    }

    pub fn of_windows() -> Self {
        Self::of_id(unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() })
    }

    fn of_id(id: u16) -> Self {
        match (id & 0x3ff, id) {
            (0x04, 0x0404 | 0x0c04 | 0x1404 | 0x7c04) => Lang::Hant,
            (0x04, _) => Lang::Hans,
            (0x11, _) => Lang::Ja,
            _ => Lang::En,
        }
    }
}

pub fn now() -> Lang {
    Lang::ALL[NOW.load(Relaxed) as usize]
}

pub fn set(lang: Lang) {
    NOW.store(lang as u8, Relaxed);
}

/// `text` in the language of the interface.
pub fn tr(text: &'static str) -> &'static str {
    static KNOWN: OnceLock<HashMap<&str, [&str; 3]>> = OnceLock::new();
    match now() {
        Lang::Hans => text,
        other => {
            let known = KNOWN.get_or_init(|| crate::texts::TEXTS.iter().map(|t| (t[0], [t[1], t[2], t[3]])).collect());
            known.get(text).map_or(text, |t| t[other as usize - 1])
        }
    }
}

/// `text` with its places filled: `{}` by the next one of `with`, `{1}` by
/// the second, for a language that has them in another order.
pub fn fill(text: &str, with: &[&dyn std::fmt::Display]) -> String {
    let (mut out, mut rest, mut next) = (String::with_capacity(text.len() + 32), text, 0);
    while let Some((before, after)) = rest.split_once('{') {
        let Some((place, after)) = after.split_once('}') else { break };
        let n = place.parse().unwrap_or_else(|_| { next += 1; next - 1 });
        out.push_str(before);
        if let Some(value) = with.get(n) {
            let _ = write!(out, "{}", value);
        }
        rest = after;
    }
    out + rest
}

/// `format!` for a text of the interface; its places are all `{}`.
#[macro_export]
macro_rules! t {
    ($text:literal $(, $with:expr)* $(,)?) => {
        $crate::i18n::fill($crate::i18n::tr($text), &[$(&$with as &dyn std::fmt::Display),*])
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn places_are_filled_in_any_order() {
        let with: [&dyn std::fmt::Display; 2] = [&"a{}", &"b"];
        assert_eq!(fill("{} 和 {}。", &with), "a{} 和 b。");
        assert_eq!(fill("{1} of {0}", &with), "b of a{}");
        assert_eq!(fill("nothing", &with), "nothing");
    }

    #[test]
    fn windows_languages_are_told_apart() {
        let of = [0x0804, 0x1004, 0x0404, 0x0c04, 0x0411, 0x0409, 0x0412].map(Lang::of_id);
        assert_eq!(of, [Lang::Hans, Lang::Hans, Lang::Hant, Lang::Hant, Lang::Ja, Lang::En, Lang::En]);
    }

    /// The texts of the code between `mark` and the end of the literal.
    fn literals(code: &str, mark: &str, into: &mut BTreeSet<String>) {
        for (at, _) in code.match_indices(mark) {
            let before = code[..at].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let body = &code[at + mark.len()..];
            let (mut text, mut chars) = (String::new(), body.chars());
            loop {
                match chars.next().unwrap() {
                    '"' => break,
                    '\\' => text.push(match chars.next().unwrap() { 'n' => '\n', c => c }),
                    c => text.push(c),
                }
            }
            into.insert(text);
        }
    }

    #[test]
    fn every_text_is_there_in_every_language() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut used = BTreeSet::new();
        for file in std::fs::read_dir(src).unwrap().flatten().filter(|f| f.path().extension().is_some_and(|e| e == "rs") && f.file_name() != "i18n.rs") {
            let code = std::fs::read_to_string(file.path()).unwrap().replace('\r', "");
            let code = code.split("\n#[cfg(test)]\n").next().unwrap();
            literals(code, "tr(\"", &mut used);
            literals(code, "t!(\"", &mut used);
        }
        let known: BTreeSet<String> = crate::texts::TEXTS.iter().map(|t| t[0].to_string()).collect();
        assert_eq!(known.len(), crate::texts::TEXTS.len(), "a text is there twice");
        assert_eq!(used.difference(&known).collect::<Vec<_>>(), Vec::<&String>::new(), "not translated");
        assert_eq!(known.difference(&used).collect::<Vec<_>>(), Vec::<&String>::new(), "no longer used");
        let places = |t: &str| t.matches('{').count();
        for t in crate::texts::TEXTS {
            assert!(t.iter().all(|x| !x.is_empty() && places(x) == places(t[0])), "{:?}", t);
        }
    }
}
