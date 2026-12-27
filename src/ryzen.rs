use crate::config::AppConfig;
use crate::hp_wmi::is_elevated;
use crate::power::PowerMode;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Safe AMD APU power limits range in milliwatts (`10 W ..= 75 W`).
pub const MIN_APU_MW: u32 = 10_000;
pub const MAX_APU_MW: u32 = 75_000;

pub fn clamp_mw(val: u32) -> u32 {
    val.clamp(MIN_APU_MW, MAX_APU_MW)
}

/// Safe `(STAPM, Fast, Slow)` milliwatt targets per mode.
pub fn preset_mw(mode: PowerMode) -> (u32, u32, u32) {
    match mode {
        PowerMode::Silence => (15_000, 20_000, 18_000),
        PowerMode::Balanced => (35_000, 45_000, 40_000),
        PowerMode::PerfMax => (54_000, 65_000, 54_000),
    }
}

/// Looks for an opt-in user-installed `ryzenadj.exe` next to `VictusControl.exe` or on `PATH`.
/// VictusControl never bundles unsigned kernel drivers.
pub fn detect_ryzenadj() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let local = dir.join("ryzenadj.exe");
            if local.is_file() {
                return Some(local);
            }
        }
    }

    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join("ryzenadj.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Applies safe clamped AMD APU limits via external `ryzenadj.exe` ONLY when explicitly enabled,
/// elevated, and installed. Returns `Ok(false)` when skipped safely.
pub fn apply_apu_limits(mode: PowerMode, cfg: &AppConfig) -> Result<bool, String> {
    if !cfg.ryzen_limits_enabled || !is_elevated() {
        return Ok(false);
    }
    let Some(bin) = detect_ryzenadj() else {
        return Ok(false);
    };

    let (stapm, fast, slow) = preset_mw(mode);
    let stapm = clamp_mw(stapm);
    let fast = clamp_mw(fast);
    let slow = clamp_mw(slow);

    let output = Command::new(bin)
        .args([
            format!("--stapm-limit={stapm}"),
            format!("--fast-limit={fast}"),
            format!("--slow-limit={slow}"),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("ryzenadj execution failed: {e}"))?;

    if output.status.success() {
        Ok(true)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if stderr.is_empty() {
            format!("ryzenadj exited with {}", output.status)
        } else {
            format!("ryzenadj error: {stderr}")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apu_limits_are_clamped_and_ordered() {
        assert_eq!(clamp_mw(1_000), MIN_APU_MW);
        assert_eq!(clamp_mw(120_000), MAX_APU_MW);
        assert_eq!(clamp_mw(35_000), 35_000);

        let (s1, f1, sl1) = preset_mw(PowerMode::Silence);
        let (s2, f2, sl2) = preset_mw(PowerMode::Balanced);
        let (s3, f3, sl3) = preset_mw(PowerMode::PerfMax);
        assert!(s1 < s2 && s2 < s3);
        assert!(f1 < f2 && f2 < f3);
        assert!(sl1 < sl2 && sl2 < sl3);
        for v in [s1, f1, sl1, s2, f2, sl2, s3, f3, sl3] {
            assert!((MIN_APU_MW..=MAX_APU_MW).contains(&v));
        }
    }
}
