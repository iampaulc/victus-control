use crate::fan_curve::MAX_SAFE_FAN_PCT;
use crate::hardware::detect_hardware;
use serde::Serialize;
use std::cell::Cell;
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows::core::{w, BSTR, IUnknown, Interface, PCWSTR, VARIANT};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::Variant::{InitVariantFromBuffer, VT_ARRAY, VT_UI1};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_INFINITE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Standard HP BIOS WMI command & signature (`hpqBIntM` / `hpqBIOSInt128`).
const HP_WMI_COMMAND: u32 = 0x20008;
const HP_WMI_SIGN: [u8; 4] = [0x53, 0x45, 0x43, 0x55]; // "SECU"

// Verified HP WMI command types.
// SAFETY: `HPWMI_FAN_SPEED_MAX_SET_QUERY` (0x27) is intentionally NEVER defined or called
// due to the known HP Victus EC freeze hazard.
const CMD_FAN_SPEED_GET_LEGACY: u32 = 0x11;
const CMD_SET_PERFORMANCE_MODE: u32 = 0x1A;
const CMD_VICTUS_S_FAN_SPEED_GET: u32 = 0x2D;
const CMD_VICTUS_S_FAN_SPEED_SET: u32 = 0x2E;
const CMD_VICTUS_S_GET_FAN_TABLE: u32 = 0x2F;

/// Safe default maximum fan level when fan table metadata is unavailable.
const DEFAULT_MAX_FAN_LEVEL: u8 = 55;

/// HP Victus BIOS reverts manual `0x2E` targets to Auto after ~120 s.
/// Refresh safely every 45 s while a custom fan curve is actively enabled.
pub const KEEPALIVE_INTERVAL_SECS: u64 = 45;

const RPC_C_AUTHN_WINNT: u32 = 10;
const RPC_C_AUTHZ_NONE: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ThermalPolicy {
    Cool,
    Auto,
    Perf,
}

impl ThermalPolicy {
    pub const fn code(self) -> u8 {
        match self {
            Self::Auto => 0x30,
            Self::Perf => 0x31,
            Self::Cool => 0x50,
        }
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cool" | "quiet" | "silence" => Some(Self::Cool),
            "auto" | "default" | "balanced" => Some(Self::Auto),
            "perf" | "performance" | "perfmax" => Some(Self::Perf),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "status")]
pub enum HpWmiStatus {
    NotElevated,
    Unsupported,
    Ready {
        has_rpm: bool,
        has_table: bool,
        has_thermal_policy: bool,
        has_fan_control: bool,
    },
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Checks whether the current process runs with elevated administrator privileges.
pub fn is_elevated() -> bool {
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut ret_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut _ as *mut c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elev.TokenIsElevated != 0
    }
}

/// Relaunches VictusControl elevated via UAC on explicit user request (`--tab fans`).
pub fn relaunch_as_admin() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Executable path error: {e}"))?;
    let wide_exe = to_wide_null(&exe.to_string_lossy());
    let wide_args = to_wide_null("--tab fans");
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(wide_exe.as_ptr()),
            PCWSTR(wide_args.as_ptr()),
            None,
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) > 32 {
        Ok(())
    } else {
        Err("Elevation cancelled or denied".to_string())
    }
}

/// Converts ACPI tenths-of-Kelvin reading to °C with sanity clamping.
pub fn decode_acpi_thermal_dk(raw_dk: u32) -> Option<f32> {
    let c = (raw_dk as f32 / 10.0) - 273.15;
    (c.is_finite() && (15.0..=115.0).contains(&c)).then_some(c)
}

/// Decodes HP Victus S `0x2D` fan speed bytes into `(cpu_rpm, gpu_rpm)`.
pub fn decode_victus_s_fan_rpms(data: &[u8]) -> (Option<u16>, Option<u16>) {
    if data.len() < 2 {
        return (None, None);
    }
    let cpu = (data[0] as u16).saturating_mul(100);
    let gpu = (data[1] as u16).saturating_mul(100);
    let cpu_opt = (cpu <= 7500).then_some(cpu);
    let gpu_opt = (gpu <= 7500).then_some(gpu);
    (cpu_opt, gpu_opt)
}

