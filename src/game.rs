//! The game on this PC: where it is, which version, and starting it.
//!
//! Everything is kept where the official launcher keeps it (the registry key
//! below, `_index` in the game's folder), so that either launcher can go on
//! with what the other one has installed.

use crate::api::Start;
use crate::official::Official;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const KEY: &str = "Software\\AzurPromilia\\35_C000";
pub const EXE: &str = "AzurPromilia.exe";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub version: String,
    pub version_name: String,
}

pub fn index_dir(game: &Path) -> PathBuf {
    game.join("_index")
}

/// The version that is installed whole; none while an install is unfinished.
pub fn installed(game: &Path) -> Option<Version> {
    let read = std::fs::read(index_dir(game).join("version")).ok()?;
    let version: Version = serde_json::from_slice(&read).ok()?;
    // It becomes part of a path.
    (crate::util::plain_name(&version.version, 64) && game.join(EXE).is_file()).then_some(version)
}

/// Whether an install was begun here, by either launcher.
pub fn begun(game: &Path) -> bool {
    index_dir(game).is_dir()
}

/// Where the official launcher has the game, or would put it.
pub fn known_dir(official: Option<&Official>) -> Option<PathBuf> {
    let noted = crate::reg::Key::open(KEY, false).and_then(|k| k.get_string("Path")).filter(|p| !p.is_empty()).map(PathBuf::from);
    noted.or_else(|| Some(official?.base.join("AzurPromilia_Game")))
}

/// Note the version as installed, for both launchers.
pub fn set_installed(game: &Path, version: &Version) -> Result<()> {
    let dir = index_dir(game);
    std::fs::create_dir_all(&dir)?;
    crate::util::write_atomic_patiently(&dir.join("version"), &serde_json::to_vec(version)?).context("无法记录已安装的版本")?;
    let noted = crate::reg::Key::create(KEY).and_then(|k| {
        k.set_string("Path", &game.to_string_lossy())?;
        k.set_string("Version", &version.version)?;
        k.set_string("VersionName", &version.version_name)?;
        k.set_string("Exe", EXE)
    });
    if let Err(e) = noted {
        crate::note!("the official launcher could not be told of the version: {}", e);
    }
    Ok(())
}

pub fn is_running(game: &Path) -> bool {
    crate::fsx::is_running(&game.join(EXE))
}

/// What the official launcher hands to the game through its environment:
/// nobody signed in (the game does that itself), and through which channel
/// the launcher came.
fn environment(official: &Official) -> [(&'static str, String); 2] {
    let read = std::fs::read(official.base.join("AppData\\delyinfo.json")).ok();
    let origin: serde_json::Value = read.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let text = |name: &str, or: &str| origin.get(name).and_then(|v| v.as_str()).unwrap_or(or).to_string();
    let user = serde_json::json!({ "uid": "", "utoken": "", "accountType": 0 });
    let channel = serde_json::json!({
        "channelCode": "C000",
        "subChannelCode": text("sub_channel_code", "SC000"),
        "tapLoginSwitch": origin.get("tap_login_switch").and_then(|v| v.as_bool()).unwrap_or(true),
        "initTraceId": text("init_trace_id", ""),
        "currentTraceId": text("current_trace_id", ""),
        "previousTraceId": text("previous_trace_id", ""),
    });
    [("manjuu_user_info", user.to_string()), ("manjuu_channel_info", channel.to_string())]
}

/// The program to start: only one inside the game's folder.
fn program(game: &Path, start: &Start) -> Result<PathBuf> {
    let entry = if start.launch_entry.is_empty() { EXE } else { &start.launch_entry };
    let exe = crate::util::safe_join(game, entry).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")));
    let exe = exe.ok_or_else(|| anyhow!("服务器给出的启动程序不正常：{}", entry))?;
    if !exe.is_file() {
        bail!("找不到游戏程序 {}，请先修复游戏", exe.display());
    }
    Ok(exe)
}

/// Start the game and wait until it has ended. `started` is called once it runs.
pub fn play(official: &Official, game: &Path, start: &Start, extra: &str, started: impl FnOnce()) -> Result<()> {
    let exe = program(game, start)?;
    let args: Vec<&str> = start.launch_params.split_whitespace().chain(extra.split_whitespace()).collect();
    crate::note!("starting {} {}", exe.display(), args.join(" "));
    let mut command = std::process::Command::new(&exe);
    command.args(&args).current_dir(game).envs(environment(official));
    match command.spawn() {
        Ok(mut child) => {
            started();
            let ended = child.wait()?;
            crate::note!("the game has ended ({})", ended);
        }
        // ERROR_ELEVATION_REQUIRED: only the shell can ask for the rights.
        Err(e) if e.raw_os_error() == Some(740) => elevated(&exe, game, &args.join(" "), official, started)?,
        Err(e) => return Err(anyhow!("启动游戏失败：{}", e)),
    }
    // The program may have handed over to another one of the same name.
    while is_running(game) {
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    Ok(())
}

/// Through the shell, which shows Windows' prompt. A program started so gets
/// the environment of this process, so it is set here first.
fn elevated(exe: &Path, game: &Path, args: &str, official: &Official, started: impl FnOnce()) -> Result<()> {
    use crate::util::wide;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
    use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    for (name, value) in environment(official) {
        std::env::set_var(name, value);
    }
    let (file, dir, params, verb) = (wide(exe), wide(game), wide(args), wide("runas"));
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.lpDirectory = dir.as_ptr();
    info.nShow = 1;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            bail!("没有获得管理员权限，游戏未启动");
        }
        bail!("启动游戏失败：{}", e);
    }
    started();
    if !info.hProcess.is_null() {
        unsafe {
            WaitForSingleObject(info.hProcess, INFINITE);
            CloseHandle(info.hProcess);
        }
    }
    Ok(())
}

/// Open a folder or an address with what Windows has for it.
pub fn open(target: &str) {
    use crate::util::wide;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    unsafe { ShellExecuteW(std::ptr::null_mut(), wide("open").as_ptr(), wide(target).as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_program_inside_the_game_is_started() {
        let dir = std::env::temp_dir().join(format!("promilia-game-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(EXE), b"").unwrap();
        let start = |entry: &str| Start { launch_entry: entry.into(), ..Default::default() };
        assert_eq!(program(&dir, &start("")).unwrap(), dir.join(EXE));
        for bad in ["..\\evil.exe", "C:\\Windows\\notepad.exe", "a.bat", "missing.exe"] {
            assert!(program(&dir, &start(bad)).is_err(), "{}", bad);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
