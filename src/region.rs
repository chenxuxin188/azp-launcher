//! The game's services by region. Each is a client, an account and a folder
//! of its own. The three here come with the same official launcher, set up
//! for its region by the file that says which channel it is of; Japan
//! (Yostar) and Korea (Nexon) have launchers of other makes.

use crate::i18n::tr;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Region {
    #[default]
    Cn,
    Bili,
    Tc,
}

impl Region {
    pub const ALL: [Region; 3] = [Region::Cn, Region::Bili, Region::Tc];

    /// As the command line calls it.
    pub fn id(self) -> &'static str {
        match self {
            Region::Cn => "cn",
            Region::Bili => "bili",
            Region::Tc => "tc",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Region::Cn => tr("国服"),
            Region::Bili => tr("B 服"),
            Region::Tc => tr("台服"),
        }
    }

    /// What its game is in. The text comes with the client, and the launcher
    /// has no say in the voices.
    pub fn languages(self) -> &'static str {
        match self {
            Region::Cn | Region::Bili => tr("游戏文字为简体中文，配音在游戏内切换"),
            Region::Tc => tr("游戏文字为繁体中文，中文/日文配音在游戏内切换"),
        }
    }

    /// Tells the official launchers apart, and ends their registry keys.
    pub fn channel(self) -> &'static str {
        match self {
            Region::Cn => "C000",
            Region::Bili => "C001",
            Region::Tc => "C500",
        }
    }

    pub fn bases(self) -> [&'static str; 2] {
        match self {
            Region::Cn | Region::Bili => ["https://api-grp.manjuu.com", "https://api-grp-l2.manjuu.com"],
            Region::Tc => ["https://api-grp-rgn1.jimi-global.com", "https://l2-api-grp-rgn1.jimi-global.com"],
        }
    }

    /// The language its service answers in.
    pub fn lang(self) -> &'static str {
        match self {
            Region::Cn | Region::Bili => "zh-Hans",
            Region::Tc => "zh-Hant",
        }
    }

    /// What the game's folder is called.
    pub fn folder(self) -> &'static str {
        match self {
            Region::Cn | Region::Bili => "AzurPromilia_Game",
            Region::Tc => "AzurPromilia_TC_game",
        }
    }

    /// What its website calls the game when it asks where the official
    /// launcher's installer is. None where there is no such website.
    pub fn site_game(self) -> Option<&'static str> {
        match self {
            Region::Cn => Some("35"),
            Region::Bili => None,
            Region::Tc => Some("43"),
        }
    }

    /// Who signs its official launcher, as far as that is known.
    pub fn maker(self) -> Option<&'static str> {
        match self {
            Region::Cn => Some("上海蛮奈网络科技有限公司"),
            Region::Bili => None,
            Region::Tc => Some("JIMI PTE. LTD."),
        }
    }

    /// Where its official launcher is to be had, as far as that is known.
    pub fn home(self) -> Option<&'static str> {
        match self {
            Region::Cn => Some("https://azurpromilia.manjuu.com/"),
            Region::Bili => None,
            Region::Tc => Some("https://azurpromilia.jimi-global.com/home/"),
        }
    }
}
