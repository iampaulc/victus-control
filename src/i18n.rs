use windows::Win32::Globalization::GetUserDefaultUILanguage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Fr,
    En,
}

impl Lang {
    pub fn detect_system() -> Self {
        let primary = unsafe { GetUserDefaultUILanguage() } & 0x03FF;
        if primary == 0x0C {
            Self::Fr
        } else {
            Self::En
        }
    }

    pub fn resolve(pref: &str) -> Self {
        let lower = pref.trim().to_ascii_lowercase();
        if lower == "fr" || lower.starts_with("fr-") || lower == "french" {
            Self::Fr
        } else if lower == "en" || lower.starts_with("en-") || lower == "english" {
            Self::En
        } else {
            Self::detect_system()
        }
    }

    pub const fn as_code(self) -> &'static str {
        match self {
            Self::Fr => "fr",
            Self::En => "en",
        }
    }
}

pub struct Strings {
    pub tab_control: &'static str,
    pub tab_fans: &'static str,
    pub tab_system: &'static str,

    pub mode_silence: &'static str,
    pub mode_balanced: &'static str,
    pub mode_perf: &'static str,
    pub hint_silence: &'static str,
    pub hint_balanced: &'static str,
    pub hint_perf: &'static str,

    pub section_telemetry: &'static str,
    pub section_display: &'static str,
    pub section_options: &'static str,
    pub section_system: &'static str,

    pub label_cpu: &'static str,
    pub label_ram: &'static str,
    pub label_power: &'static str,
    pub label_refresh: &'static str,
    pub gpu_sleeping_d3: &'static str,
    pub gpu_unavailable: &'static str,
    pub power_ac: &'static str,
    pub power_battery: &'static str,
    pub power_unknown: &'static str,

    pub omen_key_label: &'static str,
    pub omen_off: &'static str,
    pub omen_toggle: &'static str,
    pub omen_mode: &'static str,
    pub omen_hz: &'static str,

    pub opt_auto_power: &'static str,
    pub opt_auto_refresh: &'static str,
    pub opt_autostart: &'static str,
    pub opt_admin_autostart: &'static str,
    pub opt_minimize_to_tray: &'static str,
    pub opt_hotkey: &'static str,
    pub opt_auto_profiles: &'static str,
    pub btn_hide_tray: &'static str,

    pub fan_cpu_label: &'static str,
    pub fan_gpu_label: &'static str,
    pub fan_admin_required: &'static str,
    pub fan_admin_btn: &'static str,
    pub fan_unsupported: &'static str,
    pub fan_policy_label: &'static str,
    pub fan_policy_cool: &'static str,
    pub fan_policy_auto: &'static str,
    pub fan_policy_perf: &'static str,
    pub fan_curve_enable: &'static str,
    pub fan_curve_reset: &'static str,
    pub fan_safe_cap: &'static str,
    pub fan_keepalive: &'static str,
    pub fan_safety_note: &'static str,
    pub ryzen_enable: &'static str,
    pub ryzen_missing: &'static str,

    pub sys_model: &'static str,
    pub sys_board: &'static str,
    pub sys_bios: &'static str,
    pub sys_cpu: &'static str,
    pub sys_dgpu: &'static str,
    pub sys_igpu: &'static str,
    pub sys_ram: &'static str,
    pub sys_scheme: &'static str,
    pub sys_ec: &'static str,
    pub sys_ec_value: &'static str,
    pub sys_not_detected: &'static str,
    pub sys_footer: &'static str,

    pub gpu_wake_btn: &'static str,
    pub gpu_wake_none: &'static str,
    pub wmi_diag_btn: &'static str,
    pub wmi_diag_saved: &'static str,

    pub update_check: &'static str,
    pub update_checking: &'static str,
    pub update_up_to_date: &'static str,
    pub update_available: &'static str,
    pub update_error: &'static str,

    pub tray_open: &'static str,
    pub tray_quit: &'static str,

    pub msg_safety_note: &'static str,
    pub msg_autostart_on: &'static str,
    pub msg_autostart_off: &'static str,
}

