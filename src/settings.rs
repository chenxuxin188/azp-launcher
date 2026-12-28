//! What the user has chosen, and what the launcher remembers between starts:
//! `settings.json` in the data folder.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Where the game is or is to be; none until chosen or found.
    pub game_dir: Option<PathBuf>,
    pub connections: usize,
    /// MB per second, 0 for no limit.
    pub limit_mb: u32,
    pub close_to_tray: bool,
    /// Hide the window while the game runs.
    pub hide_while_playing: bool,
    pub extra_args: String,
    /// Made up at the first start, see `Api::new`.
    pub device: String,
    /// How the game was started last, for a start without a connection.
    pub last_entry: String,
    pub last_params: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            game_dir: None,
            connections: 64,
            limit_mb: 0,
            close_to_tray: true,
            hide_while_playing: true,
            extra_args: String::new(),
            device: String::new(),
            last_entry: String::new(),
            last_params: String::new(),
        }
    }
}

fn file() -> PathBuf {
    crate::util::data_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        let read = std::fs::read(file()).ok();
        let mut s: Settings = read.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        s.connections = s.connections.clamp(4, crate::engine::MOST_CONNECTIONS);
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
}
