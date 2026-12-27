use crate::power::PowerMode;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

pub const MAX_PROFILES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppProfile {
    pub name: String,
    pub exe: String,
    pub mode: PowerMode,
    #[serde(default)]
    pub refresh_hz: Option<u32>,
}

/// Normalizes an executable name to a safe lowercase basename (e.g. `C:\Games\App.EXE` -> `app.exe`).
pub fn normalize_exe_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('"');
    let base = trimmed.rsplit(['\\', '/']).next()?.trim().to_ascii_lowercase();
    if base.is_empty() || base.len() > 128 {
        return None;
    }
    if base.contains([':', '*', '?', '<', '>', '|']) {
        return None;
    }
    let normalized = if base.ends_with(".exe") {
        base
    } else {
        format!("{base}.exe")
    };
    if normalized == ".exe" {
        return None;
    }
    Some(normalized)
}

/// Sanitizes and deduplicates user-configured app profiles (capped to `MAX_PROFILES`).
pub fn sanitize_profiles(profiles: &[AppProfile]) -> Vec<AppProfile> {
    let mut out: Vec<AppProfile> = Vec::with_capacity(profiles.len().min(MAX_PROFILES));
    for p in profiles {
        if out.len() >= MAX_PROFILES {
            break;
        }
        let Some(exe) = normalize_exe_name(&p.exe) else {
            continue;
        };
        if out.iter().any(|existing| existing.exe == exe) {
            continue;
        }
        let name = p.name.trim();
        let clean_name = if name.is_empty() {
            exe.trim_end_matches(".exe").to_string()
        } else {
            name.chars().take(48).collect()
        };
        let refresh_hz = p.refresh_hz.filter(|&hz| (48..=480).contains(&hz));
        out.push(AppProfile {
            name: clean_name,
            exe,
            mode: p.mode,
            refresh_hz,
        });
    }
    out
}

/// Lightweight process-list scan using `CreateToolhelp32Snapshot` (zero WMI / zero subprocesses).
/// Returns the first matching configured profile currently running.
pub fn find_running_profile(profiles: &[AppProfile]) -> Option<AppProfile> {
    if profiles.is_empty() {
        return None;
    }
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut matched: Option<AppProfile> = None;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_ascii_lowercase();
                if let Some(p) = profiles.iter().find(|p| p.exe == exe_name) {
                    matched = Some(p.clone());
                    break;
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        matched
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_exe_strips_paths_and_appends_extension() {
        assert_eq!(
            normalize_exe_name(r#"  "C:\Games\Cyberpunk\Cyberpunk2077.EXE"  "#),
            Some("cyberpunk2077.exe".to_string())
        );
        assert_eq!(
            normalize_exe_name("minecraft"),
            Some("minecraft.exe".to_string())
        );
        assert_eq!(normalize_exe_name(""), None);
        assert_eq!(normalize_exe_name("bad*name.exe"), None);
    }

    #[test]
    fn sanitize_profiles_dedups_and_clamps_hz() {
        let input = vec![
            AppProfile {
                name: "Game A".into(),
                exe: "GameA.EXE".into(),
                mode: PowerMode::PerfMax,
                refresh_hz: Some(144),
            },
            AppProfile {
                name: "Dup".into(),
                exe: "gamea.exe".into(),
                mode: PowerMode::Silence,
                refresh_hz: Some(60),
            },
            AppProfile {
                name: "".into(),
                exe: "BadHz".into(),
                mode: PowerMode::Balanced,
                refresh_hz: Some(12),
            },
        ];
        let clean = sanitize_profiles(&input);
        assert_eq!(clean.len(), 2);
        assert_eq!(clean[0].exe, "gamea.exe");
        assert_eq!(clean[0].refresh_hz, Some(144));
        assert_eq!(clean[1].name, "badhz");
        assert_eq!(clean[1].refresh_hz, None);
    }
}
