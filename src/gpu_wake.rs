use crate::telemetry::{
    load_nvml_system32, locate_nvidia_devinst_and_bus, is_dgpu_sleeping_d3, resolve_nvml_device,
};
use serde::Serialize;
use std::ffi::c_void;
use windows::core::PCSTR;
use windows::Win32::Foundation::{CloseHandle, FreeLibrary, ERROR_INSUFFICIENT_BUFFER};
use windows::Win32::System::LibraryLoader::GetProcAddress;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GpuProcessInfo {
    pub pid: u32,
    pub name: String,
    pub mem_mb: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state")]
pub enum GpuWakeReport {
    SleepingD3,
    Active { processes: Vec<GpuProcessInfo> },
    Unavailable,
}

/// Real `nvmlProcessInfo_v2_t` ABI (24 bytes): matches `nvmlDeviceGet*RunningProcesses_v2`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvmlProcessInfoV2 {
    pid: u32,
    used_gpu_memory: u64,
    gpu_instance_id: u32,
    compute_instance_id: u32,
}

/// Real `nvmlProcessInfo_v1_t` ABI (16 bytes): matches unversioned `nvmlDeviceGet*RunningProcesses`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvmlProcessInfoV1 {
    pid: u32,
    used_gpu_memory: u64,
}

const NVML_ERROR_INSUFFICIENT_SIZE: i32 = 7;

type FnNvmlInit = unsafe extern "C" fn() -> i32;
type FnNvmlShutdown = unsafe extern "C" fn() -> i32;
type FnNvmlGetProcsV2 = unsafe extern "C" fn(*mut c_void, *mut u32, *mut NvmlProcessInfoV2) -> i32;
type FnNvmlGetProcsV1 = unsafe extern "C" fn(*mut c_void, *mut u32, *mut NvmlProcessInfoV1) -> i32;

fn resolve_process_name(pid: u32) -> String {
    match pid {
        0 => return "System Idle Process".to_string(),
        4 => return "System".to_string(),
        _ => {}
    }
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return format!("PID {pid}");
        };
        let mut cap = 512usize;
        let mut result = format!("PID {pid}");
        for _ in 0..3 {
            let mut buf = vec![0u16; cap];
            let mut len = buf.len() as u32;
            match QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_FORMAT(0),
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
            ) {
                Ok(()) if len > 0 => {
                    let full = String::from_utf16_lossy(&buf[..len as usize]);
                    result = full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string();
                    break;
                }
                Err(e) if e.code().0 as u32 == ERROR_INSUFFICIENT_BUFFER.0 => {
                    cap *= 2;
                }
                _ => break,
            }
        }
        let _ = CloseHandle(handle);
        result
    }
}

/// Converts NVML memory bytes to MiB (`NVML_VALUE_NOT_AVAILABLE = u64::MAX` -> `None`).
pub fn mem_bytes_to_mb(raw: u64) -> Option<u64> {
    if raw == u64::MAX {
        None
    } else {
        Some(raw / (1024 * 1024))
    }
}

fn query_nvml_list_v2(device: *mut c_void, func: FnNvmlGetProcsV2) -> Vec<(u32, Option<u64>)> {
    let mut count: u32 = 32;
    for _ in 0..4 {
        let mut items = vec![NvmlProcessInfoV2::default(); count as usize];
        let rc = unsafe { func(device, &mut count, items.as_mut_ptr()) };
        if rc == 0 {
            return items
                .into_iter()
                .take(count as usize)
                .map(|p| (p.pid, mem_bytes_to_mb(p.used_gpu_memory)))
                .collect();
        }
        if rc == NVML_ERROR_INSUFFICIENT_SIZE && count > 0 && count <= 1024 {
            continue;
        }
        return Vec::new();
    }
    Vec::new()
}

fn query_nvml_list_v1(device: *mut c_void, func: FnNvmlGetProcsV1) -> Vec<(u32, Option<u64>)> {
    let mut count: u32 = 32;
    for _ in 0..4 {
        let mut items = vec![NvmlProcessInfoV1::default(); count as usize];
        let rc = unsafe { func(device, &mut count, items.as_mut_ptr()) };
        if rc == 0 {
            return items
                .into_iter()
                .take(count as usize)
                .map(|p| (p.pid, mem_bytes_to_mb(p.used_gpu_memory)))
                .collect();
        }
        if rc == NVML_ERROR_INSUFFICIENT_SIZE && count > 0 && count <= 1024 {
            continue;
        }
        return Vec::new();
    }
    Vec::new()
}

