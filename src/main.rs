#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod access;
mod api;
mod cli;
mod engine;
mod fsx;
mod game;
mod index;
mod instance;
mod log;
mod official;
mod reg;
mod settings;
mod task;
mod trust;
mod util;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| cli::is_command(a)) {
        attach_console();
        if let Err(e) = cli::run(&args) {
            eprintln!("错误：{:#}", e);
            std::process::exit(1);
        }
    }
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
