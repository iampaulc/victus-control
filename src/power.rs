use crate::config::AppConfig;
use crate::display::{
    pick_ac_refresh_hz, pick_battery_refresh_hz, set_refresh_hz, supported_refresh_hz,
};
use crate::hardware::PowerSource;
use crate::hp_wmi::{is_elevated, HpWmiClient, ThermalPolicy};
use crate::i18n::{strings, Lang};
use crate::ryzen::apply_apu_limits;
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use windows::core::GUID;
use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HLOCAL};
use windows::Win32::System::Power::{
    PowerGetActiveScheme, PowerReadACValueIndex, PowerReadDCValueIndex, PowerSetActiveScheme,
    PowerWriteACValueIndex, PowerWriteDCValueIndex,
};

pub const GUID_SCHEME_BALANCED: GUID = GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);
pub const GUID_SCHEME_HIGH_PERF: GUID = GUID::from_u128(0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c);
pub const GUID_SUB_PROCESSOR: GUID = GUID::from_u128(0x54533251_82be_4824_96c1_47b60b740d00);
pub const GUID_PROCTHROTTLEMAX: GUID = GUID::from_u128(0xbc5038f7_23e0_4960_96da_33abaf5935ec);
pub const GUID_PERFBOOSTMODE: GUID = GUID::from_u128(0xbe337238_0d82_4146_a960_4f3749d470c7);

// Windows PERFBOOSTMODE indices (0..=6).
const BOOST_DISABLED: u32 = 0;
const BOOST_AGGRESSIVE: u32 = 2;
const BOOST_EFFICIENT_ENABLED: u32 = 3;
const BOOST_EFFICIENT_AGGRESSIVE: u32 = 4;
const BOOST_AGGRESSIVE_AT_GUARANTEED: u32 = 5;
const BOOST_EFFICIENT_AGGRESSIVE_AT_GUARANTEED: u32 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PowerMode {
    Silence,
    Balanced,
    PerfMax,
}

impl PowerMode {
    pub const fn all() -> [Self; 3] {
        [Self::Silence, Self::Balanced, Self::PerfMax]
    }

    pub const fn as_id(self) -> &'static str {
        match self {
            Self::Silence => "quiet",
            Self::Balanced => "balanced",
            Self::PerfMax => "perf",
        }
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        let normalized = s
            .trim()
            .to_lowercase()
            .replace(['é', 'è', 'ê'], "e")
            .replace(['-', '_', ' '], "");
        match normalized.as_str() {
            "quiet" | "silence" | "silencieux" | "eco" => Some(Self::Silence),
            "balanced" | "equilibre" | "normal" | "auto" => Some(Self::Balanced),
            "perf" | "perfmax" | "performance" | "turbo" | "max" => Some(Self::PerfMax),
            _ => None,
        }
    }

    const fn target_params(self) -> (GUID, u32, u32) {
        match self {
            Self::Silence => (GUID_SCHEME_BALANCED, 99, BOOST_DISABLED),
            Self::Balanced => (GUID_SCHEME_BALANCED, 100, BOOST_EFFICIENT_ENABLED),
            Self::PerfMax => (GUID_SCHEME_HIGH_PERF, 100, BOOST_AGGRESSIVE),
        }
    }
}

pub const fn thermal_policy_for_mode(mode: PowerMode) -> ThermalPolicy {
    match mode {
        PowerMode::Silence => ThermalPolicy::Cool,
        PowerMode::Balanced => ThermalPolicy::Auto,
        PowerMode::PerfMax => ThermalPolicy::Perf,
    }
}

pub const fn mode_label(mode: PowerMode, lang: Lang) -> &'static str {
    let s = strings(lang);
    match mode {
        PowerMode::Silence => s.mode_silence,
        PowerMode::Balanced => s.mode_balanced,
        PowerMode::PerfMax => s.mode_perf,
    }
}

