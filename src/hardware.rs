use serde::Serialize;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_SizeW, CM_Locate_DevNodeW,
    CM_GETIDLIST_FILTER_PRESENT, CM_LOCATE_DEVNODE_NORMAL, CR_SUCCESS,
};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const BIOS_KEY: &str = "HARDWARE\\DESCRIPTION\\System\\BIOS";
const CPU0_KEY: &str = "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0";
const DISPLAY_CLASS_KEY: &str =
    "SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PowerSource {
    Ac,
    Battery,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct PowerStatusInfo {
    pub source: PowerSource,
    pub battery_pct: Option<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HardwareInfo {
    pub manufacturer: String,
    pub model: String,
    pub board_id: String,
    pub bios_version: String,
    pub bios_date: String,
    pub cpu_name: String,
    pub gpu_name: Option<String>,
    pub gpu_short_name: String,
    pub igpu_name: Option<String>,
    pub ram_total_gb: f32,
    pub is_laptop: bool,
    pub is_hp: bool,
    pub nvidia_pci_instance: Option<String>,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn read_reg_sz(subkey: &str, value_name: &str) -> Option<String> {
    let wide_key = to_wide_null(subkey);
    let wide_val = to_wide_null(value_name);
    let mut hkey = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide_key.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }

    let mut reg_type = REG_SZ;
    let mut byte_len: u32 = 0;
    let q1 = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(wide_val.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut byte_len),
        )
    };
    if q1 != ERROR_SUCCESS || byte_len == 0 || reg_type != REG_SZ {
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        return None;
    }

    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let q2 = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(wide_val.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if q2 != ERROR_SUCCESS {
        return None;
    }

    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    (!text.is_empty()).then_some(text)
}

pub fn read_ram_total_gb() -> f32 {
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_err() {
        return 0.0;
    }
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    (mem.ullTotalPhys as f64 / GIB) as f32
}

pub fn read_power_status() -> PowerStatusInfo {
    let mut sps = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut sps) }.is_err() {
        return PowerStatusInfo {
            source: PowerSource::Unknown,
            battery_pct: None,
        };
    }

    let source = match sps.ACLineStatus {
        1 => PowerSource::Ac,
        0 => PowerSource::Battery,
        _ => PowerSource::Unknown,
    };

    // 255 = unknown, BatteryFlag 128 = no system battery.
    let no_battery = (sps.BatteryFlag & 128) != 0;
    let battery_pct = if !no_battery && sps.BatteryLifePercent <= 100 {
        Some(sps.BatteryLifePercent)
    } else {
        None
    };

    PowerStatusInfo {
        source,
        battery_pct,
    }
}

pub fn clean_cpu_name(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn shorten_gpu_name(raw: &str) -> String {
    let cleaned = raw
        .replace("NVIDIA", "")
        .replace("GeForce", "")
        .replace("Laptop GPU", "")
        .replace("AMD", "")
        .replace("(TM)", "")
        .replace("(R)", "")
        .replace("with Radeon Graphics", "");
    let compact = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        "GPU".to_string()
    } else {
        compact
    }
}

pub fn is_hp_manufacturer(manufacturer: &str, model: &str) -> bool {
    let m = manufacturer.to_ascii_lowercase();
    let p = model.to_ascii_lowercase();
    m.contains("hp")
        || m.contains("hewlett")
        || p.contains("victus")
        || p.contains("omen")
        || p.contains("pavilion")
}

/// Enumerates present display adapter class subkeys (`0000`..`0015`) to distinguish
/// NVIDIA/discrete adapters from integrated AMD/Intel adapters without invoking WMI.
fn detect_display_adapters() -> (Option<String>, Option<String>) {
    let mut dgpu: Option<String> = None;
    let mut igpu: Option<String> = None;

    for idx in 0..16 {
        let subkey = format!("{DISPLAY_CLASS_KEY}\\{idx:04}");
        let Some(desc) = read_reg_sz(&subkey, "DriverDesc") else {
            continue;
        };
        let matching_id = read_reg_sz(&subkey, "MatchingDeviceId")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let desc_low = desc.to_ascii_lowercase();

        if matching_id.contains("ven_10de") || desc_low.contains("nvidia") {
            if dgpu.is_none() {
                dgpu = Some(desc);
            }
        } else if matching_id.contains("ven_1002")
            || matching_id.contains("ven_8086")
            || desc_low.contains("radeon")
            || desc_low.contains("intel")
        {
            // Prefer keeping an existing discrete AMD/Intel description separate from iGPU.
            if desc_low.contains("rx ") && !desc_low.contains("graphics") && dgpu.is_none() {
                dgpu = Some(desc);
            } else if igpu.is_none() {
                igpu = Some(desc);
            }
        }
    }

    (dgpu, igpu)
}

