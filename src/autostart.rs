use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::process::Command;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APP_VALUE_NAME: &str = "VictusControl";
const TASK_NAME: &str = "VictusControl";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn is_autostart_enabled() -> bool {
    let subkey = to_wide_null(RUN_KEY_PATH);
    let val_name = to_wide_null(APP_VALUE_NAME);
    let mut hkey = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS {
        return false;
    }

    let mut data_len: u32 = 0;
    let query = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            None,
            Some(&mut data_len),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    query == ERROR_SUCCESS && data_len > 2
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    if enabled {
        // Avoid double-launch if the elevated Task Scheduler entry was active.
        let _ = set_admin_autostart_internal(false);
    }
    set_hkcu_run_internal(enabled)
}

fn set_hkcu_run_internal(enabled: bool) -> Result<(), String> {
    let subkey = to_wide_null(RUN_KEY_PATH);
    let val_name = to_wide_null(APP_VALUE_NAME);
    let mut hkey = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(format!("HKCU Run open failed (code {})", status.0));
    }

    let result = if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| format!("Executable path not found: {e}"))?;
        let command = format!("\"{}\" --minimized", exe.display());
        let wide = to_wide_null(&command);
        let bytes =
            unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
        let err = unsafe { RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), 0, REG_SZ, Some(bytes)) };
        if err == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("HKCU Run write failed (code {})", err.0))
        }
    } else {
        let err = unsafe { RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr())) };
        if err == ERROR_SUCCESS || err == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(format!("HKCU Run delete failed (code {})", err.0))
        }
    };

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    result
}

/// Checks whether the opt-in elevated logon scheduled task (`VictusControl`) exists.
pub fn is_admin_autostart_enabled() -> bool {
    Command::new("schtasks")
        .args(["/Query", "/TN", TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Configures opt-in elevated autostart via Task Scheduler (`ONLOGON /RL HIGHEST`) so users
/// who want WMI fan control at login avoid UAC prompts. Keeps `app.manifest` at `asInvoker`.
/// Disables the standard HKCU Run entry when enabling to prevent double-launches.
pub fn set_admin_autostart(enabled: bool) -> Result<(), String> {
    set_admin_autostart_internal(enabled)?;
    if enabled {
        let _ = set_hkcu_run_internal(false);
    }
    Ok(())
}

fn set_admin_autostart_internal(enabled: bool) -> Result<(), String> {
    if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| format!("Executable path not found: {e}"))?;
        let tr = format!("\"{}\" --minimized", exe.display());
        let output = Command::new("schtasks")
            .args([
                "/Create", "/TN", TASK_NAME, "/TR", &tr, "/SC", "ONLOGON", "/RL", "HIGHEST", "/F",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("schtasks create failed: {e}"))?;
        if output.status.success() {
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(if err.is_empty() {
                "Admin autostart requires elevation".to_string()
            } else {
                format!("schtasks failed: {err}")
            })
        }
    } else {
        let output = Command::new("schtasks")
            .args(["/Delete", "/TN", TASK_NAME, "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match output {
            Ok(_) => Ok(()),
            Err(e) => Err(format!("schtasks delete failed: {e}")),
        }
    }
}
