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
const CMD_FAN_COUNT_GET: u32 = 0x10;
const CMD_FAN_SPEED_GET_LEGACY: u32 = 0x11;
const CMD_SET_PERFORMANCE_MODE: u32 = 0x1A;
const CMD_GPU_THERMAL_MODE_GET: u32 = 0x21;
const CMD_SECONDARY_TEMP_GET: u32 = 0x23;
const CMD_SYSTEM_DESIGN_DATA_GET: u32 = 0x28;
const CMD_FAN_MODE_GET: u32 = 0x2C;
const CMD_VICTUS_S_FAN_SPEED_GET: u32 = 0x2D;
const CMD_VICTUS_S_FAN_SPEED_SET: u32 = 0x2E;
const CMD_VICTUS_S_GET_FAN_TABLE: u32 = 0x2F;

/// HP Victus BIOS reverts manual `0x2E` targets to Auto after ~120 s.
/// Refresh safely every 45 s while a custom fan curve is actively enabled.
pub const KEEPALIVE_INTERVAL_SECS: u64 = 45;
const KEEPALIVE_FAIL_BACKOFF_SECS: u64 = 20;
const KEEPALIVE_MAX_FAILS: u32 = 3;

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

/// Relaunches VictusControl elevated via UAC on explicit user request (`--tab fans --wait-mutex`).
pub fn relaunch_as_admin() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Executable path error: {e}"))?;
    let wide_exe = to_wide_null(&exe.to_string_lossy());
    let wide_args = to_wide_null("--tab fans --wait-mutex");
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

/// Encodes the HP BIOS `0x1A` performance/thermal policy payload: `[0xFF, policy, by_bios, 0x00]`.
pub const fn encode_thermal_policy_payload(policy: ThermalPolicy, by_bios: bool) -> [u8; 4] {
    [0xFF, policy.code(), if by_bios { 1 } else { 0 }, 0x00]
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

/// Decodes legacy HP `0x11` fan query response (big-endian u16 RPM at bytes `[2..4]`).
pub fn decode_legacy_fan_rpm(data: &[u8]) -> Option<u16> {
    if data.len() < 4 {
        return None;
    }
    let rpm = u16::from_be_bytes([data[2], data[3]]);
    (rpm <= 7500).then_some(rpm)
}

/// Single entry from the HP Victus S `0x2F` BIOS fan table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FanTableEntry {
    pub cpu_lvl: u8,
    pub gpu_lvl: u8,
    pub noise_db: u8,
}

/// Decodes HP Victus S `0x2F` fan table entries: skips the 2-byte header
/// (`num_fans`, `entry_count`) and parses 3-byte tuples `(cpu_lvl, gpu_lvl, noise_db)`.
pub fn decode_fan_table_entries(data: &[u8]) -> Vec<FanTableEntry> {
    if data.len() < 5 {
        return Vec::new();
    }
    let declared = data[1] as usize;
    let raw_entries = &data[2..];
    let mut out = Vec::new();
    for (idx, chunk) in raw_entries.as_chunks::<3>().0.iter().enumerate() {
        if declared > 0 && declared <= 42 && idx >= declared {
            break;
        }
        let cpu_lvl = chunk[0];
        let gpu_lvl = chunk[1];
        let noise_db = chunk[2];
        if cpu_lvl == 0 && gpu_lvl == 0 && noise_db == 0 {
            break;
        }
        if cpu_lvl <= 100 && gpu_lvl <= 100 {
            out.push(FanTableEntry {
                cpu_lvl,
                gpu_lvl,
                noise_db,
            });
        }
    }
    out
}

/// Decodes HP Victus S `0x2F` fan table max levels: returns `Some((cpu_max, gpu_max))`.
pub fn decode_fan_table_max_levels(data: &[u8]) -> Option<(u8, u8)> {
    let entries = decode_fan_table_entries(data);
    let cpu_max = entries.iter().map(|e| e.cpu_lvl).max().unwrap_or(0);
    let gpu_max = entries.iter().map(|e| e.gpu_lvl).max().unwrap_or(0);
    if (20..=100).contains(&cpu_max) && (20..=100).contains(&gpu_max) {
        Some((cpu_max, gpu_max))
    } else {
        None
    }
}