pub const fn mode_hint(mode: PowerMode, lang: Lang) -> &'static str {
    let s = strings(lang);
    match mode {
        PowerMode::Silence => s.hint_silence,
        PowerMode::Balanced => s.hint_balanced,
        PowerMode::PerfMax => s.hint_perf,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PowerState {
    pub active_scheme_guid: String,
    pub detected_mode: PowerMode,
    pub ac_max_cpu_pct: u32,
    pub dc_max_cpu_pct: u32,
    pub ac_boost_mode: Option<u32>,
    pub dc_boost_mode: Option<u32>,
    pub hp_wmi_note: &'static str,
}

pub const SAFETY_NOTE: &str =
    "Safe mode: no 100% manual fan commands or raw EC writes.";

pub fn format_guid(g: &GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

fn get_active_scheme_guid() -> Result<GUID, String> {
    let mut ptr: *mut GUID = std::ptr::null_mut();
    let err = unsafe { PowerGetActiveScheme(None, &mut ptr) };
    if err != ERROR_SUCCESS || ptr.is_null() {
        return Err(format!("PowerGetActiveScheme failed (code {})", err.0));
    }
    let guid = unsafe { *ptr };
    unsafe {
        let _ = LocalFree(HLOCAL(ptr as *mut c_void));
    }
    Ok(guid)
}

fn read_ac_dc(scheme: &GUID, setting: &GUID) -> Result<(u32, u32), String> {
    let mut ac: u32 = 0;
    let mut dc: u32 = 0;
    let e_ac = unsafe {
        PowerReadACValueIndex(
            None,
            Some(scheme),
            Some(&GUID_SUB_PROCESSOR),
            Some(setting),
            &mut ac,
        )
    };
    if e_ac != ERROR_SUCCESS {
        return Err(format!("PowerReadACValueIndex failed (code {})", e_ac.0));
    }
    let e_dc = unsafe {
        PowerReadDCValueIndex(
            None,
            Some(scheme),
            Some(&GUID_SUB_PROCESSOR),
            Some(setting),
            &mut dc,
        )
    };
    if e_dc != ERROR_SUCCESS.0 {
        return Err(format!("PowerReadDCValueIndex failed (code {e_dc})"));
    }
    Ok((ac, dc))
}

fn write_ac_dc(scheme: &GUID, setting: &GUID, ac: u32, dc: u32) -> Result<(), String> {
    let e_ac = unsafe {
        PowerWriteACValueIndex(None, scheme, Some(&GUID_SUB_PROCESSOR), Some(setting), ac)
    };
    if e_ac != ERROR_SUCCESS {
        return Err(format!("PowerWriteACValueIndex failed (code {})", e_ac.0));
    }
    let e_dc = unsafe {
        PowerWriteDCValueIndex(None, scheme, Some(&GUID_SUB_PROCESSOR), Some(setting), dc)
    };
    if e_dc != ERROR_SUCCESS.0 {
        return Err(format!("PowerWriteDCValueIndex failed (code {e_dc})"));
    }
    Ok(())
}

fn try_write_ac_dc(scheme: &GUID, setting: &GUID, ac: u32, dc: u32) -> bool {
    write_ac_dc(scheme, setting, ac, dc).is_ok()
}

pub fn read_power_state() -> Result<PowerState, String> {
    let scheme = get_active_scheme_guid()?;
    let (ac_max_cpu_pct, dc_max_cpu_pct) = read_ac_dc(&scheme, &GUID_PROCTHROTTLEMAX)?;
    let (ac_boost_mode, dc_boost_mode) = match read_ac_dc(&scheme, &GUID_PERFBOOSTMODE) {
        Ok((ac, dc)) => (Some(ac), Some(dc)),
        Err(_) => (None, None),
    };
    let detected_mode = classify_mode(&scheme, ac_max_cpu_pct, ac_boost_mode);
    Ok(PowerState {
        active_scheme_guid: format_guid(&scheme),
        detected_mode,
        ac_max_cpu_pct,
        dc_max_cpu_pct,
        ac_boost_mode,
        dc_boost_mode,
        hp_wmi_note: SAFETY_NOTE,
    })
}

fn classify_mode(scheme: &GUID, ac_max_cpu_pct: u32, ac_boost_mode: Option<u32>) -> PowerMode {
    let is_aggressive = matches!(
        ac_boost_mode,
        Some(
            BOOST_AGGRESSIVE
                | BOOST_EFFICIENT_AGGRESSIVE
                | BOOST_AGGRESSIVE_AT_GUARANTEED
                | BOOST_EFFICIENT_AGGRESSIVE_AT_GUARANTEED
        )
    );
    if ac_max_cpu_pct == 100 && (*scheme == GUID_SCHEME_HIGH_PERF && is_aggressive || is_aggressive)
    {
        PowerMode::PerfMax
    } else if ac_boost_mode == Some(BOOST_DISABLED) || ac_max_cpu_pct <= 99 {
        PowerMode::Silence
    } else {
        PowerMode::Balanced
    }
}

pub fn detect_current_mode() -> PowerMode {
    read_power_state()
        .map(|s| s.detected_mode)
        .unwrap_or_else(|_| AppConfig::load().last_mode)
}

/// Switches ONLY the Windows power scheme (`PROCTHROTTLEMAX` / `PERFBOOSTMODE`) and persists
/// `last_mode`. Performs zero WMI probes and spawns zero subprocesses (ideal for GUI callers
/// managing cached `HpWmiClient` and async `ryzenadj`).
pub fn apply_mode_core(mode: PowerMode) -> Result<String, String> {
    let (target_scheme, max_cpu_pct, boost_mode) = mode.target_params();

    let mut chosen_scheme = target_scheme;
    if write_ac_dc(&target_scheme, &GUID_PROCTHROTTLEMAX, max_cpu_pct, max_cpu_pct).is_err() {
        chosen_scheme = GUID_SCHEME_BALANCED;
        write_ac_dc(&chosen_scheme, &GUID_PROCTHROTTLEMAX, max_cpu_pct, max_cpu_pct)?;
    }
    let mut boost_applied =
        try_write_ac_dc(&chosen_scheme, &GUID_PERFBOOSTMODE, boost_mode, boost_mode);

    let activate_err = unsafe { PowerSetActiveScheme(None, Some(&chosen_scheme)) };
    if activate_err != ERROR_SUCCESS {
        chosen_scheme = GUID_SCHEME_BALANCED;
        write_ac_dc(&chosen_scheme, &GUID_PROCTHROTTLEMAX, max_cpu_pct, max_cpu_pct)?;
        boost_applied =
            try_write_ac_dc(&chosen_scheme, &GUID_PERFBOOSTMODE, boost_mode, boost_mode);
        let fb_err = unsafe { PowerSetActiveScheme(None, Some(&chosen_scheme)) };
        if fb_err != ERROR_SUCCESS {
            return Err(format!("PowerSetActiveScheme failed (code {})", fb_err.0));
        }
    } else if let Ok(actual) = get_active_scheme_guid() {
        if actual != chosen_scheme {
            chosen_scheme = actual;
            write_ac_dc(&chosen_scheme, &GUID_PROCTHROTTLEMAX, max_cpu_pct, max_cpu_pct)?;
            boost_applied =
                try_write_ac_dc(&chosen_scheme, &GUID_PERFBOOSTMODE, boost_mode, boost_mode);
            let _ = unsafe { PowerSetActiveScheme(None, Some(&chosen_scheme)) };
        }
    }

    let mut cfg = AppConfig::load();
    cfg.last_mode = mode;
    let _ = cfg.save();

    let lang = Lang::resolve(&cfg.language);
    let label = mode_label(mode, lang);
    let summary = match lang {
        Lang::Fr => {
            let boost_txt = if !boost_applied {
                "boost géré par l'OS"
            } else {
                match boost_mode {
                    BOOST_DISABLED => "boost coupé",
                    BOOST_EFFICIENT_ENABLED => "boost efficace",
                    BOOST_AGGRESSIVE => "boost agressif",
                    _ => "boost auto",
                }
            };
            format!("{label} · CPU max {max_cpu_pct} % · {boost_txt}")
        }
        Lang::En => {
            let boost_txt = if !boost_applied {
                "OS-managed boost"
            } else {
                match boost_mode {
                    BOOST_DISABLED => "boost off",
                    BOOST_EFFICIENT_ENABLED => "efficient boost",
                    BOOST_AGGRESSIVE => "aggressive boost",
                    _ => "auto boost",
                }
            };
            format!("{label} · CPU max {max_cpu_pct}% · {boost_txt}")
        }
    };
    Ok(summary)
}

/// Applies the requested power profile including optional external `RyzenAdj` limits and
/// optional HP BIOS thermal policy sync (`0x1A`) for CLI / automation callers.
pub fn apply_mode(mode: PowerMode) -> Result<String, String> {
    let summary = apply_mode_core(mode)?;
    let cfg = AppConfig::load();
    let _ = apply_apu_limits(mode, &cfg);

    if is_elevated() && !cfg.fan_curve.enabled && cfg.thermal_policy_sync {
        let wmi = HpWmiClient::probe();
        let _ = wmi.set_thermal_policy(thermal_policy_for_mode(mode));
    }

    Ok(summary)
}

/// Event-driven handler for `WM_POWERBROADCAST` (`PBT_APMPOWERSTATUSCHANGE`).
pub fn handle_power_source_change(source: PowerSource, cfg: &AppConfig) -> Option<String> {
    if source == PowerSource::Unknown {
        return None;
    }

    let mut notes = Vec::new();
    if cfg.auto_switch_on_power {
        let target = match source {
            PowerSource::Ac => cfg.ac_mode,
            PowerSource::Battery => cfg.battery_mode,
            PowerSource::Unknown => return None,
        };
        if let Ok(msg) = apply_mode(target) {
            notes.push(msg);
        }
    }

    if cfg.auto_refresh_on_power {
        let supported = supported_refresh_hz();
        let target_hz = match source {
            PowerSource::Ac => pick_ac_refresh_hz(cfg.ac_refresh_hz, &supported),
            PowerSource::Battery => pick_battery_refresh_hz(cfg.battery_refresh_hz, &supported),
            PowerSource::Unknown => None,
        };
        if let Some(hz) = target_hz {
            if set_refresh_hz(hz).is_ok() {
                notes.push(format!("{hz} Hz"));
            }
        }
    }

    (!notes.is_empty()).then(|| notes.join(" · "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_mode_loose_accepts_fr_and_en() {
        assert_eq!(PowerMode::from_str_loose("quiet"), Some(PowerMode::Silence));
        assert_eq!(PowerMode::from_str_loose("Silence"), Some(PowerMode::Silence));
        assert_eq!(PowerMode::from_str_loose("balanced"), Some(PowerMode::Balanced));
        assert_eq!(PowerMode::from_str_loose("Équilibré"), Some(PowerMode::Balanced));
        assert_eq!(PowerMode::from_str_loose("perf"), Some(PowerMode::PerfMax));
        assert_eq!(PowerMode::from_str_loose("PerfMax"), Some(PowerMode::PerfMax));
        assert_eq!(PowerMode::from_str_loose("unknown"), None);
    }

    #[test]
    fn classify_mode_matches_expected_profiles() {
        assert_eq!(classify_mode(&GUID_SCHEME_BALANCED, 99, Some(0)), PowerMode::Silence);
        assert_eq!(classify_mode(&GUID_SCHEME_BALANCED, 99, Some(1)), PowerMode::Silence);
        assert_eq!(classify_mode(&GUID_SCHEME_BALANCED, 100, Some(0)), PowerMode::Silence);
        assert_eq!(classify_mode(&GUID_SCHEME_BALANCED, 100, Some(3)), PowerMode::Balanced);
        assert_eq!(classify_mode(&GUID_SCHEME_HIGH_PERF, 100, Some(3)), PowerMode::Balanced);
        assert_eq!(classify_mode(&GUID_SCHEME_HIGH_PERF, 100, Some(2)), PowerMode::PerfMax);
        assert_eq!(classify_mode(&GUID_SCHEME_BALANCED, 100, Some(4)), PowerMode::PerfMax);
        assert_eq!(classify_mode(&GUID_SCHEME_BALANCED, 100, Some(6)), PowerMode::PerfMax);
        assert_eq!(classify_mode(&GUID_SCHEME_BALANCED, 100, None), PowerMode::Balanced);
    }

    #[test]
    fn thermal_policy_maps_from_power_mode() {
        assert_eq!(thermal_policy_for_mode(PowerMode::Silence), ThermalPolicy::Cool);
        assert_eq!(thermal_policy_for_mode(PowerMode::Balanced), ThermalPolicy::Auto);
        assert_eq!(thermal_policy_for_mode(PowerMode::PerfMax), ThermalPolicy::Perf);
    }
}