const FR: Strings = Strings {
    tab_control: "Contrôle",
    tab_fans: "Ventilateurs",
    tab_system: "Système",

    mode_silence: "Silence",
    mode_balanced: "Équilibré",
    mode_perf: "Perf Max",
    hint_silence: "Boost coupé · CPU max 99 % · silencieux",
    hint_balanced: "Boost efficace · CPU max 100 % · usage quotidien",
    hint_perf: "Boost agressif · Haute performance · sans gel EC",

    section_telemetry: "Mesures",
    section_display: "Affichage",
    section_options: "Options",
    section_system: "Matériel détecté",

    label_cpu: "CPU",
    label_ram: "RAM",
    label_power: "Alimentation",
    label_refresh: "Fréquence",
    gpu_sleeping_d3: "Veille (D3)",
    gpu_unavailable: "Indisponible",
    power_ac: "Secteur",
    power_battery: "Batterie",
    power_unknown: "Inconnu",

    omen_key_label: "Touche OMEN",
    omen_off: "Off",
    omen_toggle: "App",
    omen_mode: "Mode",
    omen_hz: "Hz",

    opt_auto_power: "Auto secteur / batterie",
    opt_auto_refresh: "Auto Hz secteur / batterie",
    opt_autostart: "Lancer au démarrage",
    opt_admin_autostart: "Lancer en admin au démarrage",
    opt_minimize_to_tray: "Réduire dans la zone de notification",
    opt_hotkey: "Raccourci Ctrl+Alt+V",
    opt_auto_profiles: "Profils auto par jeu",
    btn_hide_tray: "Réduire",

    fan_cpu_label: "Fan CPU",
    fan_gpu_label: "Fan GPU",
    fan_admin_required: "Contrôle WMI HP : droits administrateur requis",
    fan_admin_btn: "Activer (Admin)",
    fan_unsupported: "Contrôle direct non supporté par ce BIOS (mode sûr actif).",
    fan_policy_label: "Politique thermique BIOS",
    fan_policy_cool: "Cool",
    fan_policy_auto: "Auto",
    fan_policy_perf: "Perf",
    fan_curve_enable: "Activer courbe personnalisée",
    fan_curve_reset: "Réinitialiser",
    fan_safe_cap: "Limite sûre EC (80 %)",
    fan_keepalive: "Keep-alive 45 s",
    fan_safety_note: "Retour auto BIOS à la fermeture, en veille ou à ≥ 93 °C.",
    ryzen_enable: "Limites APU auto (15/35/54 W)",
    ryzen_missing: "RyzenAdj : non installé (optionnel)",

    sys_model: "Modèle",
    sys_board: "Carte mère",
    sys_bios: "BIOS",
    sys_cpu: "Processeur",
    sys_dgpu: "GPU dédié",
    sys_igpu: "GPU intégré",
    sys_ram: "Mémoire",
    sys_scheme: "Plan Windows",
    sys_ec: "Sécurité EC",
    sys_ec_value: "Protégé · max 80 % · sans écriture brute",
    sys_not_detected: "Non détecté",
    sys_footer: concat!("VictusControl v", env!("CARGO_PKG_VERSION"), " · Licence MIT"),

    gpu_wake_btn: "Qui réveille le GPU ?",
    gpu_wake_none: "Aucun processus actif",
    wmi_diag_btn: "Diagnostic WMI",
    wmi_diag_saved: "Enregistré dans %TEMP%\\victus_wmi_probe.json",

    update_check: "Vérifier les mises à jour",
    update_checking: "Vérification…",
    update_up_to_date: "À jour",
    update_available: "Mise à jour dispo",
    update_error: "Échec vérification",

    tray_open: "Ouvrir",
    tray_quit: "Quitter",

    msg_safety_note: "Mode sûr : aucune commande ventilateur 100 % ni écriture EC brute.",
    msg_autostart_on: "activé",
    msg_autostart_off: "désactivé",
};

