use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APP_VALUE_NAME: &str = "VictusControl";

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
        return Err(format!("Ouverture clé Run HKCU échouée (code {})", status.0));
    }

    let result = if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| format!("Chemin exécutable introuvable : {e}"))?;
        let command = format!("\"{}\" --minimized", exe.display());
        let wide = to_wide_null(&command);
        let bytes = unsafe {
            std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2)
        };
        let err = unsafe {
            RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), 0, REG_SZ, Some(bytes))
        };
        if err == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("Écriture clé Run HKCU échouée (code {})", err.0))
        }
    } else {
        let err = unsafe { RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr())) };
        if err == ERROR_SUCCESS || err == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(format!("Suppression clé Run HKCU échouée (code {})", err.0))
        }
    };

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    result
}