/// Encodes safe fan levels from `%` strictly capped to `MAX_SAFE_FAN_PCT` (80%).
pub fn encode_safe_fan_levels(
    cpu_pct: u8,
    gpu_pct: u8,
    cpu_max_lvl: u8,
    gpu_max_lvl: u8,
) -> [u8; 2] {
    let safe_cpu_pct = cpu_pct.min(MAX_SAFE_FAN_PCT) as f32;
    let safe_gpu_pct = gpu_pct.min(MAX_SAFE_FAN_PCT) as f32;
    let cpu_lvl = ((safe_cpu_pct / 100.0) * cpu_max_lvl as f32).round() as u8;
    let gpu_lvl = ((safe_gpu_pct / 100.0) * gpu_max_lvl as f32).round() as u8;
    [cpu_lvl.min(cpu_max_lvl), gpu_lvl.min(gpu_max_lvl)]
}

struct ComGuard(bool);
impl ComGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // S_OK (0) or S_FALSE (1) means we should call CoUninitialize;
        // RPC_E_CHANGED_MODE (0x80010106) means COM is already initialized as STA on this thread.
        Self(hr.is_ok())
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn make_variant_i4(val: u32) -> VARIANT {
    VARIANT::from(val as i32)
}

fn make_variant_u8_array(bytes: &[u8]) -> Result<VARIANT, String> {
    unsafe { InitVariantFromBuffer(bytes.as_ptr() as *const c_void, bytes.len() as u32) }
        .map_err(|e| format!("InitVariantFromBuffer failed: {e}"))
}

fn make_variant_unknown<T: Interface>(obj: &T) -> Result<VARIANT, String> {
    let unk: IUnknown = obj
        .cast()
        .map_err(|e| format!("cast IUnknown failed: {e}"))?;
    Ok(VARIANT::from(unk))
}

fn variant_to_u32(v: &VARIANT) -> Option<u32> {
    u32::try_from(v)
        .ok()
        .or_else(|| i32::try_from(v).ok().map(|n| n as u32))
}

fn variant_to_u8_vec(v: &VARIANT) -> Option<Vec<u8>> {
    unsafe {
        let raw = v.as_raw();
        let vt = raw.Anonymous.Anonymous.vt;
        if vt != (VT_ARRAY.0 | VT_UI1.0) {
            return None;
        }
        let psa = raw.Anonymous.Anonymous.Anonymous.parray
            as *mut windows::Win32::System::Com::SAFEARRAY;
        if psa.is_null() {
            return None;
        }
        let lbound = SafeArrayGetLBound(psa, 1).ok()?;
        let ubound = SafeArrayGetUBound(psa, 1).ok()?;
        if ubound < lbound {
            return Some(Vec::new());
        }
        let len = (ubound - lbound + 1) as usize;
        let mut ptr: *mut c_void = std::ptr::null_mut();
        SafeArrayAccessData(psa, &mut ptr).ok()?;
        let slice = std::slice::from_raw_parts(ptr as *const u8, len);
        let out = slice.to_vec();
        let _ = SafeArrayUnaccessData(psa);
        Some(out)
    }
}

fn variant_to_wbem_obj(v: &VARIANT) -> Option<IWbemClassObject> {
    let unk = IUnknown::try_from(v).ok()?;
    unk.cast::<IWbemClassObject>().ok()
}

fn connect_root_wmi() -> Result<(ComGuard, IWbemServices), String> {
    let com = ComGuard::init();
    unsafe {
        let locator: IWbemLocator =
            CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WbemLocator failed: {e}"))?;
        let ns = BSTR::from("ROOT\\WMI");
        let services = locator
            .ConnectServer(&ns, &BSTR::default(), &BSTR::default(), &BSTR::default(), 0, &BSTR::default(), None)
            .map_err(|e| format!("ConnectServer ROOT\\WMI failed: {e}"))?;
        let _ = CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        );
        Ok((com, services))
    }
}

fn get_hpqb_instance_path(services: &IWbemServices) -> Result<BSTR, String> {
    unsafe {
        let cls = BSTR::from("hpqBIntM");
        let enumerator = services
            .CreateInstanceEnum(&cls, WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None)
            .map_err(|e| format!("hpqBIntM enum failed: {e}"))?;
        let mut objs: [Option<IWbemClassObject>; 1] = [None];
        let mut returned: u32 = 0;
        let _ = enumerator.Next(WBEM_INFINITE, &mut objs, &mut returned);
        let obj = objs[0]
            .as_ref()
            .ok_or_else(|| "hpqBIntM instance not found".to_string())?;
        let mut path_var = VARIANT::default();
        obj.Get(w!("__PATH"), 0, &mut path_var, None, None)
            .map_err(|e| format!("hpqBIntM __PATH missing: {e}"))?;
        BSTR::try_from(&path_var).map_err(|_| "hpqBIntM __PATH invalid type".to_string())
    }
}