/// Strictly on-demand inspection of processes currently holding the NVIDIA dGPU awake.
/// Checks validated `D3` state FIRST and NEVER wakes a sleeping GPU.
pub fn inspect_gpu_processes() -> GpuWakeReport {
    match is_dgpu_sleeping_d3() {
        Some(true) => return GpuWakeReport::SleepingD3,
        None => return GpuWakeReport::Unavailable,
        Some(false) => {}
    }

    let pci_bus_id = locate_nvidia_devinst_and_bus().and_then(|(_, b)| b);

    unsafe {
        let Some(module) = load_nvml_system32() else {
            return GpuWakeReport::Unavailable;
        };

        macro_rules! opt_sym {
            ($name:expr, $ty:ty) => {
                GetProcAddress(module, PCSTR($name.as_ptr()))
                    .map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(f))
            };
        }

        let Some(init) = opt_sym!(b"nvmlInit_v2\0", FnNvmlInit) else {
            let _ = FreeLibrary(module);
            return GpuWakeReport::Unavailable;
        };
        let Some(shutdown) = opt_sym!(b"nvmlShutdown\0", FnNvmlShutdown) else {
            let _ = FreeLibrary(module);
            return GpuWakeReport::Unavailable;
        };

        if init() != 0 {
            let _ = FreeLibrary(module);
            return GpuWakeReport::Unavailable;
        }
        let Some(device) = resolve_nvml_device(module, pci_bus_id.as_deref()) else {
            let _ = shutdown();
            let _ = FreeLibrary(module);
            return GpuWakeReport::Unavailable;
        };

        let mut raw_entries: Vec<(u32, Option<u64>)> = Vec::new();
        if let Some(gfx_v2) =
            opt_sym!(b"nvmlDeviceGetGraphicsRunningProcesses_v2\0", FnNvmlGetProcsV2)
        {
            raw_entries.extend(query_nvml_list_v2(device, gfx_v2));
        } else if let Some(gfx_v1) =
            opt_sym!(b"nvmlDeviceGetGraphicsRunningProcesses\0", FnNvmlGetProcsV1)
        {
            raw_entries.extend(query_nvml_list_v1(device, gfx_v1));
        }

        if let Some(cmp_v2) =
            opt_sym!(b"nvmlDeviceGetComputeRunningProcesses_v2\0", FnNvmlGetProcsV2)
        {
            raw_entries.extend(query_nvml_list_v2(device, cmp_v2));
        } else if let Some(cmp_v1) =
            opt_sym!(b"nvmlDeviceGetComputeRunningProcesses\0", FnNvmlGetProcsV1)
        {
            raw_entries.extend(query_nvml_list_v1(device, cmp_v1));
        }

        let _ = shutdown();
        let _ = FreeLibrary(module);

        let mut dedup: Vec<(u32, Option<u64>)> = Vec::new();
        for (pid, mem) in raw_entries {
            if let Some(existing) = dedup.iter_mut().find(|(p, _)| *p == pid) {
                existing.1 = match (existing.1, mem) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
            } else {
                dedup.push((pid, mem));
            }
        }

        let mut processes: Vec<GpuProcessInfo> = dedup
            .into_iter()
            .map(|(pid, mem_mb)| GpuProcessInfo {
                pid,
                name: resolve_process_name(pid),
                mem_mb,
            })
            .collect();
        processes.sort_by_key(|a| std::cmp::Reverse(a.mem_mb.unwrap_or(0)));

        GpuWakeReport::Active { processes }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvml_process_info_abi_sizes_match_spec() {
        assert_eq!(std::mem::size_of::<NvmlProcessInfoV1>(), 16);
        assert_eq!(std::mem::size_of::<NvmlProcessInfoV2>(), 24);
    }

    #[test]
    fn mem_bytes_to_mb_handles_wddm_sentinel() {
        assert_eq!(mem_bytes_to_mb(u64::MAX), None);
        assert_eq!(mem_bytes_to_mb(0), Some(0));
        assert_eq!(mem_bytes_to_mb(240 * 1024 * 1024), Some(240));
    }

    #[test]
    fn wake_report_serializes_cleanly() {
        let sleeping = serde_json::to_string(&GpuWakeReport::SleepingD3).unwrap();
        assert!(sleeping.contains("SleepingD3"));

        let active = serde_json::to_string(&GpuWakeReport::Active {
            processes: vec![GpuProcessInfo {
                pid: 42,
                name: "app.exe".to_string(),
                mem_mb: Some(128),
            }],
        })
        .unwrap();
        assert!(active.contains("app.exe"));
    }
}
