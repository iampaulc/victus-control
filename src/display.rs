use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsW, EnumDisplaySettingsW, CDS_TYPE, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
    DM_DISPLAYFREQUENCY, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE,
};

const MIN_REFRESH_HZ: u32 = 48;

fn new_devmode() -> DEVMODEW {
    DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    }
}

fn current_mode() -> Option<DEVMODEW> {
    let mut dm = new_devmode();
    if unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool() {
        Some(dm)
    } else {
        None
    }
}

pub fn filter_and_sort_rates(mut raw: Vec<u32>) -> Vec<u32> {
    raw.retain(|&hz| hz >= MIN_REFRESH_HZ);
    raw.sort_unstable();
    raw.dedup();
    raw
}

/// Returns the primary display's active refresh rate in Hz.
pub fn current_refresh_hz() -> Option<u32> {
    let dm = current_mode()?;
    (dm.dmDisplayFrequency >= MIN_REFRESH_HZ).then_some(dm.dmDisplayFrequency)
}

/// Returns unique sorted refresh rates (`>= 48 Hz`) supported at the primary monitor's
/// current resolution and color depth.
pub fn supported_refresh_hz() -> Vec<u32> {
    let Some(cur) = current_mode() else {
        return Vec::new();
    };
    let mut rates = Vec::new();
    let mut idx: u32 = 0;
    loop {
        let mut dm = new_devmode();
        if !unsafe { EnumDisplaySettingsW(None, ENUM_DISPLAY_SETTINGS_MODE(idx), &mut dm) }
            .as_bool()
        {
            break;
        }
        if dm.dmPelsWidth == cur.dmPelsWidth
            && dm.dmPelsHeight == cur.dmPelsHeight
            && dm.dmBitsPerPel == cur.dmBitsPerPel
            && dm.dmDisplayFrequency >= MIN_REFRESH_HZ
        {
            rates.push(dm.dmDisplayFrequency);
        }
        idx += 1;
    }
    filter_and_sort_rates(rates)
}

/// Safely switches the primary display's refresh rate at its current resolution & bpp.
/// Validates the target Hz against `supported_refresh_hz()` before calling `ChangeDisplaySettingsW`.
pub fn set_refresh_hz(hz: u32) -> Result<(), String> {
    let Some(mut cur) = current_mode() else {
        return Err("Mode d'affichage courant indisponible".to_string());
    };
    if cur.dmDisplayFrequency == hz {
        return Ok(());
    }
    let supported = supported_refresh_hz();
    if !supported.contains(&hz) {
        return Err(format!(
            "Fréquence {hz} Hz non supportée à {}×{} (disponibles : {:?})",
            cur.dmPelsWidth, cur.dmPelsHeight, supported
        ));
    }

    cur.dmDisplayFrequency = hz;
    cur.dmFields = DM_DISPLAYFREQUENCY;
    let res = unsafe { ChangeDisplaySettingsW(Some(&cur), CDS_TYPE(0)) };
    if res == DISP_CHANGE_SUCCESSFUL {
        Ok(())
    } else {
        Err(format!("ChangeDisplaySettingsW échoué (code {})", res.0))
    }
}

/// Picks the preferred battery refresh rate: explicit override if supported, else 60 Hz if
/// supported, else lowest supported rate.
pub fn pick_battery_refresh_hz(preferred: Option<u32>, supported: &[u32]) -> Option<u32> {
    if let Some(hz) = preferred {
        if supported.contains(&hz) {
            return Some(hz);
        }
    }
    if supported.contains(&60) {
        Some(60)
    } else {
        supported.first().copied()
    }
}

/// Picks the preferred AC refresh rate: explicit override if supported, else highest supported.
pub fn pick_ac_refresh_hz(preferred: Option<u32>, supported: &[u32]) -> Option<u32> {
    if let Some(hz) = preferred {
        if supported.contains(&hz) {
            return Some(hz);
        }
    }
    supported.last().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_and_sort_dedups_and_drops_low_rates() {
        let out = filter_and_sort_rates(vec![144, 60, 30, 144, 48, 0, 60, 165]);
        assert_eq!(out, vec![48, 60, 144, 165]);
    }

    #[test]
    fn pick_ac_and_battery_rates() {
        let rates = vec![60, 144];
        assert_eq!(pick_ac_refresh_hz(None, &rates), Some(144));
        assert_eq!(pick_ac_refresh_hz(Some(60), &rates), Some(60));
        assert_eq!(pick_ac_refresh_hz(Some(240), &rates), Some(144));

        assert_eq!(pick_battery_refresh_hz(None, &rates), Some(60));
        assert_eq!(pick_battery_refresh_hz(None, &[90, 120]), Some(90));
        assert_eq!(pick_battery_refresh_hz(Some(144), &rates), Some(144));
        assert_eq!(pick_ac_refresh_hz(None, &[]), None);
    }
}