/// Safe HP BIOS WMI client (`root\WMI:hpqBIntM`).
/// Probes once lazily when elevated. NEVER invokes `0x27` (100% fan) or raw EC writes.
/// Restores automatic BIOS fan control on `Drop` if manual curve was applied.
pub struct HpWmiClient {
    status: HpWmiStatus,
    _com: Option<ComGuard>,
    services: Option<IWbemServices>,
    instance_path: Option<BSTR>,
    use_victus_s_rpm: bool,
    cpu_max_lvl: u8,
    gpu_max_lvl: u8,
    manual_active: Cell<bool>,
    last_keepalive: Cell<Option<Instant>>,
}

impl HpWmiClient {
    pub fn not_elevated() -> Self {
        Self::with_status(HpWmiStatus::NotElevated, None)
    }

    fn with_status(status: HpWmiStatus, com: Option<ComGuard>) -> Self {
        Self {
            status,
            _com: com,
            services: None,
            instance_path: None,
            use_victus_s_rpm: false,
            cpu_max_lvl: DEFAULT_MAX_FAN_LEVEL,
            gpu_max_lvl: DEFAULT_MAX_FAN_LEVEL,
            manual_active: Cell::new(false),
            last_keepalive: Cell::new(None),
        }
    }

    /// Probes HP BIOS WMI strictly READ-ONLY. Never sends write commands during probe.
    pub fn probe() -> Self {
        if !is_elevated() {
            return Self::not_elevated();
        }

        let Ok((com, services)) = connect_root_wmi() else {
            return Self::with_status(HpWmiStatus::Unsupported, None);
        };

        let Ok(instance_path) = get_hpqb_instance_path(&services) else {
            return Self::with_status(HpWmiStatus::Unsupported, Some(com));
        };

        let mut client = Self {
            status: HpWmiStatus::Unsupported,
            _com: Some(com),
            services: Some(services),
            instance_path: Some(instance_path),
            use_victus_s_rpm: false,
            cpu_max_lvl: DEFAULT_MAX_FAN_LEVEL,
            gpu_max_lvl: DEFAULT_MAX_FAN_LEVEL,
            manual_active: Cell::new(false),
            last_keepalive: Cell::new(None),
        };

        let mut has_rpm = false;
        if let Ok((0, _)) = client.bios_call_128(CMD_VICTUS_S_FAN_SPEED_GET, &[]) {
            client.use_victus_s_rpm = true;
            has_rpm = true;
        } else if let Ok((0, _)) = client.bios_call_128(CMD_FAN_SPEED_GET_LEGACY, &[]) {
            has_rpm = true;
        }

        let mut has_table = false;
        if let Ok((0, tbl)) = client.bios_call_128(CMD_VICTUS_S_GET_FAN_TABLE, &[]) {
            if let Some((c_max, g_max)) = decode_fan_table_max_levels(&tbl) {
                client.cpu_max_lvl = c_max;
                client.gpu_max_lvl = g_max;
                has_table = true;
            }
        }

        client.status = HpWmiStatus::Ready {
            has_rpm,
            has_table,
            has_thermal_policy: true,
            has_fan_control: has_rpm || has_table,
        };
        client
    }

    pub fn status(&self) -> HpWmiStatus {
        self.status
    }

