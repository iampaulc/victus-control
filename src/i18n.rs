use windows::Win32::Globalization::GetUserDefaultUILanguage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Fr,
    En,
}

impl Lang {
    pub fn detect_system() -> Self {
        // Primary language ID is in the low 10 bits; LANG_FRENCH = 0x0C.
        let primary = unsafe { GetUserDefaultUILanguage() } & 0x03FF;
        if primary == 0x0C {
            Self::Fr
        } else {
            Self::En
        }
    }

    pub fn resolve(pref: &str) -> Self {
        match pref.trim().to_ascii_lowercase().as_str() {
            "fr" | "fr-fr" | "french" => Self::Fr,
            "en" | "en-us" | "en-gb" | "english" => Self::En,
            _ => Self::detect_system(),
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

    pub opt_auto_power: &'static str,
    pub opt_auto_refresh: &'static str,
    pub opt_autostart: &'static str,
    pub opt_minimize_to_tray: &'static str,
    pub opt_hotkey: &'static str,
    pub btn_hide_tray: &'static str,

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

    pub tray_open: &'static str,
    pub tray_quit: &'static str,

    pub msg_safety_note: &'static str,
    pub msg_autostart_on: &'static str,
    pub msg_autostart_off: &'static str,
}

const FR: Strings = Strings {
    tab_control: "Contrôle",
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

    opt_auto_power: "Auto secteur / batterie",
    opt_auto_refresh: "Auto Hz secteur / batterie",
    opt_autostart: "Lancer au démarrage",
    opt_minimize_to_tray: "Réduire dans la zone de notification",
    opt_hotkey: "Raccourci Ctrl+Alt+V",
    btn_hide_tray: "Réduire",

    sys_model: "Modèle",
    sys_board: "Carte mère",
    sys_bios: "BIOS",
    sys_cpu: "Processeur",
    sys_dgpu: "GPU dédié",
    sys_igpu: "GPU intégré",
    sys_ram: "Mémoire",
    sys_scheme: "Plan Windows",
    sys_ec: "Sécurité EC",
    sys_ec_value: "Protégé · sans écriture brute",
    sys_not_detected: "Non détecté",
    sys_footer: "VictusControl v0.2.0 · Licence MIT",

    tray_open: "Ouvrir",
    tray_quit: "Quitter",

    msg_safety_note: "Mode sûr : aucune commande ventilateur 100 % ni écriture EC brute.",
    msg_autostart_on: "activé",
    msg_autostart_off: "désactivé",
};

const EN: Strings = Strings {
    tab_control: "Control",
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

    opt_auto_power: "Auto AC / battery mode",
    opt_auto_refresh: "Auto AC / battery Hz",
    opt_autostart: "Launch at startup",
    opt_minimize_to_tray: "Minimize to system tray",
    opt_hotkey: "Hotkey Ctrl+Alt+V",
    btn_hide_tray: "Minimize",

    sys_model: "Model",
    sys_board: "Motherboard",
    sys_bios: "BIOS",
    sys_cpu: "Processor",
    sys_dgpu: "Discrete GPU",
    sys_igpu: "Integrated GPU",
    sys_ram: "Memory",
    sys_scheme: "Windows plan",
    sys_ec: "EC safety",
    sys_ec_value: "Protected · no raw EC writes",
    sys_not_detected: "Not detected",
    sys_footer: "VictusControl v0.2.0 · MIT License",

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
        assert_eq!(Lang::resolve("en"), Lang::En);
        assert_eq!(Lang::resolve("en-US"), Lang::En);
        assert_eq!(Lang::Fr.as_code(), "fr");
        assert_eq!(Lang::En.as_code(), "en");
    }

    #[test]
    fn strings_return_non_empty_labels() {
        for lang in [Lang::Fr, Lang::En] {
            let s = strings(lang);
            assert!(!s.tab_control.is_empty());
            assert!(!s.tab_system.is_empty());
            assert!(!s.mode_silence.is_empty());
            assert!(!s.mode_balanced.is_empty());
            assert!(!s.mode_perf.is_empty());
            assert!(!s.sys_ec_value.is_empty());
        }
    }
}