/// Maps a safe fan target `%` (hard-capped at `MAX_SAFE_FAN_PCT` = 80%) to `(cpu_lvl, gpu_lvl)`
/// respecting the board's real `0x2F` minimum non-zero spin level and max level.
pub fn encode_safe_fan_levels_with_table(
    cpu_pct: u8,
    gpu_pct: u8,
    table: &[FanTableEntry],
    cpu_max_lvl: u8,
    gpu_max_lvl: u8,
) -> [u8; 2] {
    let mut levels = encode_safe_fan_levels(cpu_pct, gpu_pct, cpu_max_lvl, gpu_max_lvl);
    if !table.is_empty() {
        let min_cpu = table
            .iter()
            .filter(|e| e.cpu_lvl > 0)
            .map(|e| e.cpu_lvl)
            .min()
            .unwrap_or(0);
        let min_gpu = table
            .iter()
            .filter(|e| e.gpu_lvl > 0)
            .map(|e| e.gpu_lvl)
            .min()
            .unwrap_or(0);
        if cpu_pct > 0 && levels[0] > 0 && levels[0] < min_cpu {
            levels[0] = min_cpu;
        }
        if gpu_pct > 0 && levels[1] > 0 && levels[1] < min_gpu {
            levels[1] = min_gpu;
        }
    }
    let cpu_cap = ((MAX_SAFE_FAN_PCT as f32 / 100.0) * cpu_max_lvl as f32).round() as u8;
    let gpu_cap = ((MAX_SAFE_FAN_PCT as f32 / 100.0) * gpu_max_lvl as f32).round() as u8;
    [levels[0].min(cpu_cap).min(cpu_max_lvl), levels[1].min(gpu_cap).min(gpu_max_lvl)]
}

/// Estimates `(rpm, noise_db)` from the parsed `0x2F` table for a given safe fan `%`.
pub fn estimate_fan_rpm_and_db(pct: u8, table: &[FanTableEntry]) -> Option<(u16, Option<u8>)> {
    if table.is_empty() {
        return None;
    }
    let cpu_max = table.iter().map(|e| e.cpu_lvl).max().unwrap_or(0);
    let gpu_max = table.iter().map(|e| e.gpu_lvl).max().unwrap_or(0);
    if cpu_max < 20 || gpu_max < 20 {
        return None;
    }
    let [lvl, _] = encode_safe_fan_levels_with_table(pct, pct, table, cpu_max, gpu_max);
    let best = table
        .iter()
        .min_by_key(|e| (e.cpu_lvl as i32 - lvl as i32).abs())?;
    let db = (best.noise_db > 0 && best.noise_db <= 80).then_some(best.noise_db);
    Some((lvl as u16 * 100, db))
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

// CRITICAL DROP ORDER: `IWbemServices` is returned FIRST so Rust drops it
// BEFORE `ComGuard` runs `CoUninitialize()`.
fn connect_root_wmi() -> Result<(IWbemServices, ComGuard), String> {
    let com = ComGuard::init();
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("WbemLocator failed: {e}"))?;
        let ns = BSTR::from("ROOT\\WMI");
        let services = locator
            .ConnectServer(
                &ns,
                &BSTR::default(),
                &BSTR::default(),
                &BSTR::default(),
                0,
                &BSTR::default(),
                None,
            )
            .map_err(|e| format!("ConnectServer ROOT\\WMI failed: {e}"))?;
        CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
        .map_err(|e| format!("CoSetProxyBlanket failed: {e}"))?;
        Ok((services, com))
    }
}