    fn bios_call_128(&self, cmd_type: u32, payload: &[u8]) -> Result<(u32, Vec<u8>), String> {
        let services = self
            .services
            .as_ref()
            .ok_or_else(|| "WMI services unavailable".to_string())?;
        let inst_path = self
            .instance_path
            .as_ref()
            .ok_or_else(|| "hpqBIntM path missing".to_string())?;

        unsafe {
            let mut data_in_cls: Option<IWbemClassObject> = None;
            services
                .GetObject(&BSTR::from("hpqBDataIn"), Default::default(), None, Some(&mut data_in_cls), None)
                .map_err(|e| format!("hpqBDataIn missing: {e}"))?;
            let data_in = data_in_cls
                .ok_or_else(|| "hpqBDataIn null".to_string())?
                .SpawnInstance(0)
                .map_err(|e| format!("hpqBDataIn SpawnInstance failed: {e}"))?;

            let mut padded = [0u8; 128];
            let copy_len = payload.len().min(128);
            padded[..copy_len].copy_from_slice(&payload[..copy_len]);

            let v_sign = make_variant_u8_array(&HP_WMI_SIGN)?;
            let v_cmd = make_variant_i4(HP_WMI_COMMAND);
            let v_cmd_type = make_variant_i4(cmd_type);
            let v_size = make_variant_i4(copy_len as u32);
            let v_data = make_variant_u8_array(&padded)?;

            data_in
                .Put(w!("Sign"), 0, &v_sign, 0)
                .map_err(|e| format!("Put Sign failed: {e}"))?;
            data_in
                .Put(w!("Command"), 0, &v_cmd, 0)
                .map_err(|e| format!("Put Command failed: {e}"))?;
            data_in
                .Put(w!("CommandType"), 0, &v_cmd_type, 0)
                .map_err(|e| format!("Put CommandType failed: {e}"))?;
            data_in
                .Put(w!("Size"), 0, &v_size, 0)
                .map_err(|e| format!("Put Size failed: {e}"))?;
            data_in
                .Put(w!("hpqBData"), 0, &v_data, 0)
                .map_err(|e| format!("Put hpqBData failed: {e}"))?;

            let mut intm_cls: Option<IWbemClassObject> = None;
            services
                .GetObject(&BSTR::from("hpqBIntM"), Default::default(), None, Some(&mut intm_cls), None)
                .map_err(|e| format!("hpqBIntM class missing: {e}"))?;
            let intm_cls = intm_cls.ok_or_else(|| "hpqBIntM null".to_string())?;

            let mut in_sig: Option<IWbemClassObject> = None;
            intm_cls
                .GetMethod(w!("hpqBIOSInt128"), 0, &mut in_sig, std::ptr::null_mut())
                .map_err(|e| format!("GetMethod hpqBIOSInt128 failed: {e}"))?;
            let in_params = in_sig
                .ok_or_else(|| "hpqBIOSInt128 signature null".to_string())?
                .SpawnInstance(0)
                .map_err(|e| format!("InParams SpawnInstance failed: {e}"))?;

            let v_in = make_variant_unknown(&data_in)?;
            in_params
                .Put(w!("InData"), 0, &v_in, 0)
                .map_err(|e| format!("Put InData failed: {e}"))?;

            let mut out_params: Option<IWbemClassObject> = None;
            services
                .ExecMethod(
                    inst_path,
                    &BSTR::from("hpqBIOSInt128"),
                    Default::default(),
                    None,
                    &in_params,
                    Some(&mut out_params),
                    None,
                )
                .map_err(|e| format!("ExecMethod hpqBIOSInt128 failed: {e}"))?;

            let out_params = out_params.ok_or_else(|| "OutParams null".to_string())?;
            let mut v_out = VARIANT::default();
            out_params
                .Get(w!("OutData"), 0, &mut v_out, None, None)
                .map_err(|e| format!("Get OutData failed: {e}"))?;
            let out_data = variant_to_wbem_obj(&v_out)
                .ok_or_else(|| "OutData not IWbemClassObject".to_string())?;

            let mut v_ret = VARIANT::default();
            out_data
                .Get(w!("rwReturnCode"), 0, &mut v_ret, None, None)
                .map_err(|e| format!("Get rwReturnCode failed: {e}"))?;
            let ret_code = variant_to_u32(&v_ret).unwrap_or(u32::MAX);

            let mut v_bytes = VARIANT::default();
            let bytes = if out_data
                .Get(w!("Data"), 0, &mut v_bytes, None, None)
                .is_ok()
            {
                variant_to_u8_vec(&v_bytes).unwrap_or_default()
            } else {
                Vec::new()
            };

            Ok((ret_code, bytes))
        }
    }

