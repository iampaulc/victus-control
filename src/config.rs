use crate::power::PowerMode;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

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
        }
    }
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("VictusControl").join("config.json")
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_path();
        fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Création dossier config impossible : {e}"))?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Sérialisation config impossible : {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, &json).map_err(|e| format!("Écriture config temporaire échouée : {e}"))?;
        if fs::rename(&tmp, &path).is_err() {
            fs::write(&path, &json).map_err(|e| format!("Écriture config échouée : {e}"))?;
            let _ = fs::remove_file(&tmp);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_config_deserializes_with_v2_defaults() {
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
        assert!(!cfg.auto_refresh_on_power);
        assert_eq!(cfg.ac_refresh_hz, None);
        assert_eq!(cfg.battery_refresh_hz, None);
        assert_eq!(cfg.language, "auto");
        assert!(cfg.global_hotkey);
    }
}
