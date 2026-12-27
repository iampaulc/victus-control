use serde::Serialize;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_PropertyW, CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_SizeW,
    CM_Locate_DevNodeW, CM_GETIDLIST_FILTER_CLASS, CM_GETIDLIST_FILTER_PRESENT,
    CM_LOCATE_DEVNODE_NORMAL, CR_BUFFER_SMALL, CR_SUCCESS,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_Address, DEVPKEY_Device_BusNumber, DEVPROPTYPE,
};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    REG_MULTI_SZ, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const BIOS_KEY: &str = "HARDWARE\\DESCRIPTION\\System\\BIOS";
const CPU0_KEY: &str = "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0";
const DISPLAY_CLASS_KEY: &str =
    "SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}";
const GUID_DISPLAY_CLASS_STR: &str = "{4d36e968-e325-11ce-bfc1-08002be10318}";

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

fn read_reg_str_or_multi_sz(subkey: &str, value_name: &str) -> Option<String> {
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

    let mut reg_type = REG_VALUE_TYPE::default();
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
    if q1 != ERROR_SUCCESS || byte_len == 0 || (reg_type != REG_SZ && reg_type != REG_MULTI_SZ) {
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
    if q2 != ERROR_SUCCESS || (reg_type != REG_SZ && reg_type != REG_MULTI_SZ) {
        return None;
    }

    let u16_len = (byte_len as usize / 2).min(buf.len());
    let slice = &buf[..u16_len];

    let text = if reg_type == REG_MULTI_SZ {
        slice
            .split(|&c| c == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf16_lossy(part).trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" / ")
    } else {
        let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        String::from_utf16_lossy(&slice[..end]).trim().to_string()
    };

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

fn replace_ascii_ci(input: &str, needle: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let low = input.to_ascii_lowercase();
    let n_low = needle.to_ascii_lowercase();
    let mut idx = 0;
    while let Some(pos) = low[idx..].find(&n_low) {
        let abs = idx + pos;
        out.push_str(&input[idx..abs]);
        idx = abs + needle.len();
    }
    out.push_str(&input[idx..]);
    out
}

pub fn shorten_gpu_name(raw: &str) -> String {
    let mut s = raw.to_string();
    for token in [
        "NVIDIA",
        "GeForce",
        "Laptop GPU",
        "AMD",
        "(TM)",
        "(R)",
        "with Radeon Graphics",
    ] {
        s = replace_ascii_ci(&s, token);
    }
    let compact = s.split_whitespace().collect::<Vec<_>>().join(" ");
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

pub fn is_laptop_model(model: &str, has_battery: bool) -> bool {
    if has_battery {
        return true;
    }
    let low = model.to_ascii_lowercase();
    if ["25l", "30l", "40l", "45l", "desktop"]
        .iter()
        .any(|d| low.contains(d))
    {
        return false;
    }
    low.contains("laptop") || low.contains("victus") || low.contains("notebook")
}

fn detect_display_adapters() -> (Option<String>, Option<String>) {
    let mut dgpu: Option<String> = None;
    let mut igpu: Option<String> = None;

    for idx in 0..32 {
        let subkey = format!("{DISPLAY_CLASS_KEY}\\{idx:04}");
        let Some(desc) = read_reg_str_or_multi_sz(&subkey, "DriverDesc") else {
            continue;
        };
        let matching_id = read_reg_str_or_multi_sz(&subkey, "MatchingDeviceId")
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
            let looks_discrete = (desc_low.contains("rx ") && !desc_low.contains("graphics"))
                || desc_low.contains("arc(tm) a")
                || desc_low.contains("arc a");
            if looks_discrete && dgpu.is_none() {
                dgpu = Some(desc);
            } else if igpu.is_none() {
                igpu = Some(desc);
            }
        }
    }

    (dgpu, igpu)
}

/// Dynamically discovers the first present NVIDIA PCI Display-class device instance ID
/// via SetupAPI (`GUID_DEVCLASS_DISPLAY` filter + `CR_BUFFER_SMALL` retry loop).
pub fn find_nvidia_pci_instance() -> Option<String> {
    let filter = to_wide_null(GUID_DISPLAY_CLASS_STR);
    let flags = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    let mut raw: Vec<u16> = Vec::new();

    for _ in 0..4 {
        let mut len: u32 = 0;
        if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, PCWSTR(filter.as_ptr()), flags) }
            != CR_SUCCESS
            || len == 0
        {
            return None;
        }
        raw.resize((len as usize) + 64, 0);
        let cr =
            unsafe { CM_Get_Device_ID_ListW(PCWSTR(filter.as_ptr()), &mut raw, flags) };
        if cr == CR_SUCCESS {
            break;
        }
        if cr != CR_BUFFER_SMALL {
            return None;
        }
    }

    for slice in raw.split(|&c| c == 0) {
        if slice.is_empty() {
            continue;
        }
        let id = String::from_utf16_lossy(slice);
        if id.to_ascii_lowercase().starts_with("pci\\ven_10de&") {
            let wide = to_wide_null(&id);
            let mut devinst: u32 = 0;
            let cr = unsafe {
                CM_Locate_DevNodeW(&mut devinst, PCWSTR(wide.as_ptr()), CM_LOCATE_DEVNODE_NORMAL)
            };
            if cr == CR_SUCCESS && devinst != 0 {
                return Some(id);
            }
        }
    }
    None
}