    pub fn read_fan_rpms(&self) -> (Option<u16>, Option<u16>) {
        if !matches!(self.status, HpWmiStatus::Ready { has_rpm: true, .. }) {
            return (None, None);
        }
        let cmd = if self.use_victus_s_rpm {
            CMD_VICTUS_S_FAN_SPEED_GET
        } else {
            CMD_FAN_SPEED_GET_LEGACY
        };
        match self.bios_call_128(cmd, &[]) {
            Ok((0, data)) => decode_victus_s_fan_rpms(&data),
            _ => (None, None),
        }
    }

    /// Reads CPU thermal zone temperature from `root\WMI:MSAcpi_ThermalZoneTemperature`.
    /// Returns `None` gracefully when unprivileged or outside sane bounds `15..=115 °C`.
    pub fn read_cpu_temp_wmi(&self) -> Option<f32> {
        let services = self.services.as_ref()?;
        unsafe {
            let query = BSTR::from("SELECT CurrentTemperature FROM MSAcpi_ThermalZoneTemperature");
            let wql = BSTR::from("WQL");
            let enumerator = services
                .ExecQuery(
                    &wql,
                    &query,
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None,
                )
                .ok()?;

            let mut best: Option<f32> = None;
            loop {
                let mut objs: [Option<IWbemClassObject>; 1] = [None];
                let mut returned: u32 = 0;
                if enumerator.Next(WBEM_INFINITE, &mut objs, &mut returned).is_err()
                    || returned == 0
                {
                    break;
                }
                if let Some(obj) = objs[0].as_ref() {
                    let mut v_temp = VARIANT::default();
                    if obj
                        .Get(w!("CurrentTemperature"), 0, &mut v_temp, None, None)
                        .is_ok()
                    {
                        if let Some(raw) = variant_to_u32(&v_temp) {
                            if let Some(c) = decode_acpi_thermal_dk(raw) {
                                best = Some(best.map_or(c, |prev| prev.max(c)));
                            }
                        }
                    }
                }
            }
            best
        }
    }

    pub fn set_thermal_policy(&self, policy: ThermalPolicy) -> Result<(), String> {
        if !matches!(self.status, HpWmiStatus::Ready { .. }) {
            return Err("HP WMI unavailable or not elevated".to_string());
        }
        let payload = [policy.code(), 0, 0, 0];
        let (rc, _) = self.bios_call_128(CMD_SET_PERFORMANCE_MODE, &payload)?;
        if rc == 0 {
            Ok(())
        } else {
            Err(format!("HP BIOS rejected thermal policy (code {rc})"))
        }
    }

    /// Sets CPU and GPU fan levels safely (`0..=80%` HARD CEILING — NEVER 100%).
    pub fn set_fan_levels_safe(&self, cpu_pct: u8, gpu_pct: u8) -> Result<(), String> {
        if !matches!(self.status, HpWmiStatus::Ready { .. }) {
            return Err("HP WMI unavailable or not elevated".to_string());
        }
        let levels = encode_safe_fan_levels(cpu_pct, gpu_pct, self.cpu_max_lvl, self.gpu_max_lvl);
        let (rc, _) = self.bios_call_128(CMD_VICTUS_S_FAN_SPEED_SET, &levels)?;
        if rc == 0 {
            let active = levels[0] > 0 || levels[1] > 0;
            self.manual_active.set(active);
            self.last_keepalive.set(active.then(Instant::now));
            Ok(())
        } else {
            Err(format!("HP BIOS rejected fan target (code {rc})"))
        }
    }

    pub fn needs_keepalive(&self) -> bool {
        if !self.manual_active.get() {
            return false;
        }
        needs_keepalive_elapsed(self.last_keepalive.get(), Instant::now())
    }

    /// Refreshes an active `0x2E` manual fan target every 45 s so HP BIOS doesn't auto-revert.
    pub fn keep_alive_tick(&self, cpu_pct: u8, gpu_pct: u8) -> Result<(), String> {
        if !self.needs_keepalive() {
            return Ok(());
        }
        self.set_fan_levels_safe(cpu_pct, gpu_pct)
    }

    /// Hands fan control cleanly back to HP BIOS automatic thermal management.
    pub fn restore_auto_fans(&self) -> Result<(), String> {
        if !matches!(self.status, HpWmiStatus::Ready { .. }) {
            return Ok(());
        }
        let _ = self.bios_call_128(CMD_VICTUS_S_FAN_SPEED_SET, &[0, 0]);
        let _ = self.set_thermal_policy(ThermalPolicy::Auto);
        self.manual_active.set(false);
        self.last_keepalive.set(None);
        Ok(())
    }

