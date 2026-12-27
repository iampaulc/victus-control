use crate::hardware::{find_nvidia_pci_instance, read_power_status, PowerStatusInfo};
use serde::Serialize;
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use windows::core::{w, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_PropertyW, CM_Locate_DevNodeW, CM_LOCATE_DEVNODE_NORMAL, CR_SUCCESS,
};
use windows::Win32::Devices::Properties::{DEVPKEY_Device_PowerData, DEVPROPTYPE};
use windows::Win32::Foundation::{FreeLibrary, FILETIME, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
};
use windows::Win32::System::Power::{CallNtPowerInformation, ProcessorInformation};
use windows::Win32::System::SystemInformation::{
    GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
};
use windows::Win32::System::Threading::GetSystemTimes;

/// Power state value matching Win32 `DEVICE_POWER_STATE::PowerDeviceD0`.
const POWER_DEVICE_D0: u32 = 1;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state")]
pub enum GpuState {
    SleepingD3,
    Active {
        temp_c: Option<f32>,
        power_w: Option<f32>,
        util_pct: Option<u32>,
        mem_used_mb: Option<u32>,
        mem_total_mb: Option<u32>,
    },
    Unavailable,
}

#[derive(Debug, Clone, Serialize)]
pub struct TelemetrySnapshot {
    pub cpu_pct: Option<f32>,
    pub cpu_mhz: Option<u32>,
    pub cpu_temp_c: Option<f32>,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub gpu_state: GpuState,
    pub power_status: PowerStatusInfo,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessorPowerInformation {
    number: u32,
    max_mhz: u32,
    current_mhz: u32,
    mhz_limit: u32,
    max_idle_state: u32,
    current_idle_state: u32,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn read_system_times() -> Option<(u64, u64, u64)> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()? };
    Some((filetime_to_u64(idle), filetime_to_u64(kernel), filetime_to_u64(user)))
}

fn read_ram_gb() -> (f32, f32) {
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_err() {
        return (0.0, 0.0);
    }
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let total = mem.ullTotalPhys as f64 / GIB;
    let used = mem.ullTotalPhys.saturating_sub(mem.ullAvailPhys) as f64 / GIB;
    (used as f32, total as f32)
}

fn read_base_and_current_mhz(cpu_count: usize) -> Option<(u32, u32)> {
    let mut buf = vec![ProcessorPowerInformation::default(); cpu_count.max(1)];
    let status = unsafe {
        CallNtPowerInformation(
            ProcessorInformation,
            None,
            0,
            Some(buf.as_mut_ptr() as *mut c_void),
            (buf.len() * std::mem::size_of::<ProcessorPowerInformation>()) as u32,
        )
    };
    if status.0 != 0 || buf.is_empty() {
        return None;
    }
    let max_mhz = buf[0].max_mhz;
    let current_mhz = buf.iter().map(|i| i.current_mhz).max().unwrap_or(max_mhz);
    Some((max_mhz, current_mhz))
}

fn locate_nvidia_devinst() -> Option<u32> {
    let instance_id = find_nvidia_pci_instance()?;
    let wide = to_wide_null(&instance_id);
    let mut devinst: u32 = 0;
    let cr = unsafe {
        CM_Locate_DevNodeW(&mut devinst, PCWSTR(wide.as_ptr()), CM_LOCATE_DEVNODE_NORMAL)
    };
    (cr == CR_SUCCESS && devinst != 0).then_some(devinst)
}

/// Reads `CM_POWER_DATA.PD_MostRecentPowerState` (offset 4) via PnP cache.
/// Strictly read-only — NEVER wakes a sleeping D3 dGPU.
fn read_devinst_power_state(devinst: u32) -> Option<u32> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut buf = [0u8; 64];
    let mut buf_len = buf.len() as u32;
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(
            devinst,
            &DEVPKEY_Device_PowerData,
            &mut prop_type,
            Some(buf.as_mut_ptr()),
            &mut buf_len,
            0,
        )
    };
    if cr != CR_SUCCESS || buf_len < 8 {
        return None;
    }
    Some(u32::from_ne_bytes([buf[4], buf[5], buf[6], buf[7]]))
}

/// Public helper to inspect dGPU PnP power state without waking it.
pub fn is_dgpu_sleeping_d3() -> Option<bool> {
    let devinst = locate_nvidia_devinst()?;
    let state = read_devinst_power_state(devinst)?;
    Some(state != POWER_DEVICE_D0)
}

#[repr(C)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

type FnNvmlInit = unsafe extern "C" fn() -> i32;
type FnNvmlShutdown = unsafe extern "C" fn() -> i32;
type FnNvmlGetHandleByIndex = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type FnNvmlGetTemp = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type FnNvmlGetPower = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type FnNvmlGetUtil = unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> i32;
type FnNvmlGetMem = unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> i32;

