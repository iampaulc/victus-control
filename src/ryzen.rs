use crate::config::AppConfig;
use crate::hardware::detect_hardware;
use crate::hp_wmi::is_elevated;
use crate::power::PowerMode;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RYZENADJ_TIMEOUT: Duration = Duration::from_secs(5);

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

pub fn is_amd_ryzen_cpu(cpu_name: &str) -> bool {
    let low = cpu_name.to_ascii_lowercase();
    low.contains("amd") && low.contains("ryzen")
}

/// Looks for an opt-in user-installed `ryzenadj.exe` strictly next to `VictusControl.exe`
/// (avoids arbitrary `PATH` hijacking when running elevated). Never bundles unsigned drivers.
pub fn detect_ryzenadj() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let local = dir.join("ryzenadj.exe");
    local.is_file().then_some(local)
}

/// Applies safe clamped AMD APU limits via local `ryzenadj.exe` ONLY when explicitly enabled,
/// elevated, running on an AMD Ryzen CPU, and present beside the executable.
/// Enforces a 5 s timeout so SMU/driver locks can never hang the caller.
pub fn apply_apu_limits(mode: PowerMode, cfg: &AppConfig) -> Result<bool, String> {
    if !cfg.ryzen_limits_enabled || !is_elevated() {
        return Ok(false);
    }
    let Some(bin) = detect_ryzenadj() else {
        return Ok(false);
    };
    let hw = detect_hardware();
    if !is_amd_ryzen_cpu(&hw.cpu_name) {
        return Err("RyzenAdj skipped: non-AMD Ryzen CPU".to_string());
    }

    let (stapm, fast, slow) = preset_mw(mode);
    let mut child = Command::new(bin)
        .args([
            format!("--stapm-limit={}", clamp_mw(stapm)),
            format!("--fast-limit={}", clamp_mw(fast)),
            format!("--slow-limit={}", clamp_mw(slow)),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ryzenadj launch failed: {e}"))?;

    let deadline = Instant::now() + RYZENADJ_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("ryzenadj timed out (5 s)".to_string());
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("ryzenadj wait failed: {e}"));
            }
        }
    };

    if status.success() {
        return Ok(true);
    }

    let mut stderr = String::new();
    let mut stdout = String::new();
    if let Some(mut s) = child.stderr.take() {
        let _ = s.read_to_string(&mut stderr);
    }
    if let Some(mut s) = child.stdout.take() {
        let _ = s.read_to_string(&mut stdout);
    }
    let msg = if !stderr.trim().is_empty() {
        stderr.trim()
    } else {
        stdout.trim()
    };
    Err(if msg.is_empty() {
        format!("ryzenadj exited with {status}")
    } else {
        format!("ryzenadj error: {msg}")
    })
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

    #[test]
    fn amd_ryzen_guard_filters_non_ryzen_cpus() {
        assert!(is_amd_ryzen_cpu("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics"));
        assert!(!is_amd_ryzen_cpu("Intel(R) Core(TM) i7-13700HX"));
        assert!(!is_amd_ryzen_cpu("AMD EPYC 7763"));
    }
}