/// Dynamically discovers the first present NVIDIA PCI display device instance ID via SetupAPI.
/// Returns `None` cleanly on systems without an NVIDIA dGPU.
pub fn find_nvidia_pci_instance() -> Option<String> {
    let mut len: u32 = 0;
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, None, CM_GETIDLIST_FILTER_PRESENT) }
        != CR_SUCCESS
        || len == 0
    {
        return None;
    }
    let mut raw = vec![0u16; len as usize];
    if unsafe { CM_Get_Device_ID_ListW(None, &mut raw, CM_GETIDLIST_FILTER_PRESENT) } != CR_SUCCESS
    {
        return None;
    }
    for slice in raw.split(|&c| c == 0) {
        if slice.is_empty() {
            continue;
        }
        let id = String::from_utf16_lossy(slice);
        let low = id.to_ascii_lowercase();
        if low.starts_with("pci\\ven_10de&") && !low.contains("cc_0403") {
            let wide = to_wide_null(&id);
            let mut devinst: u32 = 0;
            let cr = unsafe {
                CM_Locate_DevNodeW(&mut devinst, PCWSTR(wide.as_ptr()), CM_LOCATE_DEVNODE_NORMAL)
            };
            if cr == CR_SUCCESS && devinst != 0 {
                // Verify it's not an NVIDIA HDA audio function by excluding common audio class/desc.
                if let Some(sub) = find_display_match_for_id(&low) {
                    if sub {
                        return Some(id);
                    }
                }
            }
        }
    }
    None
}

fn find_display_match_for_id(instance_low: &str) -> Option<bool> {
    // Check if the PCI vendor/device ID pair appears under the Display adapter class.
    let dev_part = instance_low
        .split('&')
        .find(|seg| seg.starts_with("dev_"))?;
    for idx in 0..16 {
        let subkey = format!("{DISPLAY_CLASS_KEY}\\{idx:04}");
        if let Some(mid) = read_reg_sz(&subkey, "MatchingDeviceId") {
            let mid_low = mid.to_ascii_lowercase();
            if mid_low.contains("ven_10de") && mid_low.contains(dev_part) {
                return Some(true);
            }
        }
    }
    Some(false)
}

/// Fast unprivileged hardware detection via Windows Registry, SetupAPI, and kernel32.
/// Zero WMI queries, zero hardcoded machine names or PCI paths.
pub fn detect_hardware() -> HardwareInfo {
    let manufacturer =
        read_reg_sz(BIOS_KEY, "SystemManufacturer").unwrap_or_else(|| "PC".to_string());
    let model = read_reg_sz(BIOS_KEY, "SystemProductName").unwrap_or_else(|| "Windows PC".to_string());
    let board_id = read_reg_sz(BIOS_KEY, "BaseBoardProduct").unwrap_or_else(|| "—".to_string());
    let bios_version = read_reg_sz(BIOS_KEY, "BIOSVersion").unwrap_or_else(|| "—".to_string());
    let bios_date = read_reg_sz(BIOS_KEY, "BIOSReleaseDate").unwrap_or_else(|| "—".to_string());
    let cpu_name = read_reg_sz(CPU0_KEY, "ProcessorNameString")
        .map(|s| clean_cpu_name(&s))
        .unwrap_or_else(|| "CPU".to_string());

    let (gpu_name, igpu_name) = detect_display_adapters();
    let gpu_short_name = gpu_name
        .as_deref()
        .or(igpu_name.as_deref())
        .map(shorten_gpu_name)
        .unwrap_or_else(|| "GPU".to_string());

    let ram_total_gb = read_ram_total_gb();
    let power = read_power_status();
    let is_laptop = power.battery_pct.is_some()
        || model.to_ascii_lowercase().contains("laptop")
        || model.to_ascii_lowercase().contains("victus")
        || model.to_ascii_lowercase().contains("omen");
    let is_hp = is_hp_manufacturer(&manufacturer, &model);
    let nvidia_pci_instance = find_nvidia_pci_instance();

    HardwareInfo {
        manufacturer,
        model,
        board_id,
        bios_version,
        bios_date,
        cpu_name,
        gpu_name,
        gpu_short_name,
        igpu_name,
        ram_total_gb,
        is_laptop,
        is_hp,
        nvidia_pci_instance,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shorten_gpu_handles_nvidia_amd_and_empty() {
        assert_eq!(
            shorten_gpu_name("NVIDIA GeForce RTX 4070 Laptop GPU"),
            "RTX 4070"
        );
        assert_eq!(
            shorten_gpu_name("NVIDIA GeForce RTX 3050 Ti Laptop GPU"),
            "RTX 3050 Ti"
        );
        assert_eq!(shorten_gpu_name("AMD Radeon(TM) Graphics"), "Radeon Graphics");
        assert_eq!(shorten_gpu_name("   "), "GPU");
    }

    #[test]
    fn clean_cpu_trims_trailing_and_double_spaces() {
        assert_eq!(
            clean_cpu_name("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics     "),
            "AMD Ryzen 7 7840HS w/ Radeon 780M Graphics"
        );
    }

    #[test]
    fn hp_detection_covers_victus_and_omen() {
        assert!(is_hp_manufacturer("HP", "Victus by HP Gaming Laptop 16"));
        assert!(is_hp_manufacturer("Hewlett-Packard", "OMEN 16"));
        assert!(!is_hp_manufacturer("Lenovo", "Legion 5"));
    }
}
