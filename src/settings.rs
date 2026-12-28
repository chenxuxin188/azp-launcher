//! What the user has chosen, and what the launcher remembers between starts:
//! `settings.json` in the data folder.

use crate::i18n::Lang;
use crate::region::Region;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// What each region has of its own.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Own {
    /// Where the official launcher is, if it does not say so itself.
    pub official_dir: Option<PathBuf>,
    /// Where the game is or is to be; none until chosen or found.
    pub game_dir: Option<PathBuf>,
    pub extra_args: String,
    /// How the game was started last, for a start without a connection.
    pub last_entry: String,
    pub last_params: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub language: Lang,
    pub region: Region,
    pub regions: BTreeMap<Region, Own>,
    pub connections: usize,
    /// MB per second, 0 for no limit.
    pub limit_mb: u32,
    pub close_to_tray: bool,
    /// Hide the window while the game runs.
    pub hide_while_playing: bool,
    /// Look for a newer launcher now and then.
    pub check_updates: bool,
    /// Made up at the first start, see `Api::new`.
    pub device: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Lang::Hans,
            region: Region::Cn,
            regions: BTreeMap::new(),
            connections: 64,
            limit_mb: 0,
            close_to_tray: true,
            hide_while_playing: true,
            check_updates: true,
            device: String::new(),
        }
    }
}

fn file() -> PathBuf {
    crate::util::data_dir().join("settings.json")
}

/// The settings in `text`; what Windows is in decides the language where
/// there are none yet.
fn read(text: Option<Vec<u8>>, windows: Lang) -> Settings {
    let written: Option<serde_json::Value> = text.and_then(|t| serde_json::from_slice(&t).ok());
    let mut s = match written {
        None => Settings { language: windows, ..Default::default() },
        Some(written) => {
            let mut s: Settings = serde_json::from_value(written.clone()).unwrap_or_default();
            // Up to 0.2.0 there was one region, and what is its own now
            // stood among the rest.
            if written.get("regions").is_none() {
                s.regions.insert(Region::Cn, serde_json::from_value(written).unwrap_or_default());
            }
            s
        }
    };
    s.connections = s.connections.clamp(4, crate::engine::MOST_CONNECTIONS);
    s
}

impl Settings {
    /// As they are, without noting anything.
    pub fn peek() -> Self {
        read(std::fs::read(file()).ok(), Lang::of_windows())
    }

    pub fn load() -> Self {
        let mut s = Self::peek();
        if s.device.is_empty() {
            s.device = crate::util::random_id();
            s.save();
        }
        s
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(crate::util::data_dir());
        if let Err(e) = serde_json::to_vec_pretty(self).map_err(std::io::Error::from).and_then(|b| crate::util::write_atomic(&file(), &b)) {
            crate::note!("the settings could not be saved: {}", e);
        }
    }

    pub fn of(&self, region: Region) -> Own {
        self.regions.get(&region).cloned().unwrap_or_default()
    }

    /// Those of the region that is chosen.
    pub fn own(&self) -> Own {
        self.of(self.region)
    }

    pub fn own_mut(&mut self) -> &mut Own {
        self.regions.entry(self.region).or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_chosen_before_there_were_regions_is_kept() {
        let old = br#"{"official_dir":"C:\\AzurPromilia","game_dir":"D:\\Game","connections":32,"limit_mb":5,"close_to_tray":false,
            "hide_while_playing":true,"extra_args":"-x","device":"d","last_entry":"a.exe","last_params":"-y"}"#;
        let s = read(Some(old.to_vec()), Lang::En);
        assert_eq!((s.language, s.region, s.connections, s.limit_mb, s.close_to_tray), (Lang::Hans, Region::Cn, 32, 5, false));
        let own = s.own();
        assert_eq!((own.game_dir.unwrap(), own.official_dir.unwrap()), ("D:\\Game".into(), "C:\\AzurPromilia".into()));
        assert_eq!((own.extra_args.as_str(), own.last_entry.as_str(), own.last_params.as_str()), ("-x", "a.exe", "-y"));
        assert_eq!(s.of(Region::Tc), Own::default());
    }

    #[test]
    fn each_region_has_its_own_folder_and_the_first_start_the_language_of_windows() {
        let mut s = read(None, Lang::Ja);
        assert_eq!(s.language, Lang::Ja);
        s.own_mut().game_dir = Some("D:\\cn".into());
        s.region = Region::Tc;
        s.own_mut().game_dir = Some("D:\\tc".into());
        let again = read(Some(serde_json::to_vec(&s).unwrap()), Lang::En);
        assert_eq!(again, s);
        assert_eq!(again.of(Region::Cn).game_dir, Some("D:\\cn".into()));
    }
}
