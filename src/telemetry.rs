use crate::hardware::{find_nvidia_pci_instance, read_devinst_pci_bus_id, read_power_status, PowerStatusInfo};
use crate::hp_wmi::{decode_acpi_thermal_dk, is_elevated, HpWmiClient};
use serde::Serialize;
use std::ffi::{c_char, c_void, CString, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::time::{Duration, Instant};
use windows::core::{w, PCSTR, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_PropertyW, CM_Locate_DevNodeW, CM_LOCATE_DEVNODE_NORMAL, CR_SUCCESS,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_PowerData, DEVPROPTYPE, DEVPROP_TYPE_BINARY,
};
use windows::Win32::Foundation::{FreeLibrary, FILETIME, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W,
    PDH_FMT_DOUBLE,
};
const PDH_MORE_DATA: u32 = 0x8000_07D2;
use windows::Win32::System::Power::{CallNtPowerInformation, ProcessorInformation};
use windows::Win32::System::SystemInformation::{
    GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::System::Threading::{
    GetActiveProcessorCount, GetSystemTimes, ALL_PROCESSOR_GROUPS,
};

/// `DEVICE_POWER_STATE::PowerDeviceD0` = 1, `D1..D3` = 2..=4.
const POWER_DEVICE_D0: u32 = 1;
const MIN_CM_POWER_DATA_SIZE: usize = 56;
const WMI_TEMP_CACHE_SECS: u64 = 3;
const PDH_RETRY_BACKOFF_SECS: u64 = 15;
const GPU_SEARCH_RETRY_SECS: u64 = 30;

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
    pub fan_cpu_rpm: Option<u16>,
    pub fan_gpu_rpm: Option<u16>,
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
    let max_mhz = buf.iter().map(|i| i.max_mhz).max().unwrap_or(0);
    let current_mhz = buf.iter().map(|i| i.current_mhz).max().unwrap_or(max_mhz);
    Some((max_mhz, current_mhz))
}

pub(crate) fn locate_nvidia_devinst_and_bus() -> Option<(u32, Option<String>)> {
    let instance_id = find_nvidia_pci_instance()?;
    let wide = to_wide_null(&instance_id);
    let mut devinst: u32 = 0;
    let cr = unsafe {
        CM_Locate_DevNodeW(&mut devinst, PCWSTR(wide.as_ptr()), CM_LOCATE_DEVNODE_NORMAL)
    };
    if cr != CR_SUCCESS || devinst == 0 {
        return None;
    }
    let bus_id = read_devinst_pci_bus_id(devinst);
    Some((devinst, bus_id))
}

/// Validates `DEVPKEY_Device_PowerData` strictly (`DEVPROP_TYPE_BINARY`, `PD_Size >= 56`).
/// Returns `Some(false)` for D0 (awake), `Some(true)` for D1–D3 (sleeping), `None` for invalid/unspecified.
pub fn parse_cm_power_data(prop_type: DEVPROPTYPE, buf: &[u8]) -> Option<bool> {
    if prop_type != DEVPROP_TYPE_BINARY || buf.len() < MIN_CM_POWER_DATA_SIZE {
        return None;
    }
    let pd_size = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if pd_size < MIN_CM_POWER_DATA_SIZE {
        return None;
    }
    let state = u32::from_ne_bytes([buf[4], buf[5], buf[6], buf[7]]);
    match state {
        POWER_DEVICE_D0 => Some(false),
        2..=4 => Some(true),
        _ => None,
    }
}

fn read_devinst_sleeping(devinst: u32) -> Option<bool> {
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
    if cr != CR_SUCCESS {
        return None;
    }
    let len = (buf_len as usize).min(buf.len());
    parse_cm_power_data(prop_type, &buf[..len])
}

pub fn is_dgpu_sleeping_d3() -> Option<bool> {
    let (devinst, _) = locate_nvidia_devinst_and_bus()?;
    read_devinst_sleeping(devinst)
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
type FnNvmlGetHandleByPciBusId = unsafe extern "C" fn(*const c_char, *mut *mut c_void) -> i32;
type FnNvmlGetHandleByIndex = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type FnNvmlGetTemp = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type FnNvmlGetPower = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type FnNvmlGetUtil = unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> i32;
type FnNvmlGetMem = unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> i32;

/// Loads `nvml.dll` strictly from System32 (mitigates DLL hijacking when elevated).
pub(crate) unsafe fn load_nvml_system32() -> Option<HMODULE> {
    LoadLibraryExW(w!("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()
}

/// Resolves NVML device handle matching our discovered PCI bus ID (falls back to index 0 only
/// when bus ID is unavailable).
pub(crate) unsafe fn resolve_nvml_device(
    module: HMODULE,
    pci_bus_id: Option<&str>,
) -> Option<*mut c_void> {
    let mut device: *mut c_void = std::ptr::null_mut();
    if let (Some(bus_id), Some(by_bus_ptr)) = (
        pci_bus_id,
        GetProcAddress(
            module,
            PCSTR(c"nvmlDeviceGetHandleByPciBusId_v2".as_ptr().cast()),
        ),
    ) {
        let by_bus: FnNvmlGetHandleByPciBusId =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, FnNvmlGetHandleByPciBusId>(
                by_bus_ptr,
            );
        if let Ok(c_bus) = CString::new(bus_id) {
            if by_bus(c_bus.as_ptr(), &mut device) == 0 && !device.is_null() {
                return Some(device);
            }
        }
        return None;
    }

    let by_idx_ptr = GetProcAddress(
        module,
        PCSTR(c"nvmlDeviceGetHandleByIndex_v2".as_ptr().cast()),
    )?;
    let by_idx: FnNvmlGetHandleByIndex =
        std::mem::transmute::<unsafe extern "system" fn() -> isize, FnNvmlGetHandleByIndex>(
            by_idx_ptr,
        );
    if by_idx(0, &mut device) == 0 && !device.is_null() {
        Some(device)
    } else {
        None
    }
}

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
    fn load(pci_bus_id: Option<&str>) -> Option<Self> {
        unsafe {
            let module = load_nvml_system32()?;
            macro_rules! sym {
                ($name:expr, $ty:ty) => {{
                    let ptr = GetProcAddress(module, PCSTR($name.as_ptr()));
                    match ptr {
                        Some(f) => {
                            std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(f)
                        }
                        None => {
                            let _ = FreeLibrary(module);
                            return None;
                        }
                    }
                }};
            }

            let init: FnNvmlInit = sym!(b"nvmlInit_v2\0", FnNvmlInit);
            let shutdown: FnNvmlShutdown = sym!(b"nvmlShutdown\0", FnNvmlShutdown);
            let get_temp: FnNvmlGetTemp = sym!(b"nvmlDeviceGetTemperature\0", FnNvmlGetTemp);
            let get_power: FnNvmlGetPower = sym!(b"nvmlDeviceGetPowerUsage\0", FnNvmlGetPower);
            let get_util: FnNvmlGetUtil =
                sym!(b"nvmlDeviceGetUtilizationRates\0", FnNvmlGetUtil);
            let get_mem: FnNvmlGetMem = sym!(b"nvmlDeviceGetMemoryInfo\0", FnNvmlGetMem);

            if init() != 0 {
                let _ = FreeLibrary(module);
                return None;
            }
            let Some(device) = resolve_nvml_device(module, pci_bus_id) else {
                let _ = shutdown();
                let _ = FreeLibrary(module);
                return None;
            };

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

    fn read_snapshot(&self) -> Option<GpuState> {
        let mut temp_u32 = 0u32;
        let temp_rc = unsafe { (self.get_temp)(self.device, 0, &mut temp_u32) };
        let temp_c = (temp_rc == 0).then_some(temp_u32 as f32);

        let mut mw = 0u32;
        let power_rc = unsafe { (self.get_power)(self.device, &mut mw) };
        let power_w = (power_rc == 0).then_some(mw as f32 / 1000.0);

        let mut util = NvmlUtilization { gpu: 0, memory: 0 };
        let util_rc = unsafe { (self.get_util)(self.device, &mut util) };
        let util_pct = (util_rc == 0).then_some(util.gpu);

        let mut mem = NvmlMemory {
            total: 0,
            free: 0,
            used: 0,
        };
        let mem_rc = unsafe { (self.get_mem)(self.device, &mut mem) };
        let (mem_used_mb, mem_total_mb) = if mem_rc == 0 {
            const MIB: u64 = 1024 * 1024;
            (Some((mem.used / MIB) as u32), Some((mem.total / MIB) as u32))
        } else {
            (None, None)
        };

        // If every NVML query failed (e.g. driver reset / GPU lost), signal client teardown.
        if temp_rc != 0 && power_rc != 0 && util_rc != 0 && mem_rc != 0 {
            return None;
        }

        Some(GpuState::Active {
            temp_c,
            power_w,
            util_pct,
            mem_used_mb,
            mem_total_mb,
        })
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
        let primed = unsafe { PdhCollectQueryData(query) } == 0;
        Some(Self {
            query,
            counter,
            primed,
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

/// Non-elevated live ACPI thermal zone reader via PDH (zero `Winmgmt` load).
struct PdhThermalCounter {
    query: isize,
    counter: isize,
}

impl PdhThermalCounter {
    fn open() -> Option<Self> {
        let mut query: isize = 0;
        if unsafe { PdhOpenQueryW(None, 0, &mut query) } != 0 {
            return None;
        }
        let mut counter: isize = 0;
        let status = unsafe {
            PdhAddEnglishCounterW(
                query,
                w!("\\Thermal Zone Information(*)\\High Precision Temperature"),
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
        Some(Self { query, counter })
    }

    fn read_max_temp_c(&mut self) -> Option<f32> {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        let mut buf_size: u32 = 0;
        let mut item_count: u32 = 0;
        let rc1 = unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut item_count,
                None,
            )
        };
        if rc1 != PDH_MORE_DATA || buf_size == 0 || buf_size > 64 * 1024 {
            return None;
        }
        let mut buf = vec![0u64; (buf_size as usize).div_ceil(8)];
        let rc2 = unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut item_count,
                Some(buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W),
            )
        };
        if rc2 != 0 || item_count == 0 {
            return None;
        }
        let items = unsafe {
            std::slice::from_raw_parts(
                buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W,
                item_count as usize,
            )
        };
        let mut best: Option<f32> = None;
        for item in items {
            if item.FmtValue.CStatus != 0 {
                continue;
            }
            let raw = unsafe { item.FmtValue.Anonymous.doubleValue };
            if raw.is_finite() && raw > 0.0 && raw < 6000.0 {
                if let Some(c) = decode_acpi_thermal_dk(raw.round() as u32) {
                    best = Some(best.map_or(c, |prev| prev.max(c)));
                }
            }
        }
        best
    }
}

impl Drop for PdhThermalCounter {
    fn drop(&mut self) {
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

pub struct TelemetrySampler {
    prev_times: Option<(u64, u64, u64)>,
    cpu_count: usize,
    base_mhz: u32,
    pdh: Option<PdhPerfCounter>,
    pdh_retry_after: Option<Instant>,
    pdh_temp: Option<PdhThermalCounter>,
    pdh_temp_retry_after: Option<Instant>,
    gpu_devinst: Option<u32>,
    gpu_bus_id: Option<String>,
    gpu_retry_after: Option<Instant>,
    nvml: Option<NvmlClient>,
    wmi: Option<HpWmiClient>,
    wmi_probed: bool,
    skip_wmi: bool,
    last_wmi_sample: Option<Instant>,
    cached_wmi: (Option<f32>, Option<u16>, Option<u16>),
}

impl Default for TelemetrySampler {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetrySampler {
    pub fn new() -> Self {
        let cpu_count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1) as usize;
        let base_mhz = read_base_and_current_mhz(cpu_count)
            .map(|(m, _)| m)
            .unwrap_or(0);
        let gpu = locate_nvidia_devinst_and_bus();
        let pdh = PdhPerfCounter::open();
        let pdh_retry_after = pdh
            .is_none()
            .then(|| Instant::now() + Duration::from_secs(PDH_RETRY_BACKOFF_SECS));
        let pdh_temp = PdhThermalCounter::open();
        let pdh_temp_retry_after = pdh_temp
            .is_none()
            .then(|| Instant::now() + Duration::from_secs(PDH_RETRY_BACKOFF_SECS));

        Self {
            prev_times: read_system_times(),
            cpu_count,
            base_mhz,
            pdh,
            pdh_retry_after,
            pdh_temp,
            pdh_temp_retry_after,
            gpu_devinst: gpu.as_ref().map(|(d, _)| *d),
            gpu_bus_id: gpu.and_then(|(_, b)| b),
            gpu_retry_after: None,
            nvml: None,
            wmi: None,
            wmi_probed: false,
            skip_wmi: false,
            last_wmi_sample: None,
            cached_wmi: (None, None, None),
        }
    }

    /// Disables internal HP WMI probing when the caller already owns a cached `HpWmiClient`.
    pub fn set_skip_wmi(&mut self, skip: bool) {
        self.skip_wmi = skip;
        if skip {
            self.wmi = None;
            self.wmi_probed = true;
        }
    }

    pub fn pause(&mut self) {
        self.nvml = None;
        self.pdh = None;
        self.pdh_retry_after = None;
        self.pdh_temp = None;
        self.pdh_temp_retry_after = None;
        self.prev_times = None;
    }

    pub fn sample(&mut self) -> TelemetrySnapshot {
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
        if now_times.is_some() {
            self.prev_times = now_times;
        }

        if self.pdh.is_none() {
            let can_retry = self
                .pdh_retry_after
                .map(|t| Instant::now() >= t)
                .unwrap_or(true);
            if can_retry {
                self.pdh = PdhPerfCounter::open();
                self.pdh_retry_after = self
                    .pdh
                    .is_none()
                    .then(|| Instant::now() + Duration::from_secs(PDH_RETRY_BACKOFF_SECS));
            }
        }
        let cpu_mhz = if let (Some(pdh), true) = (self.pdh.as_mut(), self.base_mhz > 0) {
            pdh.read_pct()
                .map(|pct| ((self.base_mhz as f64 * pct) / 100.0).round() as u32)
                .or_else(|| read_base_and_current_mhz(self.cpu_count).map(|(_, cur)| cur))
        } else {
            read_base_and_current_mhz(self.cpu_count).map(|(_, cur)| cur)
        };

        if self.pdh_temp.is_none() {
            let can_retry = self
                .pdh_temp_retry_after
                .map(|t| Instant::now() >= t)
                .unwrap_or(true);
            if can_retry {
                self.pdh_temp = PdhThermalCounter::open();
                self.pdh_temp_retry_after = self
                    .pdh_temp
                    .is_none()
                    .then(|| Instant::now() + Duration::from_secs(PDH_RETRY_BACKOFF_SECS));
            }
        }
        let pdh_cpu_temp = self.pdh_temp.as_mut().and_then(PdhThermalCounter::read_max_temp_c);

        let (ram_used_gb, ram_total_gb) = read_ram_gb();
        let power_status = read_power_status();

        if !self.wmi_probed && !self.skip_wmi {
            self.wmi_probed = true;
            if is_elevated() {
                self.wmi = Some(HpWmiClient::probe());
            }
        }
        let (wmi_cpu_temp_c, fan_cpu_rpm, fan_gpu_rpm) = if let Some(wmi) = self.wmi.as_ref() {
            let should_refresh = self
                .last_wmi_sample
                .map(|t| t.elapsed() >= Duration::from_secs(WMI_TEMP_CACHE_SECS))
                .unwrap_or(true);
            if should_refresh {
                let (fc, fg) = wmi.read_fan_rpms();
                let wt = if pdh_cpu_temp.is_some() {
                    pdh_cpu_temp
                } else {
                    wmi.read_cpu_temp_wmi()
                };
                self.cached_wmi = (wt, fc, fg);
                self.last_wmi_sample = Some(Instant::now());
            }
            self.cached_wmi
        } else {
            (None, None, None)
        };
        let cpu_temp_c = pdh_cpu_temp.or(wmi_cpu_temp_c);

        let gpu_state = self.sample_gpu_safe();

        TelemetrySnapshot {
            cpu_pct,
            cpu_mhz,
            cpu_temp_c,
            ram_used_gb,
            ram_total_gb,
            gpu_state,
            power_status,
            fan_cpu_rpm,
            fan_gpu_rpm,
        }
    }

    fn sample_gpu_safe(&mut self) -> GpuState {
        if self.gpu_devinst.is_none() {
            let can_retry = self
                .gpu_retry_after
                .map(|t| Instant::now() >= t)
                .unwrap_or(true);
            if can_retry {
                if let Some((d, b)) = locate_nvidia_devinst_and_bus() {
                    self.gpu_devinst = Some(d);
                    self.gpu_bus_id = b;
                    self.gpu_retry_after = None;
                } else {
                    self.gpu_retry_after =
                        Some(Instant::now() + Duration::from_secs(GPU_SEARCH_RETRY_SECS));
                    self.nvml = None;
                    return GpuState::Unavailable;
                }
            } else {
                return GpuState::Unavailable;
            }
        }

        let Some(devinst) = self.gpu_devinst else {
            return GpuState::Unavailable;
        };

        match read_devinst_sleeping(devinst) {
            Some(true) => {
                self.nvml = None;
                return GpuState::SleepingD3;
            }
            None => {
                self.nvml = None;
                return GpuState::Unavailable;
            }
            Some(false) => {}
        }

        if self.nvml.is_none() {
            self.nvml = NvmlClient::load(self.gpu_bus_id.as_deref());
        }
        let Some(client) = self.nvml.as_ref() else {
            return GpuState::Unavailable;
        };
        match client.read_snapshot() {
            Some(state) => state,
            None => {
                self.nvml = None;
                GpuState::Unavailable
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cm_power_data_validates_type_size_and_state() {
        let mut buf = [0u8; 56];
        buf[0..4].copy_from_slice(&56u32.to_ne_bytes());

        // D0 -> awake (Some(false))
        buf[4..8].copy_from_slice(&1u32.to_ne_bytes());
        assert_eq!(parse_cm_power_data(DEVPROP_TYPE_BINARY, &buf), Some(false));

        // D3 -> sleeping (Some(true))
        buf[4..8].copy_from_slice(&4u32.to_ne_bytes());
        assert_eq!(parse_cm_power_data(DEVPROP_TYPE_BINARY, &buf), Some(true));

        // Unspecified (0) or invalid (9) -> None (not misclassified as D3!)
        buf[4..8].copy_from_slice(&0u32.to_ne_bytes());
        assert_eq!(parse_cm_power_data(DEVPROP_TYPE_BINARY, &buf), None);
        buf[4..8].copy_from_slice(&9u32.to_ne_bytes());
        assert_eq!(parse_cm_power_data(DEVPROP_TYPE_BINARY, &buf), None);

        // Wrong prop type or truncated buffer rejected
        assert_eq!(parse_cm_power_data(DEVPROPTYPE(0), &buf), None);
        assert_eq!(parse_cm_power_data(DEVPROP_TYPE_BINARY, &buf[..8]), None);
    }
}
