use crate::autostart::{is_autostart_enabled, set_autostart};
use crate::config::{config_path, AppConfig};
use crate::display::{current_refresh_hz, set_refresh_hz, supported_refresh_hz};
use crate::gpu_wake::{inspect_gpu_processes, GpuWakeReport};
use crate::hardware::{detect_hardware, HardwareInfo};
use crate::hp_wmi::{is_elevated, probe_wmi_report, HpWmiClient, HpWmiStatus, ThermalPolicy};
use crate::i18n::{strings, Lang};
use crate::omen_key::OmenKeyAction;
use crate::power::{apply_mode, mode_label, read_power_state, PowerMode};
use crate::ryzen::{detect_ryzenadj, preset_mw};
use crate::telemetry::{GpuState, TelemetrySampler};
use crate::update::check_latest_release;
use serde::Serialize;
use std::io::Write;
use windows::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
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

fn attach_parent_console_if_needed() {
    unsafe {
        if let Ok(h) = GetStdHandle(STD_OUTPUT_HANDLE) {
            if !h.is_invalid() && !h.0.is_null() {
                return;
            }
        }
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn print_help() {
    println!(
        "VictusControl v{} — Universal safe power & fan utility for HP Victus/Omen",
        env!("CARGO_PKG_VERSION")
    );
    println!("Usage:");
    println!("  VictusControl.exe                                 Launch GUI");
    println!("  VictusControl.exe --minimized                     Start minimized to tray");
    println!("  VictusControl.exe --tab <control|fans|system>     Open specific tab");
    println!("  VictusControl.exe --mode <quiet|balanced|perf>    Switch power profile");
    println!("  VictusControl.exe --refresh <hz>                  Switch display refresh rate");
    println!("  VictusControl.exe --omen-key <off|toggle|mode|hz> Configure OMEN key action");
    println!("  VictusControl.exe --probe-wmi [--json]            Read-only HP WMI diagnostic");
    println!("  VictusControl.exe --gpu-procs [--json]            Show processes waking dGPU");
    println!("  VictusControl.exe --ryzen-status [--json]         Show optional RyzenAdj status");
    println!("  VictusControl.exe --fan-status [--json]           Show HP WMI fan/temp status");
    println!("  VictusControl.exe --fan-policy <cool|auto|perf>   Set BIOS thermal policy (Admin)");
    println!("  VictusControl.exe --fan-curve <on|off>            Enable/disable custom fan curve");
    println!("  VictusControl.exe --status [--json]               Show state & telemetry");
    println!("  VictusControl.exe --info [--json]                 Show detected hardware");
    println!("  VictusControl.exe --autostart <on|off>            Toggle startup Run key");
    println!("  VictusControl.exe --lang <auto|fr|en>             Set UI language");
    println!("  VictusControl.exe --check-update [--json]         Check GitHub latest release");
    println!("  VictusControl.exe --version                       Print version");
    println!("  VictusControl.exe --help                          Show this help");
}

pub fn has_minimized_flag(args: &[String]) -> bool {
    args.iter().any(|a| a == "--minimized" || a == "-m")
}

pub fn parse_initial_tab(args: &[String]) -> InitialTab {
    if let Some(pos) = args.iter().position(|a| a == "--tab") {
        if let Some(val) = args.get(pos + 1) {
            return match val.trim().to_ascii_lowercase().as_str() {
                "fans" | "fan" | "ventilateurs" => InitialTab::Fans,
                "system" | "systeme" | "sys" => InitialTab::System,
                _ => InitialTab::Control,
            };
        }
    }
    InitialTab::Control
}

pub fn handle_cli(args: &[String]) -> Option<i32> {
    if args.is_empty() {
        return None;
    }

    let wants_cli = args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--mode"
                | "--status"
                | "--info"
                | "--refresh"
                | "--omen-key"
                | "--probe-wmi"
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
    if !wants_cli {
        return None;
    }

    attach_parent_console_if_needed();
    let wants_json = args.iter().any(|a| a == "--json");

    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        let _ = std::io::stdout().flush();
        return Some(0);
    }

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("VictusControl {}", env!("CARGO_PKG_VERSION"));
        let _ = std::io::stdout().flush();
        return Some(0);
    }

    if args.iter().any(|a| a == "--probe-wmi") {
        let report = probe_wmi_report();
        if wants_json {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
        } else {
            println!("VictusControl v{} — Read-Only HP WMI Probe", report.version);
            println!("Elevated        : {}", report.elevated);
            println!("Model           : {} ({})", report.model, report.manufacturer);
            println!("Board / BIOS    : {} / {}", report.board_id, report.bios_version);
            println!("CPU             : {}", report.cpu_name);
            println!("WMI status      : {:?}", report.wmi_status);
            println!("HP_BIOSEvent    : {}", report.hp_bios_event_schema);
            for c in [
                &report.cmd_0x2d_victus_s_rpm,
                &report.cmd_0x2f_fan_table,
                &report.cmd_0x11_legacy_fan,
            ] {
                println!(
                    "Cmd {:<12}: ok={} rc={:?} hex={} err={}",
                    c.command,
                    c.ok,
                    c.return_code,
                    c.raw_hex.as_deref().unwrap_or("—"),
                    c.error.as_deref().unwrap_or("—")
                );
            }
            println!(
                "ACPI temp       : {} {}",
                report
                    .acpi_temp_c
                    .map(|v| format!("{v:.1} °C"))
                    .unwrap_or_else(|| "—".into()),
                report.acpi_temp_error.as_deref().unwrap_or("")
            );
        }
        let _ = std::io::stdout().flush();
        return Some(0);
    }

    if args.iter().any(|a| a == "--gpu-procs") {
        let report = inspect_gpu_processes();
        if wants_json {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
        } else {
            match report {
                GpuWakeReport::SleepingD3 => println!("GPU: Sleeping (D3) — 0 active processes"),
                GpuWakeReport::Unavailable => println!("GPU: Unavailable"),
                GpuWakeReport::Active { processes } => {
                    if processes.is_empty() {
                        println!("GPU: Active (D0) — no reported processes");
                    } else {
                        for p in processes {
                            let mem = p
                                .mem_mb
                                .map(|m| format!("{m} MiB"))
                                .unwrap_or_else(|| "—".into());
                            println!("  PID {:<6} {:<30} {mem}", p.pid, p.name);
                        }
                    }
                }
            }
        }
        let _ = std::io::stdout().flush();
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
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
        } else {
            println!("RyzenAdj installed : {}", report.installed);
            println!("Path               : {}", report.path.as_deref().unwrap_or("—"));
            println!("Enabled in config  : {}", report.enabled);
            println!("Elevated           : {}", report.elevated);
            println!("Presets (mW)       : quiet={:?} balanced={:?} perf={:?}",
                report.presets_mw.quiet, report.presets_mw.balanced, report.presets_mw.perf);
        }
        let _ = std::io::stdout().flush();
        return Some(0);
    }

    if let Some(pos) = args.iter().position(|a| a == "--omen-key") {
        let Some(raw) = args.get(pos + 1) else {
            eprintln!("Usage: --omen-key off | toggle | mode | hz");
            return Some(2);
        };
        let Some(action) = OmenKeyAction::from_str_loose(raw) else {
            eprintln!("Invalid OMEN key action '{raw}' (expected: off, toggle, mode, hz)");
            return Some(2);
        };
        let mut cfg = AppConfig::load();
        cfg.omen_key_action = action;
        if let Err(e) = cfg.save() {
            eprintln!("{e}");
            return Some(1);
        }
        println!("OMEN key action: {}", action.as_id());
        let _ = std::io::stdout().flush();
        return Some(0);
    }

    if args.iter().any(|a| a == "--check-update") {
        match check_latest_release() {
            Ok(info) => {
                if wants_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&info).unwrap_or_default()
                    );
                } else if info.has_update {
                    println!(
                        "Update available: v{} -> v{} ({})",
                        info.current_version, info.latest_version, info.release_url
                    );
                } else {
                    println!("Up to date (v{})", info.current_version);
                }
                let _ = std::io::stdout().flush();
                return Some(0);
            }
            Err(e) => {
                eprintln!("Update check failed: {e}");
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
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
        } else {
            println!("Elevated        : {}", report.elevated);
            println!("HP WMI status   : {:?}", report.wmi_status);
            println!(
                "Fan CPU / GPU   : {} / {} RPM",
                fan_cpu_rpm.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                fan_gpu_rpm.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
            );
            println!(
                "CPU temp (WMI)  : {} °C",
                cpu_temp_c.map(|v| format!("{v:.1}")).unwrap_or_else(|| "—".into())
            );
            println!(
                "Custom curve    : {} (hard cap {}%)",
                if report.curve_enabled { "on" } else { "off" },
                report.max_safe_fan_pct
            );
        }
        let _ = std::io::stdout().flush();
        return Some(0);
    }

    if let Some(pos) = args.iter().position(|a| a == "--fan-policy") {
        let Some(raw) = args.get(pos + 1) else {
            eprintln!("Usage: --fan-policy cool | auto | perf");
            return Some(2);
        };
        let Some(policy) = ThermalPolicy::from_str_loose(raw) else {
            eprintln!("Invalid fan policy '{raw}' (expected: cool, auto, perf)");
            return Some(2);
        };
        let wmi = HpWmiClient::probe();
        match wmi.set_thermal_policy(policy) {
            Ok(()) => {
                println!("Thermal policy: {:?}", policy);
                let _ = std::io::stdout().flush();
                return Some(0);
            }
            Err(e) => {
                eprintln!("{e}");
                return Some(1);
            }
        }
    }

    if let Some(pos) = args.iter().position(|a| a == "--fan-curve") {
        let Some(raw) = args.get(pos + 1) else {
            eprintln!("Usage: --fan-curve on | off");
            return Some(2);
        };
        let enabled = match raw.to_ascii_lowercase().as_str() {
            "on" | "true" | "1" => true,
            "off" | "false" | "0" => false,
            _ => {
                eprintln!("Invalid value '{raw}' (expected: on | off)");
                return Some(2);
            }
        };
        let mut cfg = AppConfig::load();
        cfg.fan_curve.enabled = enabled;
        if let Err(e) = cfg.save() {
            eprintln!("{e}");
            return Some(1);
        }
        println!("Fan curve: {}", if enabled { "on" } else { "off" });
        let _ = std::io::stdout().flush();
        return Some(0);
    }

    if let Some(pos) = args.iter().position(|a| a == "--lang") {
        let Some(raw) = args.get(pos + 1) else {
            eprintln!("Usage: --lang auto | fr | en");
            return Some(2);
        };
        let normalized = raw.trim().to_ascii_lowercase();
        if !matches!(normalized.as_str(), "auto" | "fr" | "en") {
            eprintln!("Invalid language '{raw}' (expected: auto, fr, en)");
            return Some(2);
        }
        let mut cfg = AppConfig::load();
        cfg.language = normalized.clone();
        if let Err(e) = cfg.save() {
            eprintln!("{e}");
            return Some(1);
        }
        println!("Language: {normalized}");
        let _ = std::io::stdout().flush();
        return Some(0);
    }

    if let Some(pos) = args.iter().position(|a| a == "--refresh") {
        let Some(raw) = args.get(pos + 1) else {
            eprintln!("Usage: --refresh <hz>");
            return Some(2);
        };
        let Ok(hz) = raw.parse::<u32>() else {
            eprintln!("Invalid refresh rate '{raw}'");
            return Some(2);
        };
        match set_refresh_hz(hz) {
            Ok(()) => {
                println!("Refresh rate: {hz} Hz");
                let _ = std::io::stdout().flush();
                return Some(0);
            }
            Err(e) => {
                eprintln!("{e}");
                return Some(1);
            }
        }
    }

    if let Some(pos) = args.iter().position(|a| a == "--mode") {
        let Some(raw) = args.get(pos + 1) else {
            eprintln!("Usage: --mode quiet | balanced | perf");
            return Some(2);
        };
        let Some(mode) = PowerMode::from_str_loose(raw) else {
            eprintln!("Unknown mode '{raw}' (expected: quiet, balanced, perf)");
            return Some(2);
        };
        match apply_mode(mode) {
            Ok(msg) => {
                if wants_json {
                    match read_power_state() {
                        Ok(state) => println!(
                            "{}",
                            serde_json::to_string_pretty(&state).unwrap_or_default()
                        ),
                        Err(e) => println!("{{\"ok\":true,\"message\":\"{msg}\",\"warn\":\"{e}\"}}"),
                    }
                } else {
                    println!("{msg}");
                }
                let _ = std::io::stdout().flush();
                return Some(0);
            }
            Err(e) => {
                eprintln!("{e}");
                return Some(1);
            }
        }
    }

    if let Some(pos) = args.iter().position(|a| a == "--autostart") {
        let Some(raw) = args.get(pos + 1) else {
            eprintln!("Usage: --autostart on | off");
            return Some(2);
        };
        let enabled = match raw.to_ascii_lowercase().as_str() {
            "on" | "true" | "1" | "oui" => true,
            "off" | "false" | "0" | "non" => false,
            _ => {
                eprintln!("Invalid value '{raw}' (expected: on | off)");
                return Some(2);
            }
        };
        match set_autostart(enabled) {
            Ok(()) => {
                let s = strings(Lang::resolve(&AppConfig::load().language));
                println!(
                    "Autostart: {}",
                    if enabled {
                        s.msg_autostart_on
                    } else {
                        s.msg_autostart_off
                    }
                );
                let _ = std::io::stdout().flush();
                return Some(0);
            }
            Err(e) => {
                eprintln!("{e}");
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
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
        } else {
            println!("VictusControl v{}", env!("CARGO_PKG_VERSION"));
            println!("Elevated  : {elevated}");
            println!("Model     : {} ({})", hardware.model, hardware.manufacturer);
            println!("Board     : {}", hardware.board_id);
            println!("BIOS      : {} ({})", hardware.bios_version, hardware.bios_date);
            println!("CPU       : {}", hardware.cpu_name);
            println!(
                "dGPU      : {}",
                hardware.gpu_name.as_deref().unwrap_or("—")
            );
            println!(
                "iGPU      : {}",
                hardware.igpu_name.as_deref().unwrap_or("—")
            );
            println!("RAM       : {:.1} Go", hardware.ram_total_gb);
            println!(
                "Refresh   : {} Hz (supported: {:?})",
                refresh_hz.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                supported
            );
            println!(
                "NVIDIA ID : {}",
                hardware.nvidia_pci_instance.as_deref().unwrap_or("—")
            );
        }
        let _ = std::io::stdout().flush();
        return Some(0);
    }

    if args.iter().any(|a| a == "--status") {
        let power = match read_power_state() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("{e}");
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
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
        } else {
            let s = strings(lang);
            println!(
                "Mode            : {} ({})",
                mode_label(power.detected_mode, lang),
                power.detected_mode.as_id()
            );
            println!("Scheme GUID     : {}", power.active_scheme_guid);
            println!("Elevated        : {elevated}");
            println!(
                "CPU max AC/DC   : {} % / {} %",
                power.ac_max_cpu_pct, power.dc_max_cpu_pct
            );
            println!(
                "Boost AC/DC     : {} / {}",
                power.ac_boost_mode, power.dc_boost_mode
            );
            println!(
                "Refresh         : {} Hz",
                refresh_hz.map(|v| v.to_string()).unwrap_or_else(|| "—".into())
            );
            println!(
                "Autostart       : {}",
                if autostart {
                    s.msg_autostart_on
                } else {
                    s.msg_autostart_off
                }
            );
            println!("Config          : {cfg_path}");
            println!(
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
            );
            println!(
                "Fans CPU / GPU  : {} / {} RPM",
                telemetry
                    .fan_cpu_rpm
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "—".into()),
                telemetry
                    .fan_gpu_rpm
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "—".into()),
            );
            println!(
                "RAM             : {:.1} / {:.1} Go",
                telemetry.ram_used_gb, telemetry.ram_total_gb
            );
            match telemetry.gpu_state {
                GpuState::SleepingD3 => println!("GPU             : {}", s.gpu_sleeping_d3),
                GpuState::Active {
                    temp_c,
                    power_w,
                    util_pct,
                    mem_used_mb,
                    mem_total_mb,
                } => println!(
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
                ),
                GpuState::Unavailable => println!("GPU             : {}", s.gpu_unavailable),
            }
            println!("Safety          : {}", s.msg_safety_note);
        }
        let _ = std::io::stdout().flush();
        return Some(0);
    }

    None
}
