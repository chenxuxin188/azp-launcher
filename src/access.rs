//! The steps taken with administrator rights: putting the launcher into a
//! folder such as `C:\Program Files`, and taking it out again. The launcher
//! runs itself once more for that one step (a UAC prompt); the folder stays
//! closed to other programs. A run with administrator rights takes nothing
//! on trust from whoever started it, so where Windows is, is asked of Windows.

use crate::t;
use crate::i18n::tr;
use anyhow::{bail, Context, Result};
use std::io;
use std::path::{Path, PathBuf};

/// Where Windows has the folder that goes by `name` in the environment
/// (`ProgramFiles`, `SystemRoot`, ...), and `Users` for the folder all
/// profiles are in. Asked of Windows and not of the environment, which a
/// run with administrator rights may have from whoever started it.
fn known_folder(name: &str) -> Option<String> {
    use windows_sys::Win32::UI::Shell::*;
    let mut buf = [0u16; 520];
    let found = if name == "Users" {
        let mut len = buf.len() as u32;
        unsafe { GetProfilesDirectoryW(buf.as_mut_ptr(), &mut len) != 0 }
    } else {
        let csidl = match name {
            "SystemRoot" => CSIDL_WINDOWS,
            "ProgramFiles" | "ProgramW6432" => CSIDL_PROGRAM_FILES,
            "ProgramFiles(x86)" => CSIDL_PROGRAM_FILESX86,
            "CommonProgramFiles" => CSIDL_PROGRAM_FILES_COMMON,
            "CommonProgramFiles(x86)" => CSIDL_PROGRAM_FILES_COMMONX86,
            "ProgramData" => CSIDL_COMMON_APPDATA,
            _ => return None,
        };
        unsafe { SHGetFolderPathW(std::ptr::null_mut(), csidl as i32, std::ptr::null_mut(), 0, buf.as_mut_ptr()) >= 0 }
    };
    let len = buf.iter().position(|c| *c == 0).unwrap_or(0);
    (found && len > 0).then(|| String::from_utf16_lossy(&buf[..len]))
}

/// `System32`, where the tools run by the steps below are.
pub fn system_dir() -> PathBuf {
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 520];
    let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len == 0 || len >= buf.len() {
        return PathBuf::from("C:\\Windows\\System32");
    }
    PathBuf::from(String::from_utf16_lossy(&buf[..len]))
}

/// Whether this run has administrator rights.
pub fn elevated() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

/// Whether a file can be made in `dir` as things are (no prompt).
pub fn writable(dir: &Path) -> bool {
    let file = dir.join(format!(".azp-write-test-{}", std::process::id()));
    let made = std::fs::File::create(&file).is_ok();
    let _ = std::fs::remove_file(&file);
    made
}

/// Whether `dir` is a folder too much hangs on to put the launcher in or
/// give rights on (see `too_broad`), as this computer has them.
pub fn is_too_broad(dir: &Path) -> bool {
    too_broad(dir, &known_folder)
}

/// A path as Windows compares it, for telling two folders apart.
fn folded(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// Whether modify rights on `dir` would reach far beyond what the launcher
/// puts there: a whole drive, Windows, the folder all programs are
/// installed in, or all of somebody's files. Rights given on a folder pass
/// to everything in it, and with rights on `C:\Program Files` any program
/// running as the user could replace any other program on the computer.
/// `env` looks up an environment variable.
fn too_broad(dir: &Path, env: &dyn Fn(&str) -> Option<String>) -> bool {
    use std::path::Component;
    // Not a place that can be told for sure.
    if !dir.is_absolute() || dir.components().any(|c| matches!(c, Component::ParentDir)) {
        return true;
    }
    // A drive or a network share itself.
    if !dir.components().any(|c| matches!(c, Component::Normal(_))) {
        return true;
    }
    let dir = folded(dir);
    let named = |name: &str| env(name).map(|v| folded(Path::new(&v))).filter(|v| !v.is_empty());
    if named("SystemRoot").is_some_and(|windows| dir == windows || dir.starts_with(&format!("{}\\", windows))) {
        return true;
    }
    let whole = [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "CommonProgramFiles",
        "CommonProgramFiles(x86)",
        "ProgramData",
    ];
    if whole.iter().filter_map(|name| named(name)).any(|folder| folder == dir) {
        return true;
    }
    // `C:\Users`, where everybody's files are, and all of anybody's in it.
    let users = named("Users").or_else(|| env("USERPROFILE").and_then(|p| Path::new(&p).parent().map(folded)));
    users.is_some_and(|users| dir == users || dir.rsplit_once('\\').is_some_and(|(above, _)| above == users))
}

/// Make `dir` if need be and see whether a file can be made in it.
pub fn probe(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let file = dir.join(format!(".azp-write-test-{}", std::process::id()));
    std::fs::File::create(&file)?;
    let _ = std::fs::remove_file(&file);
    Ok(())
}

/// Quote one command-line argument the way the Windows argument parser expects.
fn quote(arg: &str) -> String {
    let trailing = arg.len() - arg.trim_end_matches('\\').len();
    format!("\"{}{}\"", arg, "\\".repeat(trailing))
}

/// For testing the steps taken with administrator rights in folders that
/// need none: with `PROMILIA_DEBUG_NO_ELEVATION` set, every folder is treated
/// as one that needs them, and the steps are ordinary runs (no prompt),
/// which can do no more than the launcher can anyway. Set to `declined`,
/// no step is run at all: as when the prompt is answered with No.
pub fn rehearsal() -> bool {
    std::env::var_os("PROMILIA_DEBUG_NO_ELEVATION").is_some()
}

/// How a run with administrator rights ended.
pub enum Elevated {
    /// The prompt was answered with No.
    Declined,
    /// It ran, and ended with this exit code (0: done).
    Exit(u32),
}

/// Run the launcher once more with administrator rights, with `args`, and
/// wait for it to end. Windows asks first (a UAC prompt).
pub fn run_elevated(args: &[String]) -> Result<Elevated> {
    use crate::util::wide;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let exe = std::env::current_exe().context(tr("无法确定启动器程序的位置"))?;
    if rehearsal() {
        use std::os::windows::process::CommandExt;
        if std::env::var("PROMILIA_DEBUG_NO_ELEVATION").is_ok_and(|answer| answer == "declined") {
            return Ok(Elevated::Declined);
        }
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let status = std::process::Command::new(&exe).args(args).creation_flags(CREATE_NO_WINDOW).status()?;
        return Ok(Elevated::Exit(status.code().unwrap_or(1) as u32));
    }
    let params = args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ");

    let file = wide(&exe);
    let params = wide(&params);
    let verb = wide("runas");

    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_HIDE;

    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            return Ok(Elevated::Declined);
        }
        bail!("{}", t!("无法请求管理员权限：{}", err));
    }
    if info.hProcess.is_null() {
        bail!(tr("需要管理员权限的步骤没有启动"));
    }
    let mut code: u32 = 1;
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
    }
    Ok(Elevated::Exit(code))
}