/// Reads the NVIDIA dGPU's PCI bus/device/function address (`"0000:01:00.0"`) for NVML matching.
pub(crate) fn read_devinst_pci_bus_id(devinst: u32) -> Option<String> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut bus_bytes = [0u8; 4];
    let mut bus_len = 4u32;
    let cr_bus = unsafe {
        CM_Get_DevNode_PropertyW(
            devinst,
            &DEVPKEY_Device_BusNumber,
            &mut prop_type,
            Some(bus_bytes.as_mut_ptr()),
            &mut bus_len,
            0,
        )
    };
    let mut addr_bytes = [0u8; 4];
    let mut addr_len = 4u32;
    let cr_addr = unsafe {
        CM_Get_DevNode_PropertyW(
            devinst,
            &DEVPKEY_Device_Address,
            &mut prop_type,
            Some(addr_bytes.as_mut_ptr()),
            &mut addr_len,
            0,
        )
    };
    if cr_bus != CR_SUCCESS || cr_addr != CR_SUCCESS {
        return None;
    }
    let bus = u32::from_ne_bytes(bus_bytes);
    let addr = u32::from_ne_bytes(addr_bytes);
    let dev = (addr >> 16) & 0x1F;
    let func = addr & 0x07;
    Some(format!("0000:{bus:02x}:{dev:02x}.{func}"))
}

/// Fast unprivileged hardware detection via Windows Registry, SetupAPI, and kernel32.
pub fn detect_hardware() -> HardwareInfo {
    let _ = GUID::zeroed();
    let manufacturer =
        read_reg_str_or_multi_sz(BIOS_KEY, "SystemManufacturer").unwrap_or_else(|| "PC".to_string());
    let model =
        read_reg_str_or_multi_sz(BIOS_KEY, "SystemProductName").unwrap_or_else(|| "Windows PC".to_string());
    let board_id =
        read_reg_str_or_multi_sz(BIOS_KEY, "BaseBoardProduct").unwrap_or_else(|| "—".to_string());
    let bios_version =
        read_reg_str_or_multi_sz(BIOS_KEY, "BIOSVersion").unwrap_or_else(|| "—".to_string());
    let bios_date =
        read_reg_str_or_multi_sz(BIOS_KEY, "BIOSReleaseDate").unwrap_or_else(|| "—".to_string());
    let cpu_name = read_reg_str_or_multi_sz(CPU0_KEY, "ProcessorNameString")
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
    let is_laptop = is_laptop_model(&model, power.battery_pct.is_some());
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
            shorten_gpu_name("Nvidia GeForce RTX 3050 Ti laptop gpu"),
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
    fn hp_and_laptop_detection() {
        assert!(is_hp_manufacturer("HP", "Victus by HP Gaming Laptop 16"));
        assert!(is_hp_manufacturer("Hewlett-Packard", "OMEN 16"));
        assert!(!is_hp_manufacturer("Lenovo", "Legion 5"));

        assert!(is_laptop_model("OMEN 16", true));
        assert!(!is_laptop_model("OMEN 45L Gaming Desktop", false));
    }
}
