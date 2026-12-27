pub mod autostart;
pub mod cli;
pub mod config;
pub mod display;
pub mod fan_curve;
pub mod gpu_wake;
pub mod hardware;
pub mod hp_wmi;
pub mod i18n;
pub mod omen_key;
pub mod power;
pub mod profiles;
pub mod ryzen;
pub mod telemetry;
pub mod ui;
pub mod update;

pub use autostart::{
    is_admin_autostart_enabled, is_autostart_enabled, set_admin_autostart, set_autostart,
};
pub use cli::{has_wait_mutex_flag, InitialTab};
pub use config::AppConfig;
pub use display::{current_refresh_hz, set_refresh_hz, supported_refresh_hz};
pub use fan_curve::{
    evaluate_curve, evaluate_curve_sanitized, sanitize_hysteresis, sanitize_points,
    should_handoff_to_auto, update_emergency_latch, FanCurveConfig, FanCurvePoint,
    EMERGENCY_AUTO_TEMP_C, EMERGENCY_RECOVERY_TEMP_C, MAX_HYSTERESIS_C, MAX_SAFE_FAN_PCT,
};
pub use gpu_wake::{inspect_gpu_processes, GpuProcessInfo, GpuWakeReport};
pub use hardware::{detect_hardware, read_power_status, HardwareInfo, PowerSource, PowerStatusInfo};
pub use hp_wmi::{
    decode_fan_table_entries, encode_safe_fan_levels_with_table, estimate_fan_rpm_and_db,
    is_elevated, probe_wmi_report, relaunch_as_admin, write_wmi_probe_temp, FanTableEntry,
    HpWmiClient, HpWmiStatus, ThermalPolicy, WmiCmdProbe, WmiProbeReport, KEEPALIVE_INTERVAL_SECS,
};
pub use i18n::{strings, Lang, Strings};
pub use omen_key::{
    install_hook, is_hook_installed, is_omen_scancode, set_hp_gate, uninstall_hook, OmenKeyAction,
};
pub use power::{
    apply_mode, apply_mode_core, detect_current_mode, handle_power_source_change, mode_hint,
    mode_label, read_power_state, thermal_policy_for_mode, PowerMode, PowerState,
};
pub use profiles::{find_running_profile, normalize_exe_name, sanitize_profiles, AppProfile};
pub use ryzen::{apply_apu_limits, detect_ryzenadj, is_amd_ryzen_cpu, preset_mw};
pub use telemetry::{
    is_dgpu_sleeping_d3, parse_cm_power_data, GpuState, TelemetrySampler, TelemetrySnapshot,
};
pub use update::{check_latest_release, is_allowed_release_url, open_url, UpdateInfo};
