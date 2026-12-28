//! The icon in the taskbar's corner, and the hidden window behind it that a
//! second launcher finds this one by (see `instance`).

use crate::i18n::tr;
use crate::app::{main_action, Main, Shared};
use crate::task::{Kind, Phase};
use crate::util::{fmt_speed, wide};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const NAME: &str = "AZP Launcher";
const WM_TRAY: u32 = WM_APP + 1;
const MSG_TASK: u32 = WM_APP + 5;
const TIMER: usize = 1;
const OPEN: usize = 1;
const PLAY: usize = 2;
const PAUSE: usize = 3;
const QUIT: usize = 4;

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();
static LEAVING: AtomicBool = AtomicBool::new(false);

fn data() -> NOTIFYICONDATAW {
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = WINDOW.load(Relaxed) as HWND;
    d.uID = 1;
    d
}

fn copy_to(to: &mut [u16], text: &str) {
    let room = to.len() - 1;
    let units: Vec<u16> = text.encode_utf16().take(room).collect();
    to[..units.len()].copy_from_slice(&units);
    to[units.len()] = 0;
}

fn add_icon() {
    let mut d = data();
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    d.uCallbackMessage = WM_TRAY;
    d.hIcon = unsafe {
        // Resource 1 is the icon embedded by build.rs.
        let icon = LoadImageW(GetModuleHandleW(std::ptr::null()), std::ptr::without_provenance(1), IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), 0);
        if icon.is_null() { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) } else { icon }
    };
    copy_to(&mut d.szTip, NAME);
    unsafe { Shell_NotifyIconW(NIM_ADD, &d) };
}

/// Say `text` in a notification of the icon's.
pub fn announce(text: &str) {
    if WINDOW.load(Relaxed) == 0 {
        return;
    }
    let mut d = data();
    d.uFlags = NIF_INFO;
    d.dwInfoFlags = NIIF_INFO;
    copy_to(&mut d.szInfoTitle, NAME);
    copy_to(&mut d.szInfo, text);
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
}

/// The window has gone to the tray: said once each time the launcher runs.
pub fn went_away() {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        announce(tr("启动器仍在后台运行，点击托盘图标可以重新打开"));
    }
}

/// A task has begun: the icon tells of it until it has ended.
pub fn task_started() {
    let window = WINDOW.load(Relaxed);
    if window != 0 {
        unsafe { PostMessageW(window as HWND, MSG_TASK, 0, 0) };
    }
}

/// The launcher ends: the icon goes, and nobody is told any more that its
/// window is on its way.
pub fn remove() {
    LEAVING.store(true, Relaxed);
    if WINDOW.load(Relaxed) != 0 {
        unsafe { Shell_NotifyIconW(NIM_DELETE, &data()) };
    }
}

/// Returns whether a task is at work.
fn refresh(shared: &Shared) -> bool {
    let task = shared.task.lock().clone();
    crate::awake::keep(task.is_some());
    let tip = match &task {
        None => NAME.to_string(),
        Some(t) => {
            let part = crate::app::fraction(t).map_or(String::new(), |f| format!(" {:.1}%", f * 100.0));
            let what = match (t.phase(), t.kind) {
                (Phase::Preparing, _) => tr("准备中"),
                (Phase::Checking, _) => tr("校验中"),
                (Phase::Downloading, Kind::Preload) => tr("预下载"),
                (Phase::Downloading, _) => tr("下载中"),
                (Phase::Finishing, _) => tr("收尾中"),
            };
            let speed = if t.phase() == Phase::Downloading { format!(" · {}", fmt_speed(shared.speed.load(Relaxed))) } else { String::new() };
            format!("{}\n{}{}{}", NAME, what, part, speed)
        }
    };
    let mut d = data();
    d.uFlags = NIF_TIP;
    copy_to(&mut d.szTip, &tip);
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
    task.is_some()
}

fn can_play(shared: &Shared) -> bool {
    let local = shared.local.lock().clone();
    let versions = shared.versions.lock().clone();
    let released = versions.as_ref().and_then(|v| v.released.as_ref());
    shared.task.lock().is_none() && main_action(&local, shared.playing.load(Relaxed), released, false) == Main::Play
}

fn menu(window: HWND, shared: &Arc<Shared>) {
    let mut items = vec![(OPEN, tr("打开启动器"))];
    if can_play(shared) {
        items.push((PLAY, tr("开始游戏")));
    }
    if shared.task.lock().is_some() {
        items.push((PAUSE, tr("暂停")));
    }
    items.push((QUIT, tr("退出")));
    let chosen = unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        for (id, text) in items {
            AppendMenuW(menu, MF_STRING, id, wide(text).as_ptr());
        }
        let mut at = POINT { x: 0, y: 0 };
        GetCursorPos(&mut at);
        // Else the menu would not close on a click elsewhere.
        SetForegroundWindow(window);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, 0, window, std::ptr::null());
        DestroyMenu(menu);
        chosen as usize
    };
    match chosen {
        OPEN => drop(shared.show()),
        PLAY => shared.play(),
        PAUSE => shared.pause(),
        QUIT => quit(shared),
        _ => {}
    }
}

fn quit(shared: &Shared) -> ! {
    remove();
    // A launcher started from now on finds nobody to ask for a window, and
    // waits to take this one's place.
    unsafe { DestroyWindow(WINDOW.swap(0, Relaxed) as HWND) };
    shared.shutdown();
    crate::note!("closed from the tray");
    std::process::exit(0)
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(shared) = SHARED.get() else { return DefWindowProcW(window, message, w, l) };
    match message {
        WM_TRAY => {
            match l as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK | NIN_BALLOONUSERCLICK => drop(shared.show()),
                WM_RBUTTONUP | WM_CONTEXTMENU => menu(window, shared),
                _ => {}
            }
            0
        }
        WM_TIMER | MSG_TASK => {
            // While nothing is at work the launcher does not wake up at all.
            if refresh(shared) {
                SetTimer(window, TIMER, 2000, None);
            } else {
                KillTimer(window, TIMER);
            }
            0
        }
        crate::instance::MSG_SHOW => {
            if !LEAVING.load(Relaxed) && shared.show() { crate::instance::SHOWN } else { 0 }
        }
        crate::instance::MSG_QUIT => quit(shared),
        _ if Some(&message) == TASKBAR_CREATED.get() => {
            add_icon(); // Explorer was started anew.
            0
        }
        _ => DefWindowProcW(window, message, w, l),
    }
}

pub fn start(shared: Arc<Shared>) {
    let _ = SHARED.set(shared);
    let _ = std::thread::Builder::new().name("tray".into()).spawn(|| unsafe {
        let (class, title, module) = (wide(crate::instance::TRAY_CLASS), wide(crate::instance::tray_title()), GetModuleHandleW(std::ptr::null()));
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(procedure);
        wc.hInstance = module;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        let created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        let _ = TASKBAR_CREATED.set(created);
        // A top-level window, hidden: a message-only one is not told of TaskbarCreated.
        let window = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), 0, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), module, std::ptr::null());
        if window.is_null() {
            return;
        }
        crate::instance::let_through(window, created);
        WINDOW.store(window as isize, Relaxed);
        add_icon();
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    });
}
