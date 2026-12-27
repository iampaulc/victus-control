#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use victus_control::cli::{handle_cli, has_minimized_flag, parse_initial_tab};
use victus_control::config::AppConfig;
use windows::core::{w, PCWSTR};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

fn show_fatal_error(msg: &str) {
    let text: Vec<u16> = OsStr::new(msg)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = MessageBoxW(None, PCWSTR(text.as_ptr()), w!("VictusControl"), MB_OK | MB_ICONERROR);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = handle_cli(&args) {
        std::process::exit(code);
    }

    let cfg = AppConfig::load();
    let start_minimized = has_minimized_flag(&args) || cfg.start_minimized;
    let initial_tab = parse_initial_tab(&args);

    if let Err(err) = victus_control::ui::run(start_minimized, initial_tab) {
        if cfg!(debug_assertions) {
            eprintln!("VictusControl UI error: {err}");
        } else {
            show_fatal_error(&format!("VictusControl failed to start:\n\n{err}"));
        }
        std::process::exit(1);
    }
}