const EN: Strings = Strings {
    tab_control: "Control",
    tab_fans: "Fans",
    tab_system: "System",

    mode_silence: "Quiet",
    mode_balanced: "Balanced",
    mode_perf: "Perf Max",
    hint_silence: "Boost off · CPU max 99% · quiet",
    hint_balanced: "Efficient boost · CPU max 100% · everyday",
    hint_perf: "Aggressive boost · High performance · EC-safe",

    section_telemetry: "Telemetry",
    section_display: "Display",
    section_options: "Options",
    section_system: "Detected Hardware",

    label_cpu: "CPU",
    label_ram: "RAM",
    label_power: "Power",
    label_refresh: "Refresh rate",
    gpu_sleeping_d3: "Sleeping (D3)",
    gpu_unavailable: "Unavailable",
    power_ac: "AC Power",
    power_battery: "Battery",
    power_unknown: "Unknown",

    omen_key_label: "OMEN key",
    omen_off: "Off",
    omen_toggle: "App",
    omen_mode: "Mode",
    omen_hz: "Hz",

    opt_auto_power: "Auto AC / battery mode",
    opt_auto_refresh: "Auto AC / battery Hz",
    opt_autostart: "Launch at startup",
    opt_admin_autostart: "Launch as admin at startup",
    opt_minimize_to_tray: "Minimize to system tray",
    opt_hotkey: "Hotkey Ctrl+Alt+V",
    opt_auto_profiles: "Auto game profiles",
    btn_hide_tray: "Minimize",

    fan_cpu_label: "CPU Fan",
    fan_gpu_label: "GPU Fan",
    fan_admin_required: "HP WMI fan control requires administrator rights",
    fan_admin_btn: "Enable (Admin)",
    fan_unsupported: "Direct control not supported by this BIOS (safe mode active).",
    fan_policy_label: "BIOS thermal policy",
    fan_policy_cool: "Cool",
    fan_policy_auto: "Auto",
    fan_policy_perf: "Perf",
    fan_curve_enable: "Enable custom curve",
    fan_curve_reset: "Reset",
    fan_safe_cap: "EC safe ceiling (80%)",
    fan_keepalive: "Keep-alive 45s",
    fan_safety_note: "Returns to BIOS Auto on exit, suspend, or at ≥ 93 °C.",
    ryzen_enable: "Auto APU limits (15/35/54 W)",
    ryzen_missing: "RyzenAdj: not installed (optional)",

    sys_model: "Model",
    sys_board: "Motherboard",
    sys_bios: "BIOS",
    sys_cpu: "Processor",
    sys_dgpu: "Discrete GPU",
    sys_igpu: "Integrated GPU",
    sys_ram: "Memory",
    sys_scheme: "Windows plan",
    sys_ec: "EC safety",
    sys_ec_value: "Protected · max 80% · no raw EC writes",
    sys_not_detected: "Not detected",
    sys_footer: concat!("VictusControl v", env!("CARGO_PKG_VERSION"), " · MIT License"),

    gpu_wake_btn: "What wakes the GPU?",
    gpu_wake_none: "No active processes",
    wmi_diag_btn: "WMI diagnostic",
    wmi_diag_saved: "Saved to %TEMP%\\victus_wmi_probe.json",

    update_check: "Check for updates",
    update_checking: "Checking…",
    update_up_to_date: "Up to date",
    update_available: "Update available",
    update_error: "Check failed",

    tray_open: "Open",
    tray_quit: "Quit",

    msg_safety_note: "Safe mode: no 100% manual fan commands or raw EC writes.",
    msg_autostart_on: "enabled",
    msg_autostart_off: "disabled",
};

pub const fn strings(lang: Lang) -> &'static Strings {
    match lang {
        Lang::Fr => &FR,
        Lang::En => &EN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_honors_explicit_codes() {
        assert_eq!(Lang::resolve("fr"), Lang::Fr);
        assert_eq!(Lang::resolve("FR-FR"), Lang::Fr);
        assert_eq!(Lang::resolve("fr-CA"), Lang::Fr);
        assert_eq!(Lang::resolve("en"), Lang::En);
        assert_eq!(Lang::resolve("en-US"), Lang::En);
        assert_eq!(Lang::resolve("en-AU"), Lang::En);
        assert_eq!(Lang::Fr.as_code(), "fr");
        assert_eq!(Lang::En.as_code(), "en");
    }

    #[test]
    fn strings_return_non_empty_labels() {
        for lang in [Lang::Fr, Lang::En] {
            let s = strings(lang);
            assert!(!s.tab_control.is_empty());
            assert!(!s.tab_fans.is_empty());
            assert!(!s.tab_system.is_empty());
            assert!(!s.omen_key_label.is_empty());
            assert!(!s.gpu_wake_btn.is_empty());
            assert!(!s.wmi_diag_btn.is_empty());
        }
    }
}