struct NvmlClient {
    module: HMODULE,
    device: *mut c_void,
    shutdown: FnNvmlShutdown,
    get_temp: FnNvmlGetTemp,
    get_power: FnNvmlGetPower,
    get_util: FnNvmlGetUtil,
    get_mem: FnNvmlGetMem,
}

impl NvmlClient {
    /// Loads `nvml.dll` dynamically. Caller MUST verify the GPU is already in `D0` first!
    fn load() -> Option<Self> {
        unsafe {
            let module = LoadLibraryW(w!("nvml.dll")).ok()?;
            macro_rules! sym {
                ($name:expr, $ty:ty) => {{
                    let ptr = GetProcAddress(module, windows::core::PCSTR($name.as_ptr()));
                    match ptr {
                        Some(f) => std::mem::transmute::<_, $ty>(f),
                        None => {
                            let _ = FreeLibrary(module);
                            return None;
                        }
                    }
                }};
            }

            let init: FnNvmlInit = sym!(b"nvmlInit_v2\0", FnNvmlInit);
            let shutdown: FnNvmlShutdown = sym!(b"nvmlShutdown\0", FnNvmlShutdown);
            let get_handle: FnNvmlGetHandleByIndex =
                sym!(b"nvmlDeviceGetHandleByIndex_v2\0", FnNvmlGetHandleByIndex);
            let get_temp: FnNvmlGetTemp = sym!(b"nvmlDeviceGetTemperature\0", FnNvmlGetTemp);
            let get_power: FnNvmlGetPower = sym!(b"nvmlDeviceGetPowerUsage\0", FnNvmlGetPower);
            let get_util: FnNvmlGetUtil =
                sym!(b"nvmlDeviceGetUtilizationRates\0", FnNvmlGetUtil);
            let get_mem: FnNvmlGetMem = sym!(b"nvmlDeviceGetMemoryInfo\0", FnNvmlGetMem);

            if init() != 0 {
                let _ = FreeLibrary(module);
                return None;
            }
            let mut device: *mut c_void = std::ptr::null_mut();
            if get_handle(0, &mut device) != 0 || device.is_null() {
                let _ = shutdown();
                let _ = FreeLibrary(module);
                return None;
            }

            Some(Self {
                module,
                device,
                shutdown,
                get_temp,
                get_power,
                get_util,
                get_mem,
            })
        }
    }

    fn read_snapshot(&self) -> GpuState {
        let mut temp_u32 = 0u32;
        let temp_c = if unsafe { (self.get_temp)(self.device, 0, &mut temp_u32) } == 0 {
            Some(temp_u32 as f32)
        } else {
            None
        };

        let mut mw = 0u32;
        let power_w = if unsafe { (self.get_power)(self.device, &mut mw) } == 0 {
            Some(mw as f32 / 1000.0)
        } else {
            None
        };

        let mut util = NvmlUtilization { gpu: 0, memory: 0 };
        let util_pct = if unsafe { (self.get_util)(self.device, &mut util) } == 0 {
            Some(util.gpu)
        } else {
            None
        };

        let mut mem = NvmlMemory {
            total: 0,
            free: 0,
            used: 0,
        };
        let (mem_used_mb, mem_total_mb) =
            if unsafe { (self.get_mem)(self.device, &mut mem) } == 0 {
                const MIB: u64 = 1024 * 1024;
                (Some((mem.used / MIB) as u32), Some((mem.total / MIB) as u32))
            } else {
                (None, None)
            };

        GpuState::Active {
            temp_c,
            power_w,
            util_pct,
            mem_used_mb,
            mem_total_mb,
        }
    }
}

impl Drop for NvmlClient {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.shutdown)();
            let _ = FreeLibrary(self.module);
        }
    }
}

struct PdhPerfCounter {
    query: isize,
    counter: isize,
    primed: bool,
}

impl PdhPerfCounter {
    fn open() -> Option<Self> {
        let mut query: isize = 0;
        if unsafe { PdhOpenQueryW(None, 0, &mut query) } != 0 {
            return None;
        }
        let mut counter: isize = 0;
        // English counter name works identically on any Windows display language.
        let status = unsafe {
            PdhAddEnglishCounterW(
                query,
                w!("\\Processor Information(_Total)\\% Processor Performance"),
                0,
                &mut counter,
            )
        };
        if status != 0 {
            unsafe {
                let _ = PdhCloseQuery(query);
            }
            return None;
        }
        let _ = unsafe { PdhCollectQueryData(query) };
        Some(Self {
            query,
            counter,
            primed: true,
        })
    }

