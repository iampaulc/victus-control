use crate::autostart::{is_autostart_enabled, set_autostart};
use crate::config::{config_path, AppConfig};
use crate::display::{current_refresh_hz, set_refresh_hz, supported_refresh_hz};
use crate::gpu_wake::{inspect_gpu_processes, GpuWakeReport};
use crate::hardware::{detect_hardware, HardwareInfo};
use crate::hp_wmi::{is_elevated, probe_wmi_report, HpWmiClient, HpWmiStatus, ThermalPolicy};
use crate::i18n::{strings, Lang};
use crate::omen_key::OmenKeyAction;
use crate::power::{apply_mode, mode_label, read_power_state, PowerMode};
use crate::profiles::{normalize_exe_name, sanitize_profiles, AppProfile};
use crate::ryzen::{detect_ryzenadj, preset_mw};
use crate::telemetry::{GpuState, TelemetrySampler};
use crate::update::check_latest_release;
use serde::Serialize;
use std::io::{self, Write};
use windows::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitialTab {
    Control,
    Fans,
    System,
}

#[derive(Serialize)]
struct StatusReport {
    version: &'static str,
    elevated: bool,
    power: crate::power::PowerState,
    refresh_hz: Option<u32>,
    supported_refresh_hz: Vec<u32>,
    autostart: bool,
    config_path: String,
    telemetry: crate::telemetry::TelemetrySnapshot,
}

#[derive(Serialize)]
struct InfoReport {
    version: &'static str,
    elevated: bool,
    hardware: HardwareInfo,
    refresh_hz: Option<u32>,
    supported_refresh_hz: Vec<u32>,
}

#[derive(Serialize)]
struct FanStatusReport {
    elevated: bool,
    wmi_status: HpWmiStatus,
    fan_cpu_rpm: Option<u16>,
    fan_gpu_rpm: Option<u16>,
    cpu_temp_c: Option<f32>,
    curve_enabled: bool,
    max_safe_fan_pct: u8,
}

#[derive(Serialize)]
struct RyzenStatusReport {
    installed: bool,
    path: Option<String>,
    enabled: bool,
    elevated: bool,
    presets_mw: RyzenPresets,
}

#[derive(Serialize)]
struct RyzenPresets {
    quiet: (u32, u32, u32),
    balanced: (u32, u32, u32),
    perf: (u32, u32, u32),
}

fn out_line(s: &str) {
    let mut stdout = io::stdout();
    let _ = writeln!(stdout, "{s}");
    let _ = stdout.flush();
}

fn err_line(s: &str) {
    let mut stderr = io::stderr();
    let _ = writeln!(stderr, "{s}");
    let _ = stderr.flush();
}