fn get_hpqb_instance_path(services: &IWbemServices) -> Result<BSTR, String> {
    unsafe {
        let cls = BSTR::from("hpqBIntM");
        let enumerator = services
            .CreateInstanceEnum(
                &cls,
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )
            .map_err(|e| format!("hpqBIntM enum failed: {e}"))?;
        let mut objs: [Option<IWbemClassObject>; 1] = [None];
        let mut returned: u32 = 0;
        let hr = enumerator.Next(WBEM_INFINITE, &mut objs, &mut returned);
        if hr.is_err() || returned == 0 {
            return Err("hpqBIntM instance not found".to_string());
        }
        let obj = objs[0]
            .as_ref()
            .ok_or_else(|| "hpqBIntM instance null".to_string())?;
        let mut path_var = VARIANT::default();
        obj.Get(w!("__PATH"), 0, &mut path_var, None, None)
            .map_err(|e| format!("hpqBIntM __PATH missing: {e}"))?;
        BSTR::try_from(&path_var).map_err(|_| "hpqBIntM __PATH invalid type".to_string())
    }
}

/// Safe HP BIOS WMI client (`root\WMI:hpqBIntM`).
/// Probes once lazily when elevated. NEVER invokes `0x27` (100% fan) or raw EC writes.
/// CRITICAL: `_com` MUST remain the LAST field so `services` releases BEFORE `CoUninitialize()`.
pub struct HpWmiClient {
    status: HpWmiStatus,
    services: Option<IWbemServices>,
    instance_path: Option<BSTR>,
    use_victus_s_rpm: bool,
    fan_table: Vec<FanTableEntry>,
    cpu_max_lvl: Option<u8>,
    gpu_max_lvl: Option<u8>,
    last_policy: Cell<ThermalPolicy>,
    manual_active: Cell<bool>,
    last_keepalive: Cell<Option<Instant>>,
    keepalive_fails: Cell<u32>,
    keepalive_backoff_until: Cell<Option<Instant>>,
    _com: Option<ComGuard>,
}

impl HpWmiClient {
    pub fn not_elevated() -> Self {
        Self::with_status(HpWmiStatus::NotElevated, None)
    }

    fn with_status(status: HpWmiStatus, com: Option<ComGuard>) -> Self {
        Self {
            status,
            services: None,
            instance_path: None,
            use_victus_s_rpm: false,
            fan_table: Vec::new(),
            cpu_max_lvl: None,
            gpu_max_lvl: None,
            last_policy: Cell::new(ThermalPolicy::Auto),
            manual_active: Cell::new(false),
            last_keepalive: Cell::new(None),
            keepalive_fails: Cell::new(0),
            keepalive_backoff_until: Cell::new(None),
            _com: com,
        }
    }

    /// Probes HP BIOS WMI strictly READ-ONLY. Never sends write commands during probe.
    pub fn probe() -> Self {
        if !is_elevated() {
            return Self::not_elevated();
        }

        let Ok((services, com)) = connect_root_wmi() else {
            return Self::with_status(HpWmiStatus::Unsupported, None);
        };

        let Ok(instance_path) = get_hpqb_instance_path(&services) else {
            drop(services);
            return Self::with_status(HpWmiStatus::Unsupported, Some(com));
        };

        let mut client = Self {
            status: HpWmiStatus::Unsupported,
            services: Some(services),
            instance_path: Some(instance_path),
            use_victus_s_rpm: false,
            fan_table: Vec::new(),
            cpu_max_lvl: None,
            gpu_max_lvl: None,
            last_policy: Cell::new(ThermalPolicy::Auto),
            manual_active: Cell::new(false),
            last_keepalive: Cell::new(None),
            keepalive_fails: Cell::new(0),
            keepalive_backoff_until: Cell::new(None),
            _com: Some(com),
        };

        let mut has_rpm = false;
        let zero4 = [0u8; 4];
        if let Ok((0, _)) = client.bios_call_128(CMD_VICTUS_S_FAN_SPEED_GET, &zero4) {
            client.use_victus_s_rpm = true;
            has_rpm = true;
        } else if let Ok((0, _)) = client.bios_call_128(CMD_FAN_SPEED_GET_LEGACY, &zero4) {
            has_rpm = true;
        }

        let mut has_table = false;
        if let Ok((0, tbl)) = client.bios_call_128(CMD_VICTUS_S_GET_FAN_TABLE, &zero4) {
            let entries = decode_fan_table_entries(&tbl);
            if let Some((c_max, g_max)) = decode_fan_table_max_levels(&tbl) {
                client.fan_table = entries;
                client.cpu_max_lvl = Some(c_max);
                client.gpu_max_lvl = Some(g_max);
                has_table = true;
            }
        }

        let has_thermal_policy = client.use_victus_s_rpm || has_table;
        let has_fan_control = client.use_victus_s_rpm && has_table;

        client.status = if has_rpm || has_table {
            HpWmiStatus::Ready {
                has_rpm,
                has_table,
                has_thermal_policy,
                has_fan_control,
            }
        } else {
            HpWmiStatus::Unsupported
        };
        client
    }

