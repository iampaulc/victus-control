use crate::telemetry::is_dgpu_sleeping_d3;
use serde::Serialize;
use std::ffi::c_void;
use windows::core::{w, PCSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, FreeLibrary};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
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

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvmlProcessInfoV3 {
    pid: u32,
    used_gpu_memory: u64,
    gpu_instance_id: u32,
    compute_instance_id: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvmlProcessInfoV2 {
    pid: u32,
    used_gpu_memory: u64,
}

const NVML_ERROR_INSUFFICIENT_SIZE: i32 = 7;

type FnNvmlInit = unsafe extern "C" fn() -> i32;
type FnNvmlShutdown = unsafe extern "C" fn() -> i32;
type FnNvmlGetHandleByIndex = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type FnNvmlGetProcsV3 = unsafe extern "C" fn(*mut c_void, *mut u32, *mut NvmlProcessInfoV3) -> i32;
type FnNvmlGetProcsV2 = unsafe extern "C" fn(*mut c_void, *mut u32, *mut NvmlProcessInfoV2) -> i32;

fn resolve_process_name(pid: u32) -> String {
    if pid == 0 {
        return "System".to_string();
    }
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return format!("PID {pid}");
        };
        let mut buf = vec![0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return format!("PID {pid}");
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        full.rsplit(['\\', '/'])
            .next()
            .unwrap_or(&full)
            .to_string()
    }
}

fn mem_bytes_to_mb(raw: u64) -> Option<u64> {
    // NVML reports u64::MAX when memory usage is unavailable on WDDM.
    if raw == u64::MAX || raw == 0 {
        None
    } else {
        Some(raw / (1024 * 1024))
    }
}

fn query_nvml_list_v3(device: *mut c_void, func: FnNvmlGetProcsV3) -> Vec<(u32, Option<u64>)> {
    let mut count: u32 = 32;
    let mut items = vec![NvmlProcessInfoV3::default(); count as usize];
    let mut rc = unsafe { func(device, &mut count, items.as_mut_ptr()) };
    if rc == NVML_ERROR_INSUFFICIENT_SIZE && count > 0 && count <= 512 {
        items.resize(count as usize, NvmlProcessInfoV3::default());
        rc = unsafe { func(device, &mut count, items.as_mut_ptr()) };
    }
    if rc != 0 {
        return Vec::new();
    }
    items
        .into_iter()
        .take(count as usize)
        .map(|p| (p.pid, mem_bytes_to_mb(p.used_gpu_memory)))
        .collect()
}

fn query_nvml_list_v2(device: *mut c_void, func: FnNvmlGetProcsV2) -> Vec<(u32, Option<u64>)> {
    let mut count: u32 = 32;
    let mut items = vec![NvmlProcessInfoV2::default(); count as usize];
    let mut rc = unsafe { func(device, &mut count, items.as_mut_ptr()) };
    if rc == NVML_ERROR_INSUFFICIENT_SIZE && count > 0 && count <= 512 {
        items.resize(count as usize, NvmlProcessInfoV2::default());
        rc = unsafe { func(device, &mut count, items.as_mut_ptr()) };
    }
    if rc != 0 {
        return Vec::new();
    }
    items
        .into_iter()
        .take(count as usize)
        .map(|p| (p.pid, mem_bytes_to_mb(p.used_gpu_memory)))
        .collect()
}

/// Strictly on-demand inspection of which processes currently hold the NVIDIA dGPU awake.
/// Checks PnP cached `D3` state FIRST and NEVER wakes a sleeping GPU.
pub fn inspect_gpu_processes() -> GpuWakeReport {
    match is_dgpu_sleeping_d3() {
        Some(true) => return GpuWakeReport::SleepingD3,
        None => return GpuWakeReport::Unavailable,
        Some(false) => {}
    }

    unsafe {
        let Ok(module) = LoadLibraryW(w!("nvml.dll")) else {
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
        let Some(get_handle) = opt_sym!(b"nvmlDeviceGetHandleByIndex_v2\0", FnNvmlGetHandleByIndex)
        else {
            let _ = FreeLibrary(module);
            return GpuWakeReport::Unavailable;
        };

        if init() != 0 {
            let _ = FreeLibrary(module);
            return GpuWakeReport::Unavailable;
        }
        let mut device: *mut c_void = std::ptr::null_mut();
        if get_handle(0, &mut device) != 0 || device.is_null() {
            let _ = shutdown();
            let _ = FreeLibrary(module);
            return GpuWakeReport::Unavailable;
        }

        let mut raw_entries: Vec<(u32, Option<u64>)> = Vec::new();
        if let Some(gfx_v3) = opt_sym!(b"nvmlDeviceGetGraphicsRunningProcesses_v3\0", FnNvmlGetProcsV3)
        {
            raw_entries.extend(query_nvml_list_v3(device, gfx_v3));
        } else if let Some(gfx_v2) =
            opt_sym!(b"nvmlDeviceGetGraphicsRunningProcesses_v2\0", FnNvmlGetProcsV2)
        {
            raw_entries.extend(query_nvml_list_v2(device, gfx_v2));
        }

        if let Some(cmp_v3) = opt_sym!(b"nvmlDeviceGetComputeRunningProcesses_v3\0", FnNvmlGetProcsV3)
        {
            raw_entries.extend(query_nvml_list_v3(device, cmp_v3));
        } else if let Some(cmp_v2) =
            opt_sym!(b"nvmlDeviceGetComputeRunningProcesses_v2\0", FnNvmlGetProcsV2)
        {
            raw_entries.extend(query_nvml_list_v2(device, cmp_v2));
        }

        let _ = shutdown();
        let _ = FreeLibrary(module);

        // Deduplicate by PID, preserving the largest reported VRAM footprint.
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
    fn mem_bytes_to_mb_handles_wddm_sentinel() {
        assert_eq!(mem_bytes_to_mb(u64::MAX), None);
        assert_eq!(mem_bytes_to_mb(0), None);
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
