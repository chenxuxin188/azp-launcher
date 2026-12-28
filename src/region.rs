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

/// Where the installer of an official launcher is asked for, and what the
/// game is called there.
#[derive(Clone, Copy, Debug)]
pub enum Site {
    /// The website of the game, which is asked at the region's own servers.
    Own(&'static str),
    /// The game centre of Bilibili.
    Bilibili(&'static str),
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

    pub fn site(self) -> Site {
        match self {
            Region::Cn => Site::Own("35"),
            Region::Bili => Site::Bilibili("114346"),
            Region::Tc => Site::Own("43"),
        }
    }

    /// Who signs its official launcher. That does not tell China's from
    /// Bilibili's: they come from the same maker.
    pub fn maker(self) -> &'static str {
        match self {
            Region::Cn | Region::Bili => "上海蛮奈网络科技有限公司",
            Region::Tc => "JIMI PTE. LTD.",
        }
    }

    /// Where its game downloads resources from once it has been started: the
    /// servers, and the folder there. None where nobody has looked yet.
    pub fn resources(self) -> Option<([&'static str; 2], &'static str)> {
        match self {
            Region::Cn => Some((["https://prod-patch-all-p3-cn.manjuu.com/", "https://l1-prod-patch-all-p3-cn.manjuu.com/"], "project-3/chs/windows/")),
            Region::Bili => None,
            Region::Tc => Some((["https://l1-prod-patch-all-p3-cht.jimi-global.com/", "https://l2-prod-patch-all-p3-cht.jimi-global.com/"], "project-3/cht/windows/")),
        }
    }

    /// Where its official launcher is to be had.
    pub fn home(self) -> &'static str {
        match self {
            Region::Cn => "https://azurpromilia.manjuu.com/",
            Region::Bili => "https://www.biligame.com/detail/?id=114346",
            Region::Tc => "https://azurpromilia.jimi-global.com/home/",
        }
    }
}