    pub fn status(&self) -> HpWmiStatus {
        self.status
    }

    pub fn fan_table(&self) -> &[FanTableEntry] {
        &self.fan_table
    }

    pub fn max_fan_rpms(&self) -> Option<(u16, u16)> {
        Some((
            self.cpu_max_lvl? as u16 * 100,
            self.gpu_max_lvl? as u16 * 100,
        ))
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
                .GetObject(
                    &BSTR::from("hpqBDataIn"),
                    Default::default(),
                    None,
                    Some(&mut data_in_cls),
                    None,
                )
                .map_err(|e| format!("hpqBDataIn missing: {e}"))?;
            let data_in = data_in_cls
                .ok_or_else(|| "hpqBDataIn null".to_string())?
                .SpawnInstance(0)
                .map_err(|e| format!("hpqBDataIn SpawnInstance failed: {e}"))?;

            // `hpqBDataIn.hpqBData` carries `[WmiSizeIs("Size")]`: array length MUST equal `Size`,
            // otherwise WMI rejects ExecMethod with `0x80041008` (`WBEM_E_INVALID_PARAMETER`).
            let copy_len = payload.len().min(128);
            let slice = &payload[..copy_len];

            let v_sign = make_variant_u8_array(&HP_WMI_SIGN)?;
            let v_cmd = make_variant_i4(HP_WMI_COMMAND);
            let v_cmd_type = make_variant_i4(cmd_type);
            let v_size = make_variant_i4(copy_len as u32);
            let v_data = make_variant_u8_array(slice)?;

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
                .GetObject(
                    &BSTR::from("hpqBIntM"),
                    Default::default(),
                    None,
                    Some(&mut intm_cls),
                    None,
                )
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
        if self.use_victus_s_rpm {
            match self.bios_call_128(CMD_VICTUS_S_FAN_SPEED_GET, &[0u8; 4]) {
                Ok((0, data)) => decode_victus_s_fan_rpms(&data),
                _ => (None, None),
            }
        } else {
            let cpu = match self.bios_call_128(CMD_FAN_SPEED_GET_LEGACY, &[0, 0, 0, 0]) {
                Ok((0, data)) => decode_legacy_fan_rpm(&data),
                _ => None,
            };
            let gpu = match self.bios_call_128(CMD_FAN_SPEED_GET_LEGACY, &[1, 0, 0, 0]) {
                Ok((0, data)) => decode_legacy_fan_rpm(&data),
                _ => None,
            };
            (cpu, gpu)
        }
    }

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
        if !matches!(
            self.status,
            HpWmiStatus::Ready {
                has_thermal_policy: true,
                ..
            }
        ) {
            return Err("HP WMI thermal policy unavailable or not elevated".to_string());
        }
        let payload = encode_thermal_policy_payload(policy, true);
        let (rc, _) = self.bios_call_128(CMD_SET_PERFORMANCE_MODE, &payload)?;
        if rc == 0 {
            self.last_policy.set(policy);
            Ok(())
        } else {
            Err(format!("HP BIOS rejected thermal policy (code {rc})"))
        }
    }

    /// Sets CPU and GPU fan levels safely (`<= 80%` hard cap).
    /// Refuses manual `0x2E` writes unless a verified `0x2F` fan table was parsed.
    /// Treats `(0, 0)` as `restore_auto_fans()` (never sends raw `0x2E [0, 0]`!).
    pub fn set_fan_levels_safe(&self, cpu_pct: u8, gpu_pct: u8) -> Result<(), String> {
        if cpu_pct == 0 && gpu_pct == 0 {
            return self.restore_auto_fans();
        }
        let (Some(cpu_max_lvl), Some(gpu_max_lvl)) = (self.cpu_max_lvl, self.gpu_max_lvl) else {
            return Err("Manual fan control disabled: no verified 0x2F fan table".to_string());
        };
        if !matches!(
            self.status,
            HpWmiStatus::Ready {
                has_fan_control: true,
                ..
            }
        ) {
            return Err("HP WMI fan control unavailable or not elevated".to_string());
        }
        let levels = encode_safe_fan_levels_with_table(
            cpu_pct,
            gpu_pct,
            &self.fan_table,
            cpu_max_lvl,
            gpu_max_lvl,
        );
        let (rc, _) = self.bios_call_128(CMD_VICTUS_S_FAN_SPEED_SET, &levels)?;
        if rc == 0 {
            self.manual_active.set(true);
            self.last_keepalive.set(Some(Instant::now()));
            self.keepalive_fails.set(0);
            self.keepalive_backoff_until.set(None);
            Ok(())
        } else {
            Err(format!("HP BIOS rejected fan target (code {rc})"))
        }
    }

    pub fn needs_keepalive(&self) -> bool {
        if !self.manual_active.get() {
            return false;
        }
        if let Some(until) = self.keepalive_backoff_until.get() {
            if Instant::now() < until {
                return false;
            }
        }
        needs_keepalive_elapsed(self.last_keepalive.get(), Instant::now())
    }

    /// Refreshes an active `0x2E` manual fan target every 45 s with failure backoff.
    /// After 3 consecutive failures, attempts to restore BIOS Auto to avoid stale states.
    pub fn keep_alive_tick(&self, cpu_pct: u8, gpu_pct: u8) -> Result<(), String> {
        if !self.needs_keepalive() {
            return Ok(());
        }
        match self.set_fan_levels_safe(cpu_pct, gpu_pct) {
            Ok(()) => Ok(()),
            Err(e) => {
                let fails = self.keepalive_fails.get().saturating_add(1);
                self.keepalive_fails.set(fails);
                self.keepalive_backoff_until
                    .set(Some(Instant::now() + Duration::from_secs(KEEPALIVE_FAIL_BACKOFF_SECS)));
                if fails >= KEEPALIVE_MAX_FAILS {
                    let _ = self.restore_auto_fans();
                }
                Err(e)
            }
        }
    }

    /// Restores HP BIOS automatic thermal/fan management via `0x1A` `[0xFF, policy, 1, 0]`.
    /// Never sends `0x2E [0, 0]`. Clears `manual_active` ONLY when BIOS confirms `rc == 0`.
    pub fn restore_auto_fans(&self) -> Result<(), String> {
        if !matches!(self.status, HpWmiStatus::Ready { .. }) {
            return Ok(());
        }
        let payload = encode_thermal_policy_payload(self.last_policy.get(), true);
        let (rc, _) = self.bios_call_128(CMD_SET_PERFORMANCE_MODE, &payload)?;
        if rc == 0 {
            self.manual_active.set(false);
            self.last_keepalive.set(None);
            self.keepalive_fails.set(0);
            self.keepalive_backoff_until.set(None);
            Ok(())
        } else {
            Err(format!("Failed to restore BIOS Auto fans (code {rc})"))
        }
    }

    fn has_bios_event_schema(&self) -> bool {
        let Some(services) = self.services.as_ref() else {
            return false;
        };
        let mut cls: Option<IWbemClassObject> = None;
        unsafe {
            services
                .GetObject(
                    &BSTR::from("HP_BIOSEvent"),
                    Default::default(),
                    None,
                    Some(&mut cls),
                    None,
                )
                .is_ok()
                && cls.is_some()
        }
    }
}

