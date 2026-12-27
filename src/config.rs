use crate::fan_curve::{sanitize_hysteresis, sanitize_points, FanCurveConfig};
use crate::omen_key::OmenKeyAction;
use crate::power::PowerMode;
use crate::profiles::{sanitize_profiles, AppProfile};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

fn default_true() -> bool {
    true
}
fn default_balanced() -> PowerMode {
    PowerMode::Balanced
}
fn default_silence() -> PowerMode {
    PowerMode::Silence
}
fn default_lang() -> String {
    "auto".to_string()
}
fn default_omen_action() -> OmenKeyAction {
    OmenKeyAction::ToggleWindow
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub last_mode: PowerMode,
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    pub start_minimized: bool,
    pub auto_switch_on_power: bool,
    #[serde(default = "default_balanced")]
    pub ac_mode: PowerMode,
    #[serde(default = "default_silence")]
    pub battery_mode: PowerMode,
    pub auto_refresh_on_power: bool,
    pub ac_refresh_hz: Option<u32>,
    pub battery_refresh_hz: Option<u32>,
    #[serde(default = "default_lang")]
    pub language: String,
    #[serde(default = "default_true")]
    pub global_hotkey: bool,
    pub fan_curve: FanCurveConfig,
    pub thermal_policy_sync: bool,
    #[serde(default = "default_omen_action")]
    pub omen_key_action: OmenKeyAction,
    pub ryzen_limits_enabled: bool,
    pub auto_profiles_enabled: bool,
    pub profiles: Vec<AppProfile>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            last_mode: PowerMode::Balanced,
            minimize_to_tray: true,
            start_minimized: false,
            auto_switch_on_power: false,
            ac_mode: PowerMode::Balanced,
            battery_mode: PowerMode::Silence,
            auto_refresh_on_power: false,
            ac_refresh_hz: None,
            battery_refresh_hz: None,
            language: default_lang(),
            global_hotkey: true,
            fan_curve: FanCurveConfig::default(),
            thermal_policy_sync: false,
            omen_key_action: default_omen_action(),
            ryzen_limits_enabled: false,
            auto_profiles_enabled: true,
            profiles: Vec::new(),
        }
    }
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("VictusControl").join("config.json")
}

impl AppConfig {
    /// Clamps and normalizes all untrusted or manually edited config values.
    pub fn sanitize(&mut self) {
        self.fan_curve.points = sanitize_points(&self.fan_curve.points);
        self.fan_curve.hysteresis_c = sanitize_hysteresis(self.fan_curve.hysteresis_c);
        self.ac_refresh_hz = self.ac_refresh_hz.filter(|&hz| (48..=480).contains(&hz));
        self.battery_refresh_hz = self
            .battery_refresh_hz
            .filter(|&hz| (48..=480).contains(&hz));
        let lang = self.language.trim().to_ascii_lowercase();
        self.language = if matches!(lang.as_str(), "auto" | "fr" | "en") {
            lang
        } else {
            default_lang()
        };
        self.profiles = sanitize_profiles(&self.profiles);
    }

    pub fn load() -> Self {
        let path = config_path();
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&raw) {
            Ok(mut cfg) => {
                cfg.sanitize();
                cfg
            }
            Err(_) => {
                // Preserve corrupt user config instead of silently overwriting it later.
                let bak = path.with_extension("json.bak");
                let _ = fs::copy(&path, &bak);
                Self::default()
            }
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let mut clean = self.clone();
        clean.sanitize();
        let path = config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create config directory: {e}"))?;
        }
        let json = serde_json::to_string_pretty(&clean)
            .map_err(|e| format!("Failed to serialize config: {e}"))?;

        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("json.{}.{seq}.tmp", std::process::id()));
        {
            let mut file =
                File::create(&tmp).map_err(|e| format!("Failed to create temp config: {e}"))?;
            file.write_all(json.as_bytes())
                .map_err(|e| format!("Failed to write temp config: {e}"))?;
            let _ = file.sync_all();
        }

        // Atomic replace (`MOVEFILE_REPLACE_EXISTING` on Windows); never truncate destination in place.
        let mut last_err = None;
        for attempt in 0..3 {
            match fs::rename(&tmp, &path) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    last_err = Some(e);
                    if attempt < 2 {
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                }
            }
        }
        let _ = fs::remove_file(&tmp);
        Err(format!(
            "Failed to replace config file: {}",
            last_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| "unknown error".to_string())
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fan_curve::{FanCurvePoint, MAX_HYSTERESIS_C, MAX_SAFE_FAN_PCT};

    #[test]
    fn v1_v2_v3_configs_deserialize_with_v05_defaults() {
        let v1_json = r#"{
            "last_mode": "silence",
            "minimize_to_tray": false,
            "start_minimized": true
        }"#;
        let cfg: AppConfig = serde_json::from_str(v1_json).expect("v1 json should load");
        assert_eq!(cfg.last_mode, PowerMode::Silence);
        assert!(!cfg.minimize_to_tray);
        assert!(cfg.start_minimized);
        assert!(!cfg.auto_switch_on_power);
        assert_eq!(cfg.ac_mode, PowerMode::Balanced);
        assert_eq!(cfg.battery_mode, PowerMode::Silence);
        assert!(!cfg.fan_curve.enabled);
        assert_eq!(cfg.fan_curve.points.len(), 5);
        assert!(!cfg.thermal_policy_sync);
        assert_eq!(cfg.omen_key_action, OmenKeyAction::ToggleWindow);
        assert!(!cfg.ryzen_limits_enabled);
        assert_eq!(cfg.language, "auto");
        assert!(cfg.global_hotkey);
    }

    #[test]
    fn sanitize_enforces_safe_bounds_on_manual_edits() {
        let mut cfg = AppConfig {
            fan_curve: FanCurveConfig {
                enabled: true,
                points: vec![FanCurvePoint { temp_c: 99, fan_pct: 100 }],
                hysteresis_c: 255,
                thermal_policy_sync: false,
            },
            ac_refresh_hz: Some(12),
            battery_refresh_hz: Some(999),
            language: "klingon".to_string(),
            ..Default::default()
        };
        cfg.sanitize();
        assert_eq!(cfg.fan_curve.points[0].fan_pct, MAX_SAFE_FAN_PCT);
        assert_eq!(cfg.fan_curve.hysteresis_c, MAX_HYSTERESIS_C);
        assert_eq!(cfg.ac_refresh_hz, None);
        assert_eq!(cfg.battery_refresh_hz, None);
        assert_eq!(cfg.language, "auto");
    }
}