    fn has_bios_event_schema(&self) -> bool {
        let Some(services) = self.services.as_ref() else {
            return false;
        };
        let mut cls: Option<IWbemClassObject> = None;
        unsafe {
            services
                .GetObject(&BSTR::from("HP_BIOSEvent"), Default::default(), None, Some(&mut cls), None)
                .is_ok()
                && cls.is_some()
        }
    }
}

pub fn needs_keepalive_elapsed(last: Option<Instant>, now: Instant) -> bool {
    match last {
        None => true,
        Some(prev) => now.saturating_duration_since(prev) >= Duration::from_secs(KEEPALIVE_INTERVAL_SECS),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WmiCmdProbe {
    pub command: String,
    pub ok: bool,
    pub return_code: Option<u32>,
    pub raw_hex: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WmiProbeReport {
    pub version: String,
    pub elevated: bool,
    pub manufacturer: String,
    pub model: String,
    pub board_id: String,
    pub bios_version: String,
    pub cpu_name: String,
    pub wmi_status: HpWmiStatus,
    pub hp_bios_event_schema: bool,
    pub cmd_0x2d_victus_s_rpm: WmiCmdProbe,
    pub cmd_0x2f_fan_table: WmiCmdProbe,
    pub cmd_0x11_legacy_fan: WmiCmdProbe,
    pub acpi_temp_c: Option<f32>,
    pub acpi_temp_error: Option<String>,
}

fn format_hex_preview(bytes: &[u8]) -> String {
    let preview_len = bytes.len().min(32);
    bytes[..preview_len]
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn skipped_probe(cmd: &str, reason: &str) -> WmiCmdProbe {
    WmiCmdProbe {
        command: cmd.to_string(),
        ok: false,
        return_code: None,
        raw_hex: None,
        error: Some(reason.to_string()),
    }
}

fn run_readonly_cmd_probe(client: &HpWmiClient, label: &str, cmd_type: u32) -> WmiCmdProbe {
    match client.bios_call_128(cmd_type, &[]) {
        Ok((rc, data)) => WmiCmdProbe {
            command: label.to_string(),
            ok: rc == 0,
            return_code: Some(rc),
            raw_hex: (!data.is_empty()).then(|| format_hex_preview(&data)),
            error: None,
        },
        Err(e) => WmiCmdProbe {
            command: label.to_string(),
            ok: false,
            return_code: None,
            raw_hex: None,
            error: Some(e),
        },
    }
}

/// Generates a strictly read-only HP WMI diagnostic report.
/// Safe to call unprivileged (reports `NotElevated` cleanly without errors or writes).
pub fn probe_wmi_report() -> WmiProbeReport {
    let hw = detect_hardware();
    let elevated = is_elevated();

    if !elevated {
        let reason = "Not elevated (run as Admin to query root\\WMI:hpqBIntM)";
        return WmiProbeReport {
            version: env!("CARGO_PKG_VERSION").to_string(),
            elevated: false,
            manufacturer: hw.manufacturer,
            model: hw.model,
            board_id: hw.board_id,
            bios_version: hw.bios_version,
            cpu_name: hw.cpu_name,
            wmi_status: HpWmiStatus::NotElevated,
            hp_bios_event_schema: false,
            cmd_0x2d_victus_s_rpm: skipped_probe("0x2D", reason),
            cmd_0x2f_fan_table: skipped_probe("0x2F", reason),
            cmd_0x11_legacy_fan: skipped_probe("0x11", reason),
            acpi_temp_c: None,
            acpi_temp_error: Some("Access denied unprivileged".to_string()),
        };
    }

    let client = HpWmiClient::probe();
    let hp_bios_event_schema = client.has_bios_event_schema();
    let (c2d, c2f, c11) = if client.services.is_some() && client.instance_path.is_some() {
        (
            run_readonly_cmd_probe(&client, "0x2D", CMD_VICTUS_S_FAN_SPEED_GET),
            run_readonly_cmd_probe(&client, "0x2F", CMD_VICTUS_S_GET_FAN_TABLE),
            run_readonly_cmd_probe(&client, "0x11", CMD_FAN_SPEED_GET_LEGACY),
        )
    } else {
        let reason = "hpqBIntM unavailable";
        (
            skipped_probe("0x2D", reason),
            skipped_probe("0x2F", reason),
            skipped_probe("0x11", reason),
        )
    };
    let acpi_temp_c = client.read_cpu_temp_wmi();
    let acpi_temp_error = acpi_temp_c
        .is_none()
        .then(|| "MSAcpi_ThermalZoneTemperature unavailable".to_string());

    WmiProbeReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        elevated: true,
        manufacturer: hw.manufacturer,
        model: hw.model,
        board_id: hw.board_id,
        bios_version: hw.bios_version,
        cpu_name: hw.cpu_name,
        wmi_status: client.status(),
        hp_bios_event_schema,
        cmd_0x2d_victus_s_rpm: c2d,
        cmd_0x2f_fan_table: c2f,
        cmd_0x11_legacy_fan: c11,
        acpi_temp_c,
        acpi_temp_error,
    }
}

/// Writes the read-only WMI diagnostic report to `%TEMP%\victus_wmi_probe.json`.
pub fn write_wmi_probe_temp() -> Result<PathBuf, String> {
    let report = probe_wmi_report();
    let json = serde_json::to_string_pretty(&report)
        .map_err(|e| format!("Failed to serialize WMI report: {e}"))?;
    let path = std::env::temp_dir().join("victus_wmi_probe.json");
    std::fs::write(&path, json).map_err(|e| format!("Failed to write WMI probe: {e}"))?;
    Ok(path)
}

impl Drop for HpWmiClient {
    fn drop(&mut self) {
        if self.manual_active.get() {
            let _ = self.restore_auto_fans();
        }
    }
}

fn decode_fan_table_max_levels(data: &[u8]) -> Option<(u8, u8)> {
    // Expect at least a tiny header; validate sane level bounds (20..=100).
    if data.len() < 4 {
        return None;
    }
    let c_max = data[0];
    let g_max = data[1];
    if (20..=100).contains(&c_max) && (20..=100).contains(&g_max) {
        Some((c_max, g_max))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_safe_fan_levels_hard_caps_at_80_pct() {
        let levels = encode_safe_fan_levels(100, 95, 55, 55);
        // 80% of 55 = 44 (never 55 / 100%).
        assert_eq!(levels, [44, 44]);
        assert_eq!(encode_safe_fan_levels(0, 50, 55, 55), [0, 28]);
    }

    #[test]
    fn decode_victus_s_rpms_handles_valid_and_short() {
        assert_eq!(decode_victus_s_fan_rpms(&[22, 24]), (Some(2200), Some(2400)));
        assert_eq!(decode_victus_s_fan_rpms(&[0, 0]), (Some(0), Some(0)));
        assert_eq!(decode_victus_s_fan_rpms(&[200, 10]), (None, Some(1000)));
        assert_eq!(decode_victus_s_fan_rpms(&[22]), (None, None));
    }

    #[test]
    fn decode_acpi_thermal_sanity_checks() {
        assert_eq!(decode_acpi_thermal_dk(3232), Some(50.05002));
        assert_eq!(decode_acpi_thermal_dk(0), None);
        assert_eq!(decode_acpi_thermal_dk(5000), None); // 226°C rejected
    }

    #[test]
    fn thermal_policy_parsing_and_codes() {
        assert_eq!(ThermalPolicy::Cool.code(), 0x50);
        assert_eq!(ThermalPolicy::Auto.code(), 0x30);
        assert_eq!(ThermalPolicy::Perf.code(), 0x31);
        assert_eq!(ThermalPolicy::from_str_loose("cool"), Some(ThermalPolicy::Cool));
        assert_eq!(ThermalPolicy::from_str_loose("auto"), Some(ThermalPolicy::Auto));
        assert_eq!(ThermalPolicy::from_str_loose("perf"), Some(ThermalPolicy::Perf));
    }

    #[test]
    fn keepalive_interval_triggers_after_45s() {
        let now = Instant::now();
        assert!(needs_keepalive_elapsed(None, now));
        assert!(!needs_keepalive_elapsed(
            Some(now),
            now + Duration::from_secs(44)
        ));
        assert!(needs_keepalive_elapsed(
            Some(now),
            now + Duration::from_secs(45)
        ));
    }
}
