#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod access;
mod api;
mod app;
mod awake;
mod cli;
mod engine;
mod fsx;
mod game;
mod gfx;
mod i18n;
mod images;
mod index;
mod installer;
mod instance;
mod log;
mod manifest;
mod official;
mod own_update;
mod parts;
#[allow(dead_code)] // Shared with hoyomi-launcher.
mod reg;
mod region;
mod resources;
mod settings;
mod setup;
#[allow(dead_code)] // Shared with hoyomi-launcher.
mod shell;
mod signer;
mod task;
mod texts;
mod tray;
#[allow(dead_code)] // Shared with hoyomi-launcher.
mod trust;
mod ui;
mod update;
#[allow(dead_code)] // Shared with hoyomi-launcher.
mod util;
mod version;
mod widgets;

fn main() {
    i18n::set(settings::Settings::peek().language);
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The steps the launcher runs itself for with administrator rights.
    let step = match args.first().map(String::as_str) {
        Some(setup::INSTALL_CMD) => Some(setup::install_elevated(&args[1..]).is_err() as i32),
        Some(setup::REMOVE_CMD) => Some(setup::remove_here().is_err() as i32),
        Some(update::APPLY_CMD) => Some(update::apply_elevated(&args[1..]) as i32),
        _ => None,
    };
    if let Some(code) = step {
        std::process::exit(code);
    }
    if args.first().is_some_and(|a| cli::is_command(a)) {
        attach_console();
        if let Err(e) = cli::run(&args) {
            eprintln!("{}", t!("错误：{}", format!("{:#}", e)));
            std::process::exit(1);
        }
        return;
    }
    // PROMILIA_DEBUG_PAGE=installer: the install window whatever is installed.
    let startup = match std::env::var("PROMILIA_DEBUG_PAGE").as_deref() {
        Ok("installer") => setup::Startup::Installer,
        _ => setup::on_startup(),
    };
    match startup {
        setup::Startup::Exit => return,
        setup::Startup::Installer => {
            if let Err(e) = installer::run() {
                setup::message_box(&t!("无法打开安装窗口：{}", format!("{:#}", e)));
            }
            return;
        }
        setup::Startup::Run => {}
    }
    // Already running, perhaps behind its tray icon: that one shows its
    // window, unless it is on its way out.
    if !instance::acquire() && !instance::show_or_take_over(std::time::Duration::from_secs(8)) {
        return;
    }
    setup::clean_up();
    log::start();
    let how = if setup::is_installed_copy() { "installed" } else { "not installed" };
    note!("AZP Launcher {} started ({})", version::CURRENT, how);
    if let Some(why) = setup::entry_failure() {
        note!("{}", why);
    }
    if let Some(why) = instance::trouble() {
        note!("{}", why);
    }
    if let Err(e) = ui::run() {
        note!("could not start: {:#}", e);
        setup::message_box(&t!("启动器无法打开：{}", format!("{:#}", e)));
    }
    note!("closed");
}

/// A release build has no console of its own; its commands write to the one
/// they were started from, or to where their output was sent.
fn attach_console() {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{AttachConsole, GetStdHandle, SetConsoleOutputCP, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE};
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
        SetConsoleOutputCP(65001);
    }
}