impl Drop for HpWmiClient {
    fn drop(&mut self) {
        if self.manual_active.get() {
            let _ = self.restore_auto_fans();
        }
        // Release WMI COM interfaces explicitly before `_com` calls `CoUninitialize()`.
        self.instance_path = None;
        self.services = None;
    }
}

pub fn needs_keepalive_elapsed(last: Option<Instant>, now: Instant) -> bool {
    match last {
        None => true,
        Some(prev) => {
            now.saturating_duration_since(prev) >= Duration::from_secs(KEEPALIVE_INTERVAL_SECS)
        }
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
    pub fan_table_entries: usize,
    pub fan_max_rpms: Option<(u16, u16)>,
    pub cmd_0x10_fan_count: WmiCmdProbe,
    pub cmd_0x21_gpu_thermal: WmiCmdProbe,
    pub cmd_0x23_secondary_temp: WmiCmdProbe,
    pub cmd_0x28_design_data: WmiCmdProbe,
    pub cmd_0x2c_fan_mode: WmiCmdProbe,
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
    match client.bios_call_128(cmd_type, &[0u8; 4]) {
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
            fan_table_entries: 0,
            fan_max_rpms: None,
            cmd_0x10_fan_count: skipped_probe("0x10", reason),
            cmd_0x21_gpu_thermal: skipped_probe("0x21", reason),
            cmd_0x23_secondary_temp: skipped_probe("0x23", reason),
            cmd_0x28_design_data: skipped_probe("0x28", reason),
            cmd_0x2c_fan_mode: skipped_probe("0x2C", reason),
            cmd_0x2d_victus_s_rpm: skipped_probe("0x2D", reason),
            cmd_0x2f_fan_table: skipped_probe("0x2F", reason),
            cmd_0x11_legacy_fan: skipped_probe("0x11", reason),
            acpi_temp_c: None,
            acpi_temp_error: Some("Access denied unprivileged".to_string()),
        };
    }

    let client = HpWmiClient::probe();
    let hp_bios_event_schema = client.has_bios_event_schema();
    let (c10, c21, c23, c28, c2c, c2d, c2f, c11) =
        if client.services.is_some() && client.instance_path.is_some() {
            (
                run_readonly_cmd_probe(&client, "0x10", CMD_FAN_COUNT_GET),
                run_readonly_cmd_probe(&client, "0x21", CMD_GPU_THERMAL_MODE_GET),
                run_readonly_cmd_probe(&client, "0x23", CMD_SECONDARY_TEMP_GET),
                run_readonly_cmd_probe(&client, "0x28", CMD_SYSTEM_DESIGN_DATA_GET),
                run_readonly_cmd_probe(&client, "0x2C", CMD_FAN_MODE_GET),
                run_readonly_cmd_probe(&client, "0x2D", CMD_VICTUS_S_FAN_SPEED_GET),
                run_readonly_cmd_probe(&client, "0x2F", CMD_VICTUS_S_GET_FAN_TABLE),
                run_readonly_cmd_probe(&client, "0x11", CMD_FAN_SPEED_GET_LEGACY),
            )
        } else {
            let reason = "hpqBIntM unavailable";
            (
                skipped_probe("0x10", reason),
                skipped_probe("0x21", reason),
                skipped_probe("0x23", reason),
                skipped_probe("0x28", reason),
                skipped_probe("0x2C", reason),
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
        fan_table_entries: client.fan_table.len(),
        fan_max_rpms: client.max_fan_rpms(),
        cmd_0x10_fan_count: c10,
        cmd_0x21_gpu_thermal: c21,
        cmd_0x23_secondary_temp: c23,
        cmd_0x28_design_data: c28,
        cmd_0x2c_fan_mode: c2c,
        cmd_0x2d_victus_s_rpm: c2d,
        cmd_0x2f_fan_table: c2f,
        cmd_0x11_legacy_fan: c11,
        acpi_temp_c,
        acpi_temp_error,
    }
}

pub fn write_wmi_probe_temp() -> Result<PathBuf, String> {
    let report = probe_wmi_report();
    let json = serde_json::to_string_pretty(&report)
        .map_err(|e| format!("Failed to serialize WMI report: {e}"))?;
    let path = std::env::temp_dir().join("victus_wmi_probe.json");
    std::fs::write(&path, json).map_err(|e| format!("Failed to write WMI probe: {e}"))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_safe_fan_levels_hard_caps_at_80_pct() {
        let levels = encode_safe_fan_levels(100, 95, 55, 55);
        assert_eq!(levels, [44, 44]);
        assert_eq!(encode_safe_fan_levels(0, 50, 55, 55), [0, 28]);
    }

    #[test]
    fn decode_victus_s_rpms_and_legacy_be16() {
        assert_eq!(decode_victus_s_fan_rpms(&[22, 24]), (Some(2200), Some(2400)));
        assert_eq!(decode_victus_s_fan_rpms(&[0, 0]), (Some(0), Some(0)));
        assert_eq!(decode_victus_s_fan_rpms(&[200, 10]), (None, Some(1000)));
        assert_eq!(decode_victus_s_fan_rpms(&[22]), (None, None));

        assert_eq!(decode_legacy_fan_rpm(&[0, 0, 0x0B, 0xB8]), Some(3000));
        assert_eq!(decode_legacy_fan_rpm(&[0, 0, 0xFF, 0xFF]), None);
    }

    #[test]
    fn decode_fan_table_skips_2_byte_header() {
        // Header (2 bytes): [2, 2] + two 3-byte entries: [25, 22, 30], [52, 48, 45]
        let raw = [2, 2, 25, 22, 30, 52, 48, 45];
        assert_eq!(decode_fan_table_max_levels(&raw), Some((52, 48)));
        // Header-only or malformed bytes rejected (previously misread header!).
        assert_eq!(decode_fan_table_max_levels(&[40, 40, 0, 0]), None);
    }

    #[test]
    fn fan_table_clamps_to_min_nonzero_and_80_pct_cap() {
        let tbl = vec![
            FanTableEntry { cpu_lvl: 0, gpu_lvl: 0, noise_db: 15 },
            FanTableEntry { cpu_lvl: 18, gpu_lvl: 21, noise_db: 25 },
            FanTableEntry { cpu_lvl: 58, gpu_lvl: 61, noise_db: 52 },
        ];
        // 15% of 58 = 9 -> clamped up to min non-zero 18 (1800 RPM) / 21 (2100 RPM)
        assert_eq!(encode_safe_fan_levels_with_table(15, 15, &tbl, 58, 61), [18, 21]);
        // 100% -> hard-capped at 80% of 58/61 = 46/49
        assert_eq!(encode_safe_fan_levels_with_table(100, 100, &tbl, 58, 61), [46, 49]);
        // 0% -> 0
        assert_eq!(encode_safe_fan_levels_with_table(0, 0, &tbl, 58, 61), [0, 0]);
        let (rpm, db) = estimate_fan_rpm_and_db(80, &tbl).unwrap();
        assert_eq!(rpm, 4600);
        assert_eq!(db, Some(52));
    }

    #[test]
    fn thermal_policy_payload_format() {
        assert_eq!(
            encode_thermal_policy_payload(ThermalPolicy::Auto, true),
            [0xFF, 0x30, 1, 0x00]
        );
        assert_eq!(
            encode_thermal_policy_payload(ThermalPolicy::Perf, false),
            [0xFF, 0x31, 0, 0x00]
        );
        assert_eq!(
            encode_thermal_policy_payload(ThermalPolicy::Cool, true),
            [0xFF, 0x50, 1, 0x00]
        );
    }

    #[test]
    fn decode_acpi_thermal_sanity_checks() {
        assert_eq!(decode_acpi_thermal_dk(3232), Some(50.05002));
        assert_eq!(decode_acpi_thermal_dk(0), None);
        assert_eq!(decode_acpi_thermal_dk(5000), None);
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