    fn read_pct(&mut self) -> Option<f64> {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        if !self.primed {
            self.primed = true;
            return None;
        }
        let mut val = PDH_FMT_COUNTERVALUE::default();
        if unsafe { PdhGetFormattedCounterValue(self.counter, PDH_FMT_DOUBLE, None, &mut val) } != 0
        {
            return None;
        }
        let pct = unsafe { val.Anonymous.doubleValue };
        if pct.is_finite() && pct > 5.0 && pct < 300.0 {
            Some(pct)
        } else {
            None
        }
    }
}

impl Drop for PdhPerfCounter {
    fn drop(&mut self) {
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

/// Lightweight telemetry sampler. Never spawns processes, never abuses WMI,
/// and strictly checks `DEVPKEY_Device_PowerData` before touching NVML.
/// Call `sample()` ONLY while the window is visible, and call `pause()` when minimizing to tray.
pub struct TelemetrySampler {
    prev_times: Option<(u64, u64, u64)>,
    cpu_count: usize,
    base_mhz: u32,
    pdh: Option<PdhPerfCounter>,
    gpu_devinst: Option<u32>,
    gpu_searched: bool,
    nvml: Option<NvmlClient>,
}

impl Default for TelemetrySampler {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetrySampler {
    pub fn new() -> Self {
        let mut info = SYSTEM_INFO::default();
        unsafe { GetSystemInfo(&mut info) };
        let cpu_count = info.dwNumberOfProcessors.max(1) as usize;
        let base_mhz = read_base_and_current_mhz(cpu_count)
            .map(|(m, _)| m)
            .unwrap_or(0);

        let gpu_devinst = locate_nvidia_devinst();
        Self {
            prev_times: read_system_times(),
            cpu_count,
            base_mhz,
            pdh: PdhPerfCounter::open(),
            gpu_devinst,
            gpu_searched: true,
            nvml: None,
        }
    }

    /// Releases optional dynamic handles (NVML / PDH) while hidden in tray for 0% idle overhead.
    pub fn pause(&mut self) {
        self.nvml = None;
        self.pdh = None;
        self.prev_times = None;
    }

    pub fn sample(&mut self) -> TelemetrySnapshot {
        // CPU load via GetSystemTimes delta (pure kernel32, zero WMI).
        let now_times = read_system_times();
        let cpu_pct = match (self.prev_times, now_times) {
            (Some((pi, pk, pu)), Some((ni, nk, nu))) => {
                let d_idle = ni.saturating_sub(pi);
                let d_kernel = nk.saturating_sub(pk);
                let d_user = nu.saturating_sub(pu);
                let total = d_kernel.saturating_add(d_user);
                if total > 0 {
                    let busy = total.saturating_sub(d_idle);
                    Some(((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32)
                } else {
                    None
                }
            }
            _ => None,
        };
        self.prev_times = now_times;

        // Effective CPU frequency (boost-aware via PDH performance % * base MHz).
        if self.pdh.is_none() {
            self.pdh = PdhPerfCounter::open();
        }
        let cpu_mhz = if let (Some(pdh), true) = (self.pdh.as_mut(), self.base_mhz > 0) {
            pdh.read_pct()
                .map(|pct| ((self.base_mhz as f64 * pct) / 100.0).round() as u32)
                .or_else(|| read_base_and_current_mhz(self.cpu_count).map(|(_, cur)| cur))
        } else {
            read_base_and_current_mhz(self.cpu_count).map(|(_, cur)| cur)
        };

        let (ram_used_gb, ram_total_gb) = read_ram_gb();
        let power_status = read_power_status();

        // CPU temperature is intentionally None when unprivileged:
        // MSAcpi_ThermalZoneTemperature requires elevation and PawnIO is unused.
        let cpu_temp_c = None;

        let gpu_state = self.sample_gpu_safe();

        TelemetrySnapshot {
            cpu_pct,
            cpu_mhz,
            cpu_temp_c,
            ram_used_gb,
            ram_total_gb,
            gpu_state,
            power_status,
        }
    }

    fn sample_gpu_safe(&mut self) -> GpuState {
        if !self.gpu_searched {
            self.gpu_devinst = locate_nvidia_devinst();
            self.gpu_searched = true;
        }
        let Some(devinst) = self.gpu_devinst else {
            self.nvml = None;
            return GpuState::Unavailable;
        };

        let Some(pstate) = read_devinst_power_state(devinst) else {
            self.nvml = None;
            return GpuState::Unavailable;
        };

        if pstate != POWER_DEVICE_D0 {
            // Release any stale NVML handle on D0→D3 transition (no-op if already None)
            // and skip all NVML queries while sleeping so we never wake the dGPU.
            self.nvml = None;
            return GpuState::SleepingD3;
        }

        if self.nvml.is_none() {
            self.nvml = NvmlClient::load();
        }
        match self.nvml.as_ref() {
            Some(client) => client.read_snapshot(),
            None => GpuState::Unavailable,
        }
    }
}