fn attach_parent_console_if_needed() {
    unsafe {
        let out_ok = GetStdHandle(STD_OUTPUT_HANDLE)
            .map(|h| !h.is_invalid() && !h.0.is_null())
            .unwrap_or(false);
        let err_ok = GetStdHandle(STD_ERROR_HANDLE)
            .map(|h| !h.is_invalid() && !h.0.is_null())
            .unwrap_or(false);
        if out_ok && err_ok {
            return;
        }
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn print_help() {
    out_line(&format!(
        "VictusControl v{} — Universal safe power & fan utility for HP Victus/Omen",
        env!("CARGO_PKG_VERSION")
    ));
    out_line("Usage:");
    out_line("  VictusControl.exe                                 Launch GUI");
    out_line("  VictusControl.exe --minimized                     Start minimized to tray");
    out_line("  VictusControl.exe --tab <control|fans|system>     Open specific tab");
    out_line("  VictusControl.exe --mode <quiet|balanced|perf>    Switch power profile");
    out_line("  VictusControl.exe --refresh <hz>                  Switch display refresh rate");
    out_line("  VictusControl.exe --omen-key <off|toggle|mode|hz> Configure OMEN key action");
    out_line("  VictusControl.exe --probe-wmi [--json]            Read-only HP WMI diagnostic");
    out_line("  VictusControl.exe --profile list [--json]         List per-app power profiles");
    out_line("  VictusControl.exe --profile add <name> <exe> <mode> [hz]");
    out_line("  VictusControl.exe --profile remove <exe>          Remove a per-app profile");
    out_line("  VictusControl.exe --profile clear                 Clear all per-app profiles");
    out_line("  VictusControl.exe --gpu-procs [--json]            Show processes waking dGPU");
    out_line("  VictusControl.exe --ryzen-status [--json]         Show optional RyzenAdj status");
    out_line("  VictusControl.exe --fan-status [--json]           Show HP WMI fan/temp status");
    out_line("  VictusControl.exe --fan-policy <cool|auto|perf>   Set BIOS thermal policy (Admin)");
    out_line("  VictusControl.exe --fan-curve <on|off>            Enable/disable custom fan curve");
    out_line("  VictusControl.exe --status [--json]               Show state & telemetry");
    out_line("  VictusControl.exe --info [--json]                 Show detected hardware");
    out_line("  VictusControl.exe --autostart <on|off>            Toggle startup Run key");
    out_line("  VictusControl.exe --lang <auto|fr|en>             Set UI language");
    out_line("  VictusControl.exe --check-update [--json]         Check GitHub latest release");
    out_line("  VictusControl.exe --version                       Print version");
    out_line("  VictusControl.exe --help                          Show this help");
}

/// Splits `--flag=value` into `["--flag", "value"]` for uniform CLI parsing.
fn normalize_args(raw: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(raw.len());
    for arg in raw {
        if arg.starts_with("--") {
            if let Some((k, v)) = arg.split_once('=') {
                out.push(k.to_string());
                out.push(v.to_string());
                continue;
            }
        }
        out.push(arg.clone());
    }
    out
}

pub fn has_minimized_flag(args: &[String]) -> bool {
    args.iter().any(|a| a == "--minimized" || a == "-m")
}

pub fn has_wait_mutex_flag(args: &[String]) -> bool {
    args.iter().any(|a| a == "--wait-mutex")
}

pub fn parse_initial_tab(args: &[String]) -> InitialTab {
    let norm = normalize_args(args);
    if let Some(pos) = norm.iter().position(|a| a == "--tab") {
        if let Some(val) = norm.get(pos + 1) {
            return match val.trim().to_ascii_lowercase().as_str() {
                "fans" | "fan" | "ventilateurs" => InitialTab::Fans,
                "system" | "systeme" | "sys" => InitialTab::System,
                _ => InitialTab::Control,
            };
        }
    }
    InitialTab::Control
}

fn is_gui_only_flag(a: &str) -> bool {
    matches!(a, "--minimized" | "-m" | "--tab" | "--wait-mutex")
}

pub fn handle_cli(raw_args: &[String]) -> Option<i32> {
    if raw_args.is_empty() {
        return None;
    }
    let args = normalize_args(raw_args);

    let has_action_flag = args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--mode"
                | "--status"
                | "--info"
                | "--refresh"
                | "--omen-key"
                | "--probe-wmi"
                | "--profile"
                | "--gpu-procs"
                | "--ryzen-status"
                | "--autostart"
                | "--lang"
                | "--fan-status"
                | "--fan-policy"
                | "--fan-curve"
                | "--check-update"
                | "--version"
                | "-V"
                | "--help"
                | "-h"
                | "--json"
        )
    });

    if !has_action_flag {
        // Check for unrecognized `--unknown` flag rather than silently launching GUI.
        let mut i = 0;
        while i < args.len() {
            let a = &args[i];
            if a == "--tab" {
                i += 2;
                continue;
            }
            if !is_gui_only_flag(a) && a.starts_with('-') {
                attach_parent_console_if_needed();
                err_line(&format!("Unknown option '{a}'. Run with --help for usage."));
                return Some(2);
            }
            i += 1;
        }
        return None;
    }

    attach_parent_console_if_needed();
    let wants_json = args.iter().any(|a| a == "--json");

    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Some(0);
    }

    if args.iter().any(|a| a == "--version" || a == "-V") {
        out_line(&format!("VictusControl {}", env!("CARGO_PKG_VERSION")));
        return Some(0);
    }

    if args.iter().any(|a| a == "--probe-wmi") {
        let report = probe_wmi_report();
        if wants_json {
            out_line(&serde_json::to_string_pretty(&report).unwrap_or_else(|e| {
                serde_json::json!({ "error": e.to_string() }).to_string()
            }));
        } else {
            out_line(&format!(
                "VictusControl v{} — Read-Only HP WMI Probe",
                report.version
            ));
            out_line(&format!("Elevated        : {}", report.elevated));
            out_line(&format!(
                "Model           : {} ({})",
                report.model, report.manufacturer
            ));
            out_line(&format!(
                "Board / BIOS    : {} / {}",
                report.board_id, report.bios_version
            ));
            out_line(&format!("CPU             : {}", report.cpu_name));
            out_line(&format!("WMI status      : {:?}", report.wmi_status));
            out_line(&format!("HP_BIOSEvent    : {}", report.hp_bios_event_schema));
            out_line(&format!(
                "0x2F table      : {} entries (max {:?} RPM)",
                report.fan_table_entries, report.fan_max_rpms
            ));
            for c in [
                &report.cmd_0x10_fan_count,
                &report.cmd_0x21_gpu_thermal,
                &report.cmd_0x23_secondary_temp,
                &report.cmd_0x28_design_data,
                &report.cmd_0x2c_fan_mode,
                &report.cmd_0x2d_victus_s_rpm,
                &report.cmd_0x2f_fan_table,
                &report.cmd_0x11_legacy_fan,
            ] {
                out_line(&format!(
                    "Cmd {:<12}: ok={} rc={:?} hex={} err={}",
                    c.command,
                    c.ok,
                    c.return_code,
                    c.raw_hex.as_deref().unwrap_or("—"),
                    c.error.as_deref().unwrap_or("—")
                ));
            }
            out_line(&format!(
                "ACPI temp       : {} {}",
                report
                    .acpi_temp_c
                    .map(|v| format!("{v:.1} °C"))
                    .unwrap_or_else(|| "—".into()),
                report.acpi_temp_error.as_deref().unwrap_or("")
            ));
        }
        return Some(0);
    }

    if let Some(pos) = args.iter().position(|a| a == "--profile") {
        let sub = args
            .get(pos + 1)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let mut cfg = AppConfig::load();
        match sub.as_str() {
            "list" => {
                if wants_json {
                    out_line(&serde_json::to_string_pretty(&cfg.profiles).unwrap_or_else(|e| {
                        serde_json::json!({ "error": e.to_string() }).to_string()
                    }));
                } else if cfg.profiles.is_empty() {
                    out_line("No app profiles configured.");
                } else {
                    for p in &cfg.profiles {
                        let hz = p
                            .refresh_hz
                            .map(|h| format!(" @ {h} Hz"))
                            .unwrap_or_default();
                        out_line(&format!("  {:<20} {:<24} {}{hz}", p.name, p.exe, p.mode.as_id()));
                    }
                }
                return Some(0);
            }
            "add" => {
                let (Some(name), Some(raw_exe), Some(raw_mode)) =
                    (args.get(pos + 2), args.get(pos + 3), args.get(pos + 4))
                else {
                    err_line("Usage: --profile add <name> <exe> <quiet|balanced|perf> [hz]");
                    return Some(2);
                };
                let Some(exe) = normalize_exe_name(raw_exe) else {
                    err_line(&format!("Invalid executable name '{raw_exe}'"));
                    return Some(2);
                };
                let Some(mode) = PowerMode::from_str_loose(raw_mode) else {
                    err_line(&format!(
                        "Unknown mode '{raw_mode}' (expected: quiet, balanced, perf)"
                    ));
                    return Some(2);
                };
                let refresh_hz = match args.get(pos + 5).filter(|s| !s.starts_with('-')) {
                    Some(raw_hz) => match raw_hz.parse::<u32>() {
                        Ok(hz) if (48..=480).contains(&hz) => Some(hz),
                        _ => {
                            err_line(&format!("Invalid refresh rate '{raw_hz}'"));
                            return Some(2);
                        }
                    },
                    None => None,
                };
                cfg.profiles.retain(|p| p.exe != exe);
                cfg.profiles.push(AppProfile {
                    name: name.trim().to_string(),
                    exe: exe.clone(),
                    mode,
                    refresh_hz,
                });
                cfg.profiles = sanitize_profiles(&cfg.profiles);
                if let Err(e) = cfg.save() {
                    err_line(&e);
                    return Some(1);
                }
                out_line(&format!("Profile saved: {exe} -> {}", mode.as_id()));
                return Some(0);
            }
            "remove" | "rm" | "del" => {
                let Some(raw_exe) = args.get(pos + 2) else {
                    err_line("Usage: --profile remove <exe>");
                    return Some(2);
                };
                let Some(exe) = normalize_exe_name(raw_exe) else {
                    err_line(&format!("Invalid executable name '{raw_exe}'"));
                    return Some(2);
                };
                let before = cfg.profiles.len();
                cfg.profiles.retain(|p| p.exe != exe);
                if cfg.profiles.len() == before {
                    err_line(&format!("Profile not found: {exe}"));
                    return Some(1);
                }
                if let Err(e) = cfg.save() {
                    err_line(&e);
                    return Some(1);
                }
                out_line(&format!("Profile removed: {exe}"));
                return Some(0);
            }
            "clear" => {
                cfg.profiles.clear();
                if let Err(e) = cfg.save() {
                    err_line(&e);
                    return Some(1);
                }
                out_line("All profiles cleared.");
                return Some(0);
            }
            _ => {
                err_line("Usage: --profile list | add <name> <exe> <mode> [hz] | remove <exe> | clear");
                return Some(2);
            }
        }
    }

    if args.iter().any(|a| a == "--gpu-procs") {
        let report = inspect_gpu_processes();
        if wants_json {
            out_line(&serde_json::to_string_pretty(&report).unwrap_or_else(|e| {
                serde_json::json!({ "error": e.to_string() }).to_string()
            }));
        } else {
            match report {
                GpuWakeReport::SleepingD3 => out_line("GPU: Sleeping (D3) — 0 active processes"),
                GpuWakeReport::Unavailable => out_line("GPU: Unavailable"),
                GpuWakeReport::Active { processes } => {
                    if processes.is_empty() {
                        out_line("GPU: Active (D0) — no reported processes");
                    } else {
                        for p in processes {
                            let mem = p
                                .mem_mb
                                .map(|m| format!("{m} MiB"))
                                .unwrap_or_else(|| "—".into());
                            out_line(&format!("  PID {:<6} {:<30} {mem}", p.pid, p.name));
                        }
                    }
                }
            }
        }
        return Some(0);
    }

    if args.iter().any(|a| a == "--ryzen-status") {
        let cfg = AppConfig::load();
        let path = detect_ryzenadj();
        let report = RyzenStatusReport {
            installed: path.is_some(),
            path: path.map(|p| p.display().to_string()),
            enabled: cfg.ryzen_limits_enabled,
            elevated: is_elevated(),
            presets_mw: RyzenPresets {
                quiet: preset_mw(PowerMode::Silence),
                balanced: preset_mw(PowerMode::Balanced),
                perf: preset_mw(PowerMode::PerfMax),
            },
        };
        if wants_json {
            out_line(&serde_json::to_string_pretty(&report).unwrap_or_else(|e| {
                serde_json::json!({ "error": e.to_string() }).to_string()
            }));
        } else {
            out_line(&format!("RyzenAdj installed : {}", report.installed));
            out_line(&format!(
                "Path               : {}",
                report.path.as_deref().unwrap_or("—")
            ));
            out_line(&format!("Enabled in config  : {}", report.enabled));
            out_line(&format!("Elevated           : {}", report.elevated));
            out_line(&format!(
                "Presets (mW)       : quiet={:?} balanced={:?} perf={:?}",
                report.presets_mw.quiet, report.presets_mw.balanced, report.presets_mw.perf
            ));
        }
        return Some(0);
    }

    if let Some(pos) = args.iter().position(|a| a == "--omen-key") {
        let Some(raw) = args.get(pos + 1) else {
            err_line("Usage: --omen-key off | toggle | mode | hz");
            return Some(2);
        };
        let Some(action) = OmenKeyAction::from_str_loose(raw) else {
            err_line(&format!(
                "Invalid OMEN key action '{raw}' (expected: off, toggle, mode, hz)"
            ));
            return Some(2);
        };
        let mut cfg = AppConfig::load();
        cfg.omen_key_action = action;
        if let Err(e) = cfg.save() {
            err_line(&e);
            return Some(1);
        }
        out_line(&format!("OMEN key action: {}", action.as_id()));
        return Some(0);
    }

    if args.iter().any(|a| a == "--check-update") {
        match check_latest_release() {
            Ok(info) => {
                if wants_json {
                    out_line(&serde_json::to_string_pretty(&info).unwrap_or_else(|e| {
                        serde_json::json!({ "error": e.to_string() }).to_string()
                    }));
                } else if info.has_update {
                    out_line(&format!(
                        "Update available: v{} -> v{} ({})",
                        info.current_version, info.latest_version, info.release_url
                    ));
                } else {
                    out_line(&format!("Up to date (v{})", info.current_version));
                }
                return Some(0);
            }
            Err(e) => {
                err_line(&format!("Update check failed: {e}"));
                return Some(1);
            }
        }
    }

    if args.iter().any(|a| a == "--fan-status") {
        let cfg = AppConfig::load();
        let wmi = HpWmiClient::probe();
        let (fan_cpu_rpm, fan_gpu_rpm) = wmi.read_fan_rpms();
        let cpu_temp_c = wmi.read_cpu_temp_wmi();
        let status = wmi.status();
        let report = FanStatusReport {
            elevated: is_elevated(),
            wmi_status: status,
            fan_cpu_rpm,
            fan_gpu_rpm,
            cpu_temp_c,
            curve_enabled: cfg.fan_curve.enabled,
            max_safe_fan_pct: crate::fan_curve::MAX_SAFE_FAN_PCT,
        };
        if wants_json {
            out_line(&serde_json::to_string_pretty(&report).unwrap_or_else(|e| {
                serde_json::json!({ "error": e.to_string() }).to_string()
            }));
        } else {
            out_line(&format!("Elevated        : {}", report.elevated));
            out_line(&format!("HP WMI status   : {:?}", report.wmi_status));
            out_line(&format!(
                "Fan CPU / GPU   : {} / {} RPM",
                fan_cpu_rpm.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                fan_gpu_rpm.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
            ));
            out_line(&format!(
                "CPU temp (WMI)  : {} °C",
                cpu_temp_c
                    .map(|v| format!("{v:.1}"))
                    .unwrap_or_else(|| "—".into())
            ));
            out_line(&format!(
                "Custom curve    : {} (hard cap {}%)",
                if report.curve_enabled { "on" } else { "off" },
                report.max_safe_fan_pct
            ));
        }
        return Some(0);
    }

    if let Some(pos) = args.iter().position(|a| a == "--fan-policy") {
        let Some(raw) = args.get(pos + 1) else {
            err_line("Usage: --fan-policy cool | auto | perf");
            return Some(2);
        };
        let Some(policy) = ThermalPolicy::from_str_loose(raw) else {
            err_line(&format!(
                "Invalid fan policy '{raw}' (expected: cool, auto, perf)"
            ));
            return Some(2);
        };
        let wmi = HpWmiClient::probe();
        match wmi.set_thermal_policy(policy) {
            Ok(()) => {
                out_line(&format!("Thermal policy: {policy:?}"));
                return Some(0);
            }
            Err(e) => {
                err_line(&e);
                return Some(1);
            }
        }
    }

    if let Some(pos) = args.iter().position(|a| a == "--fan-curve") {
        let Some(raw) = args.get(pos + 1) else {
            err_line("Usage: --fan-curve on | off");
            return Some(2);
        };
        let enabled = match raw.to_ascii_lowercase().as_str() {
            "on" | "true" | "1" | "oui" => true,
            "off" | "false" | "0" | "non" => false,
            _ => {
                err_line(&format!("Invalid value '{raw}' (expected: on | off)"));
                return Some(2);
            }
        };
        let mut cfg = AppConfig::load();
        cfg.fan_curve.enabled = enabled;
        if let Err(e) = cfg.save() {
            err_line(&e);
            return Some(1);
        }
        out_line(&format!("Fan curve: {}", if enabled { "on" } else { "off" }));
        return Some(0);
    }

    if let Some(pos) = args.iter().position(|a| a == "--lang") {
        let Some(raw) = args.get(pos + 1) else {
            err_line("Usage: --lang auto | fr | en");
            return Some(2);
        };
        let normalized = raw.trim().to_ascii_lowercase();
        if !matches!(normalized.as_str(), "auto" | "fr" | "en") {
            err_line(&format!(
                "Invalid language '{raw}' (expected: auto, fr, en)"
            ));
            return Some(2);
        }
        let mut cfg = AppConfig::load();
        cfg.language = normalized.clone();
        if let Err(e) = cfg.save() {
            err_line(&e);
            return Some(1);
        }
        out_line(&format!("Language: {normalized}"));
        return Some(0);
    }

    if let Some(pos) = args.iter().position(|a| a == "--refresh") {
        let Some(raw) = args.get(pos + 1) else {
            err_line("Usage: --refresh <hz>");
            return Some(2);
        };
        let Ok(hz) = raw.parse::<u32>() else {
            err_line(&format!("Invalid refresh rate '{raw}'"));
            return Some(2);
        };
        match set_refresh_hz(hz) {
            Ok(()) => {
                out_line(&format!("Refresh rate: {hz} Hz"));
                return Some(0);
            }
            Err(e) => {
                err_line(&e);
                return Some(1);
            }
        }
    }

    if let Some(pos) = args.iter().position(|a| a == "--mode") {
        let Some(raw) = args.get(pos + 1) else {
            err_line("Usage: --mode quiet | balanced | perf");
            return Some(2);
        };
        let Some(mode) = PowerMode::from_str_loose(raw) else {
            err_line(&format!(
                "Unknown mode '{raw}' (expected: quiet, balanced, perf)"
            ));
            return Some(2);
        };
        match apply_mode(mode) {
            Ok(msg) => {
                if wants_json {
                    match read_power_state() {
                        Ok(state) => out_line(
                            &serde_json::to_string_pretty(&state).unwrap_or_else(|e| {
                                serde_json::json!({ "ok": true, "message": msg, "warn": e.to_string() }).to_string()
                            }),
                        ),
                        Err(e) => out_line(
                            &serde_json::json!({ "ok": true, "message": msg, "warn": e }).to_string(),
                        ),
                    }
                } else {
                    out_line(&msg);
                }
                return Some(0);
            }
            Err(e) => {
                err_line(&e);
                return Some(1);
            }
        }
    }

    if let Some(pos) = args.iter().position(|a| a == "--autostart") {
        let Some(raw) = args.get(pos + 1) else {
            err_line("Usage: --autostart on | off");
            return Some(2);
        };
        let enabled = match raw.to_ascii_lowercase().as_str() {
            "on" | "true" | "1" | "oui" => true,
            "off" | "false" | "0" | "non" => false,
            _ => {
                err_line(&format!("Invalid value '{raw}' (expected: on | off)"));
                return Some(2);
            }
        };
        match set_autostart(enabled) {
            Ok(()) => {
                let s = strings(Lang::resolve(&AppConfig::load().language));
                out_line(&format!(
                    "Autostart: {}",
                    if enabled {
                        s.msg_autostart_on
                    } else {
                        s.msg_autostart_off
                    }
                ));
                return Some(0);
            }
            Err(e) => {
                err_line(&e);
                return Some(1);
            }
        }
    }

    if args.iter().any(|a| a == "--info") {
        let hardware = detect_hardware();
        let refresh_hz = current_refresh_hz();
        let supported = supported_refresh_hz();
        let elevated = is_elevated();
        if wants_json {
            let report = InfoReport {
                version: env!("CARGO_PKG_VERSION"),
                elevated,
                hardware,
                refresh_hz,
                supported_refresh_hz: supported,
            };
            out_line(&serde_json::to_string_pretty(&report).unwrap_or_else(|e| {
                serde_json::json!({ "error": e.to_string() }).to_string()
            }));
        } else {
            out_line(&format!("VictusControl v{}", env!("CARGO_PKG_VERSION")));
            out_line(&format!("Elevated  : {elevated}"));
            out_line(&format!(
                "Model     : {} ({})",
                hardware.model, hardware.manufacturer
            ));
            out_line(&format!("Board     : {}", hardware.board_id));
            out_line(&format!(
                "BIOS      : {} ({})",
                hardware.bios_version, hardware.bios_date
            ));
            out_line(&format!("CPU       : {}", hardware.cpu_name));
            out_line(&format!(
                "dGPU      : {}",
                hardware.gpu_name.as_deref().unwrap_or("—")
            ));
            out_line(&format!(
                "iGPU      : {}",
                hardware.igpu_name.as_deref().unwrap_or("—")
            ));
            out_line(&format!("RAM       : {:.1} GiB", hardware.ram_total_gb));
            out_line(&format!(
                "Refresh   : {} Hz (supported: {supported:?})",
                refresh_hz.map(|v| v.to_string()).unwrap_or_else(|| "—".into())
            ));
            out_line(&format!(
                "NVIDIA ID : {}",
                hardware.nvidia_pci_instance.as_deref().unwrap_or("—")
            ));
        }
        return Some(0);
    }

    if args.iter().any(|a| a == "--status") {
        let power = match read_power_state() {
            Ok(p) => p,
            Err(e) => {
                err_line(&e);
                return Some(1);
            }
        };
        let mut sampler = TelemetrySampler::new();
        std::thread::sleep(std::time::Duration::from_millis(180));
        let telemetry = sampler.sample();
        let autostart = is_autostart_enabled();
        let cfg = AppConfig::load();
        let lang = Lang::resolve(&cfg.language);
        let cfg_path = config_path().display().to_string();
        let refresh_hz = current_refresh_hz();
        let supported = supported_refresh_hz();
        let elevated = is_elevated();

        if wants_json {
            let report = StatusReport {
                version: env!("CARGO_PKG_VERSION"),
                elevated,
                power,
                refresh_hz,
                supported_refresh_hz: supported,
                autostart,
                config_path: cfg_path,
                telemetry,
            };
            out_line(&serde_json::to_string_pretty(&report).unwrap_or_else(|e| {
                serde_json::json!({ "error": e.to_string() }).to_string()
            }));
        } else {
            let s = strings(lang);
            let boost_ac = power
                .ac_boost_mode
                .map(|v| v.to_string())
                .unwrap_or_else(|| "—".into());
            let boost_dc = power
                .dc_boost_mode
                .map(|v| v.to_string())
                .unwrap_or_else(|| "—".into());
            out_line(&format!(
                "Mode            : {} ({})",
                mode_label(power.detected_mode, lang),
                power.detected_mode.as_id()
            ));
            out_line(&format!("Scheme GUID     : {}", power.active_scheme_guid));
            if let Some(ov) = power.active_overlay_guid.as_deref() {
                out_line(&format!("Overlay GUID    : {ov}"));
            }
            out_line(&format!("Elevated        : {elevated}"));
            out_line(&format!(
                "CPU max AC/DC   : {} % / {} %",
                power.ac_max_cpu_pct, power.dc_max_cpu_pct
            ));
            out_line(&format!("Boost AC/DC     : {boost_ac} / {boost_dc}"));
            out_line(&format!(
                "Refresh         : {} Hz",
                refresh_hz.map(|v| v.to_string()).unwrap_or_else(|| "—".into())
            ));
            out_line(&format!(
                "Autostart       : {}",
                if autostart {
                    s.msg_autostart_on
                } else {
                    s.msg_autostart_off
                }
            ));
            out_line(&format!("Config          : {cfg_path}"));
            out_line(&format!(
                "CPU             : {} % | {} MHz | {} °C",
                telemetry
                    .cpu_pct
                    .map(|v| format!("{v:.1}"))
                    .unwrap_or_else(|| "—".into()),
                telemetry
                    .cpu_mhz
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "—".into()),
                telemetry
                    .cpu_temp_c
                    .map(|v| format!("{v:.0}"))
                    .unwrap_or_else(|| "—".into()),
            ));
            out_line(&format!(
                "Fans CPU / GPU  : {} / {} RPM",
                telemetry
                    .fan_cpu_rpm
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "—".into()),
                telemetry
                    .fan_gpu_rpm
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "—".into()),
            ));
            out_line(&format!(
                "RAM             : {:.1} / {:.1} GiB",
                telemetry.ram_used_gb, telemetry.ram_total_gb
            ));
            match telemetry.gpu_state {
                GpuState::SleepingD3 => out_line(&format!("GPU             : {}", s.gpu_sleeping_d3)),
                GpuState::Active {
                    temp_c,
                    power_w,
                    util_pct,
                    mem_used_mb,
                    mem_total_mb,
                } => out_line(&format!(
                    "GPU             : {} °C | {} W | {} % | {}/{} MiB",
                    temp_c
                        .map(|v| format!("{v:.0}"))
                        .unwrap_or_else(|| "—".into()),
                    power_w
                        .map(|v| format!("{v:.1}"))
                        .unwrap_or_else(|| "—".into()),
                    util_pct
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "—".into()),
                    mem_used_mb
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "—".into()),
                    mem_total_mb
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "—".into()),
                )),
                GpuState::Unavailable => out_line(&format!("GPU             : {}", s.gpu_unavailable)),
            }
            out_line(&format!("Safety          : {}", s.msg_safety_note));
        }
        return Some(0);
    }

    // Standalone `--json` with no action flag is invalid.
    err_line("Flag --json requires an action flag (e.g. --status, --info, --probe-wmi).");
    Some(2)
}
