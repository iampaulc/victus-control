#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use victus_control::cli::{handle_cli, has_minimized_flag, parse_initial_tab};
use victus_control::config::AppConfig;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = handle_cli(&args) {
        std::process::exit(code);
    }

    let cfg = AppConfig::load();
    let start_minimized = has_minimized_flag(&args) || cfg.start_minimized;
    let initial_tab = parse_initial_tab(&args);

    if let Err(err) = victus_control::ui::run(start_minimized, initial_tab) {
        eprintln!("VictusControl UI error: {err}");
        std::process::exit(1);
    }
}
