mod render;
mod theme;
mod tray;

use crate::autostart::{is_admin_autostart_enabled, set_admin_autostart};
use crate::cli::{has_wait_mutex_flag, InitialTab};
use crate::display::{current_refresh_hz, set_refresh_hz, supported_refresh_hz};
use crate::fan_curve::{
    evaluate_curve_sanitized, sanitize_points, update_emergency_latch, FanCurveConfig,
    FanCurvePoint,
};
use crate::gpu_wake::{inspect_gpu_processes, GpuWakeReport};
use crate::hardware::{detect_hardware, read_power_status, HardwareInfo, PowerSource};
use crate::hp_wmi::{
    is_elevated, relaunch_as_admin, write_wmi_probe_temp, HpWmiClient, HpWmiStatus, ThermalPolicy,
};
use crate::i18n::{strings, Lang};
use crate::omen_key::{install_hook, set_hp_gate, uninstall_hook, OmenKeyAction};
use crate::power::{
    apply_mode_core, detect_current_mode, handle_power_source_change, mode_label,
    read_power_state, PowerMode, PowerState,
};
use crate::profiles::find_running_profile;
use crate::ryzen::{apply_apu_limits, detect_ryzenadj};
use crate::ui::render::{RenderState, Renderer, UpdateUiState};
use crate::ui::theme::{
    colorref, hit_test, x_to_temp, y_to_pct, ActiveTab, FanPolicyUi, HitCtx, HitTarget, OptionKey,
    WIN_HEIGHT, WIN_WIDTH,
};
use crate::ui::tray::{
    show_context_menu, to_wide, TrayIcon, MENU_MODE_BALANCED, MENU_MODE_PERF, MENU_MODE_SILENCE,
    MENU_OPEN, MENU_QUIT, MENU_REFRESH_BASE, WM_TRAY_ICON,
};
use crate::update::{check_latest_release, open_url, UpdateInfo};
use crate::{is_autostart_enabled, set_autostart, AppConfig, TelemetrySampler, TelemetrySnapshot};
use std::cell::RefCell;
use std::ffi::c_void;
use std::panic::catch_unwind;
use std::ptr::null;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{w, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, SetProcessWorkingSetSize,
};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, ReleaseCapture, SetCapture, TrackMouseEvent, UnregisterHotKey,
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
    VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetClientRect,
    GetMessageW, GetSystemMetrics, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SendMessageW, SetCursor, SetForegroundWindow,
    SetTimer, SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, ICON_BIG,
    ICON_SMALL, IDC_ARROW, IDC_HAND, MSG, PBT_APMPOWERSTATUSCHANGE, PBT_APMRESUMEAUTOMATIC,
    PBT_APMSUSPEND, SC_MINIMIZE, SIZE_MINIMIZED, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
    SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CANCELMODE,
    WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_HOTKEY,
    WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    WM_POWERBROADCAST, WM_RBUTTONUP, WM_SETICON, WM_SIZE, WM_SYSCOMMAND, WM_TIMER, WNDCLASSEXW,
    WS_CAPTION, WS_MINIMIZEBOX, WS_SYSMENU,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_UPDATE_RESULT: u32 = 0x8002; // WM_APP + 2
const WM_OMEN_KEY: u32 = 0x8003; // WM_APP + 3
const WM_GPU_WAKE_RESULT: u32 = 0x8004; // WM_APP + 4
const WM_WMI_DIAG_RESULT: u32 = 0x8005; // WM_APP + 5

const TIMER_TELEMETRY: usize = 1;
const TIMER_INITIAL_SAMPLE: usize = 2;
const TIMER_STATUS_CLEAR: usize = 3;
const TIMER_FAN_CURVE: usize = 4;
const TIMER_PROFILES: usize = 5;

const HOTKEY_TOGGLE_ID: i32 = 1;
const HOTKEY_VK_V: u32 = 0x56;

const TELEMETRY_INTERVAL_MS: u32 = 1500;
const INITIAL_SAMPLE_DELAY_MS: u32 = 40;
const STATUS_CLEAR_MS: u32 = 2400;
const FAN_CURVE_INTERVAL_MS: u32 = 3000;
const PROFILE_CHECK_INTERVAL_MS: u32 = 5000;

const WINDOW_STYLE_FLAGS: WINDOW_STYLE =
    WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0);

struct MutexGuard(HANDLE);

impl Drop for MutexGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = HANDLE::default();
        }
    }
}

struct AppState {
    hwnd: HWND,
    renderer: Option<Renderer>,
    tray: TrayIcon,
    sampler: TelemetrySampler,
    hardware: HardwareInfo,
    power_state: PowerState,
    last_power_source: PowerSource,
    supported_hz: Vec<u32>,
    current_hz: Option<u32>,
    snapshot: TelemetrySnapshot,
    has_sample: bool,
    config: AppConfig,
    lang: Lang,
    tab: ActiveTab,
    active_mode: PowerMode,
    autostart: bool,
    admin_autostart: bool,
    is_elevated: bool,
    wmi: Option<HpWmiClient>,
    wmi_status: HpWmiStatus,
    fan_policy: FanPolicyUi,
    curve_points: Vec<FanCurvePoint>,
    dragging_point: Option<usize>,
    last_curve_pct: u8,
    last_curve_temp: f32,
    emergency_auto_latched: bool,
    auto_restored: bool,
    active_profile_exe: Option<String>,
    profile_saved_state: Option<(PowerMode, Option<u32>)>,
    last_wmi_ui_sample: Option<Instant>,
    ryzen_detected: bool,
    diag_msg: Option<(String, bool)>,
    update_state: UpdateUiState,
    update_url: Option<String>,
    update_rx: Option<Receiver<Result<UpdateInfo, String>>>,
    gpu_wake_rx: Option<Receiver<GpuWakeReport>>,
    wmi_diag_rx: Option<Receiver<Result<(), String>>>,
    alive: Arc<AtomicBool>,
    hover: Option<HitTarget>,
    pressed: Option<HitTarget>,
    tracking_leave: bool,
    visible: bool,
    status_msg: Option<(String, bool)>,
    dpi: u32,
    msg_taskbar_created: u32,
    msg_show_existing: u32,
}

#[derive(Default)]
struct DeferredActions {
    repaint: bool,
    start_timers: bool,
    stop_timers: bool,
    start_status_timer: bool,
    stop_status_timer: bool,
    sync_curve_timer: Option<bool>,
    sync_profile_timer: Option<bool>,
    sync_omen_hook: Option<bool>,
    show_window: bool,
    hide_window: bool,
    trim_working_set: bool,
    destroy_window: bool,
    sync_hotkey: Option<bool>,
    set_cursor: Option<PCWSTR>,
    capture_mouse: Option<bool>,
    dpi_pos: Option<(i32, i32, i32, i32, u32)>,
    relaunch_admin: bool,
    open_url: Option<String>,
    apply_ryzen: Option<(PowerMode, AppConfig)>,
    toggle_autostart: Option<bool>,
    toggle_admin_autostart: Option<bool>,
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
    APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut opt) => opt.as_mut().map(f),
        Err(_) => None,
    })
}

fn with_app_ref<R>(f: impl FnOnce(&AppState) -> R) -> Option<R> {
    APP.with(|cell| match cell.try_borrow() {
        Ok(opt) => opt.as_ref().map(f),
        Err(_) => None,
    })
}

fn can_control_fans(status: HpWmiStatus) -> bool {
    matches!(status, HpWmiStatus::Ready { has_fan_control: true, .. })
}

fn can_set_policy(status: HpWmiStatus) -> bool {
    matches!(status, HpWmiStatus::Ready { has_thermal_policy: true, .. })
}

fn make_hit_ctx(s: &AppState) -> HitCtx<'_> {
    HitCtx {
        tab: s.tab,
        supported_hz: &s.supported_hz,
        is_elevated: s.is_elevated,
        admin_autostart_active: s.admin_autostart,
        profile_count: s.config.profiles.len(),
        has_policy: can_set_policy(s.wmi_status),
        has_fan_ctrl: can_control_fans(s.wmi_status),
        ryzen_detected: s.ryzen_detected,
        curve_points: &s.curve_points,
    }
}

unsafe fn set_hotkey(hwnd: HWND, enable: bool) {
    let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE_ID);
    if enable {
        let mods = HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0 | MOD_NOREPEAT.0);
        let _ = RegisterHotKey(hwnd, HOTKEY_TOGGLE_ID, mods, HOTKEY_VK_V);
    }
}

unsafe fn sync_omen_hook(hwnd: HWND, enable: bool) -> Result<(), String> {
    if enable {
        install_hook(hwnd.0 as isize, WM_OMEN_KEY)
    } else {
        uninstall_hook();
        Ok(())
    }
}

unsafe fn execute_actions(hwnd: HWND, actions: DeferredActions) {
    if let Some(capture) = actions.capture_mouse {
        if capture {
            SetCapture(hwnd);
        } else {
            let _ = ReleaseCapture();
        }
    }
    if let Some(cur_id) = actions.set_cursor {
        if let Ok(cur) = LoadCursorW(None, cur_id) {
            let _ = SetCursor(cur);
        }
    }
    if let Some(enable) = actions.sync_hotkey {
        set_hotkey(hwnd, enable);
    }
    if let Some(enable) = actions.sync_omen_hook {
        if let Err(e) = sync_omen_hook(hwnd, enable) {
            with_app(|s| {
                s.status_msg = Some((e, true));
            });
            let _ = SetTimer(hwnd, TIMER_STATUS_CLEAR, STATUS_CLEAR_MS, None);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
    if let Some(url) = actions.open_url {
        if let Err(e) = open_url(&url) {
            with_app(|s| s.diag_msg = Some((e, true)));
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
    if let Some((mode, cfg)) = actions.apply_ryzen {
        if let Err(e) = apply_apu_limits(mode, &cfg) {
            with_app(|s| s.status_msg = Some((e, true)));
            let _ = SetTimer(hwnd, TIMER_STATUS_CLEAR, STATUS_CLEAR_MS, None);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
    if let Some(next) = actions.toggle_autostart {
        let res = set_autostart(next);
        let std_on = is_autostart_enabled();
        let adm_on = is_admin_autostart_enabled();
        with_app(|s| {
            s.autostart = std_on;
            s.admin_autostart = adm_on;
            match res {
                Ok(()) => {
                    let t = strings(s.lang);
                    let suffix = if std_on { t.msg_autostart_on } else { t.msg_autostart_off };
                    s.status_msg = Some((format!("{} {}", t.opt_autostart, suffix), false));
                }
                Err(e) => s.status_msg = Some((e, true)),
            }
        });
        let _ = SetTimer(hwnd, TIMER_STATUS_CLEAR, STATUS_CLEAR_MS, None);
        let _ = InvalidateRect(hwnd, None, false);
    }
    if let Some(next) = actions.toggle_admin_autostart {
        let res = set_admin_autostart(next);
        let std_on = is_autostart_enabled();
        let adm_on = is_admin_autostart_enabled();
        with_app(|s| {
            s.autostart = std_on;
            s.admin_autostart = adm_on;
            match res {
                Ok(()) => {
                    let t = strings(s.lang);
                    let suffix = if adm_on { t.msg_autostart_on } else { t.msg_autostart_off };
                    s.status_msg = Some((format!("{} {}", t.opt_admin_autostart, suffix), false));
                }
                Err(e) => s.status_msg = Some((e, true)),
            }
        });
        let _ = SetTimer(hwnd, TIMER_STATUS_CLEAR, STATUS_CLEAR_MS, None);
        let _ = InvalidateRect(hwnd, None, false);
    }
    if actions.relaunch_admin {
        match relaunch_as_admin() {
            Ok(()) => {
                let mut cleanup = DeferredActions::default();
                with_app(|s| {
                    restore_auto_if_active(s);
                    s.tray.remove();
                    pause_state(s, &mut cleanup);
                });
                let _ = KillTimer(hwnd, TIMER_INITIAL_SAMPLE);
                let _ = KillTimer(hwnd, TIMER_TELEMETRY);
                let _ = KillTimer(hwnd, TIMER_FAN_CURVE);
                let _ = DestroyWindow(hwnd);
                return;
            }
            Err(e) => {
                with_app(|s| s.status_msg = Some((e, true)));
                let _ = SetTimer(hwnd, TIMER_STATUS_CLEAR, STATUS_CLEAR_MS, None);
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
    }
    if actions.stop_timers {
        let _ = KillTimer(hwnd, TIMER_INITIAL_SAMPLE);
        let _ = KillTimer(hwnd, TIMER_TELEMETRY);
    }
    if actions.stop_status_timer {
        let _ = KillTimer(hwnd, TIMER_STATUS_CLEAR);
    }
    if let Some(enable_curve) = actions.sync_curve_timer {
        if enable_curve {
            let _ = SetTimer(hwnd, TIMER_FAN_CURVE, FAN_CURVE_INTERVAL_MS, None);
        } else {
            let _ = KillTimer(hwnd, TIMER_FAN_CURVE);
        }
    }
    if let Some(enable_prof) = actions.sync_profile_timer {
        if enable_prof {
            let _ = SetTimer(hwnd, TIMER_PROFILES, PROFILE_CHECK_INTERVAL_MS, None);
        } else {
            let _ = KillTimer(hwnd, TIMER_PROFILES);
        }
    }
    if let Some((x, y, w, h, dpi)) = actions.dpi_pos {
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let cw = (rc.right - rc.left).max(0) as u32;
        let ch = (rc.bottom - rc.top).max(0) as u32;
        with_app(|s| {
            if let Some(r) = s.renderer.as_mut() {
                r.set_dpi(dpi, cw, ch);
            }
        });
    }
    if actions.show_window {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    if actions.hide_window {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    if actions.start_timers {
        let _ = SetTimer(hwnd, TIMER_INITIAL_SAMPLE, INITIAL_SAMPLE_DELAY_MS, None);
        let _ = SetTimer(hwnd, TIMER_TELEMETRY, TELEMETRY_INTERVAL_MS, None);
    }
    if actions.start_status_timer {
        let _ = SetTimer(hwnd, TIMER_STATUS_CLEAR, STATUS_CLEAR_MS, None);
    }
    if actions.repaint {
        let _ = InvalidateRect(hwnd, None, false);
    }
    if actions.trim_working_set {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
    if actions.destroy_window {
        let _ = DestroyWindow(hwnd);
    }
}

unsafe fn enable_dark_native_menus() {
    let Ok(uxtheme) = LoadLibraryW(w!("uxtheme.dll")) else {
        return;
    };
    if let Some(proc_addr) = GetProcAddress(uxtheme, PCSTR(135 as *const u8)) {
        type SetPreferredAppModeFn = extern "system" fn(i32) -> i32;
        let func: SetPreferredAppModeFn = std::mem::transmute(proc_addr);
        let _ = func(2);
    }
    if let Some(proc_addr) = GetProcAddress(uxtheme, PCSTR(136 as *const u8)) {
        type FlushMenuThemesFn = extern "system" fn();
        let func: FlushMenuThemesFn = std::mem::transmute(proc_addr);
        func();
    }
}

unsafe fn apply_dwm_dark_chrome(hwnd: HWND) {
    let dark: i32 = 1;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark as *const _ as *const c_void,
        std::mem::size_of::<i32>() as u32,
    );
    let corner: u32 = DWMWCP_ROUND.0 as u32;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corner as *const _ as *const c_void,
        std::mem::size_of::<u32>() as u32,
    );
    let caption_col: u32 = colorref(theme::BG_WINDOW);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_CAPTION_COLOR,
        &caption_col as *const _ as *const c_void,
        std::mem::size_of::<u32>() as u32,
    );
    let text_col: u32 = colorref(theme::TEXT_PRIMARY);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_TEXT_COLOR,
        &text_col as *const _ as *const c_void,
        std::mem::size_of::<u32>() as u32,
    );
    let border_col: u32 = colorref(theme::BORDER_HAIRLINE);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_BORDER_COLOR,
        &border_col as *const _ as *const c_void,
        std::mem::size_of::<u32>() as u32,
    );
}

unsafe fn calc_window_size(dpi: u32) -> (i32, i32) {
    let scale = dpi as f32 / 96.0;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: (WIN_WIDTH * scale).round() as i32,
        bottom: (WIN_HEIGHT * scale).round() as i32,
    };
    let _ = AdjustWindowRectExForDpi(&mut rect, WINDOW_STYLE_FLAGS, false, WINDOW_EX_STYLE(0), dpi);
    (rect.right - rect.left, rect.bottom - rect.top)
}

fn empty_snapshot() -> TelemetrySnapshot {
    TelemetrySnapshot {
        cpu_pct: None,
        cpu_mhz: None,
        cpu_temp_c: None,
        ram_used_gb: 0.0,
        ram_total_gb: 0.0,
        gpu_state: crate::GpuState::Unavailable,
        power_status: read_power_status(),
        fan_cpu_rpm: None,
        fan_gpu_rpm: None,
    }
}

fn fallback_power_state(mode: PowerMode) -> PowerState {
    read_power_state().unwrap_or(PowerState {
        active_scheme_guid: String::new(),
        active_overlay_guid: None,
        detected_mode: mode,
        ac_max_cpu_pct: 100,
        dc_max_cpu_pct: 100,
        ac_boost_mode: None,
        dc_boost_mode: None,
        hp_wmi_note: "",
    })
}

fn logical_pos(lparam: LPARAM, dpi: u32) -> (f32, f32) {
    let px = (lparam.0 & 0xFFFF) as i16 as f32;
    let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    let scale = dpi.max(96) as f32 / 96.0;
    (px / scale, py / scale)
}

fn pause_state(s: &mut AppState, actions: &mut DeferredActions) {
    s.sampler.pause();
    s.last_wmi_ui_sample = None;
    s.renderer = None;
    actions.stop_timers = true;
    let keep_curve = s.config.fan_curve.enabled && can_control_fans(s.wmi_status);
    if !keep_curve {
        actions.sync_curve_timer = Some(false);
    }
    actions.trim_working_set = true;
}

fn restore_auto_if_active(s: &mut AppState) {
    if s.auto_restored {
        return;
    }
    if s.config.fan_curve.enabled || s.last_curve_pct > 0 {
        if let Some(wmi) = &s.wmi {
            let _ = wmi.restore_auto_fans();
        }
        s.last_curve_pct = 0;
        s.emergency_auto_latched = false;
        s.auto_restored = true;
    }
}

fn prepare_show(s: &mut AppState, actions: &mut DeferredActions) {
    s.autostart = is_autostart_enabled();
    s.active_mode = detect_current_mode();
    s.power_state = fallback_power_state(s.active_mode);
    s.current_hz = current_refresh_hz();
    s.snapshot.power_status = read_power_status();
    s.visible = true;
    actions.show_window = true;
    actions.start_timers = true;
    actions.repaint = true;
}

fn prepare_hide(s: &mut AppState, actions: &mut DeferredActions) {
    s.visible = false;
    s.hover = None;
    s.pressed = None;
    s.dragging_point = None;
    s.status_msg = None;
    actions.stop_status_timer = true;
    actions.hide_window = true;
    actions.capture_mouse = Some(false);
    pause_state(s, actions);
}

fn set_status(s: &mut AppState, msg: String, is_error: bool, actions: &mut DeferredActions) {
    s.status_msg = Some((msg, is_error));
    actions.start_status_timer = true;
    if s.visible {
        actions.repaint = true;
    }
}

fn handle_guarded_power_transition(s: &mut AppState, actions: &mut DeferredActions) {
    let ps = read_power_status();
    let source = ps.source;
    s.snapshot.power_status = ps;
    if source != PowerSource::Unknown && source != s.last_power_source {
        s.last_power_source = source;
        if let Some(summary) = handle_power_source_change(source, &s.config) {
            s.active_mode = detect_current_mode();
            s.power_state = fallback_power_state(s.active_mode);
            s.current_hz = current_refresh_hz();
            s.tray.update_tooltip(s.active_mode, s.lang);
            set_status(s, summary, false, actions);
            return;
        }
    }
    if s.visible {
        actions.repaint = true;
    }
}

fn switch_mode(s: &mut AppState, mode: PowerMode, actions: &mut DeferredActions) {
    let t0 = Instant::now();
    // apply_mode_core switches Windows power scheme + saves last_mode with zero duplicate WMI/ryzenadj calls.
    match apply_mode_core(mode) {
        Ok(_) => {
            let ms = t0.elapsed().as_millis();
            s.active_mode = mode;
            s.config.last_mode = mode;
            s.power_state = fallback_power_state(mode);
            s.tray.update_tooltip(mode, s.lang);
            if !s.config.fan_curve.enabled && s.config.thermal_policy_sync && can_set_policy(s.wmi_status) {
                if let Some(wmi) = &s.wmi {
                    let (pol, ui_pol) = match mode {
                        PowerMode::Silence => (ThermalPolicy::Cool, FanPolicyUi::Cool),
                        PowerMode::Balanced => (ThermalPolicy::Auto, FanPolicyUi::Auto),
                        PowerMode::PerfMax => (ThermalPolicy::Perf, FanPolicyUi::Perf),
                    };
                    if wmi.set_thermal_policy(pol).is_ok() {
                        s.fan_policy = ui_pol;
                    }
                }
            }
            if s.config.ryzen_limits_enabled && s.is_elevated && s.ryzen_detected {
                actions.apply_ryzen = Some((mode, s.config.clone()));
            }
            set_status(s, format!("{} · {} ms", mode_label(mode, s.lang), ms), false, actions);
        }
        Err(e) => set_status(s, e, true, actions),
    }
}

fn switch_refresh(s: &mut AppState, hz: u32, actions: &mut DeferredActions) {
    match set_refresh_hz(hz) {
        Ok(()) => {
            s.current_hz = Some(hz);
            set_status(s, format!("{} Hz", hz), false, actions);
        }
        Err(e) => set_status(s, e, true, actions),
    }
}

fn switch_omen_action(s: &mut AppState, action: OmenKeyAction, actions: &mut DeferredActions) {
    if s.config.omen_key_action == action {
        return;
    }
    s.config.omen_key_action = action;
    let _ = s.config.save();
    actions.sync_omen_hook = Some(action != OmenKeyAction::Disabled);
    actions.repaint = true;
}

fn handle_omen_key(s: &mut AppState, actions: &mut DeferredActions) {
    match s.config.omen_key_action {
        OmenKeyAction::Disabled => {}
        OmenKeyAction::ToggleWindow => {
            if s.visible {
                prepare_hide(s, actions);
            } else {
                prepare_show(s, actions);
            }
        }
        OmenKeyAction::CycleMode => {
            let next = match s.active_mode {
                PowerMode::Silence => PowerMode::Balanced,
                PowerMode::Balanced => PowerMode::PerfMax,
                PowerMode::PerfMax => PowerMode::Silence,
            };
            switch_mode(s, next, actions);
        }
        OmenKeyAction::ToggleRefresh => {
            if s.supported_hz.len() >= 2 {
                let cur = s.current_hz.unwrap_or(s.supported_hz[0]);
                let idx = s.supported_hz.iter().position(|&h| h == cur).unwrap_or(0);
                let next_hz = s.supported_hz[(idx + 1) % s.supported_hz.len()];
                switch_refresh(s, next_hz, actions);
            }
        }
    }
}

fn switch_lang(s: &mut AppState, lang: Lang, actions: &mut DeferredActions) {
    if s.lang == lang {
        return;
    }
    s.lang = lang;
    s.config.language = lang.as_code().to_string();
    let _ = s.config.save();
    // Clear stale pre-localized transient messages on language change.
    s.status_msg = None;
    s.diag_msg = None;
    if let Some(r) = s.renderer.as_mut() {
        r.set_lang(lang);
    }
    s.tray.update_tooltip(s.active_mode, lang);
    actions.repaint = true;
}

fn switch_fan_policy(s: &mut AppState, pol: FanPolicyUi, actions: &mut DeferredActions) {
    let Some(wmi) = &s.wmi else { return };
    let target = match pol {
        FanPolicyUi::Cool => ThermalPolicy::Cool,
        FanPolicyUi::Auto => ThermalPolicy::Auto,
        FanPolicyUi::Perf => ThermalPolicy::Perf,
    };
    match wmi.set_thermal_policy(target) {
        Ok(()) => {
            // Manual BIOS policy overrides active custom curve cleanly.
            if s.config.fan_curve.enabled {
                s.config.fan_curve.enabled = false;
                let _ = s.config.save();
                actions.sync_curve_timer = Some(false);
            }
            s.last_curve_pct = 0;
            s.last_curve_temp = f32::NAN;
            s.emergency_auto_latched = false;
            s.fan_policy = pol;
            let t = strings(s.lang);
            let lbl = match pol {
                FanPolicyUi::Cool => t.fan_policy_cool,
                FanPolicyUi::Auto => t.fan_policy_auto,
                FanPolicyUi::Perf => t.fan_policy_perf,
            };
            set_status(s, format!("BIOS : {}", lbl), false, actions);
        }
        Err(e) => set_status(s, e, true, actions),
    }
}

fn toggle_fan_curve(s: &mut AppState, actions: &mut DeferredActions) {
    if !s.is_elevated || !can_control_fans(s.wmi_status) {
        return;
    }
    let next = !s.config.fan_curve.enabled;
    s.config.fan_curve.enabled = next;
    s.config.fan_curve.points = sanitize_points(&s.curve_points);
    let _ = s.config.save();
    s.last_curve_temp = f32::NAN;
    s.emergency_auto_latched = false;
    s.auto_restored = false;
    if next {
        actions.sync_curve_timer = Some(true);
        tick_fan_curve(s, actions);
    } else {
        actions.sync_curve_timer = Some(false);
        if let Some(wmi) = &s.wmi {
            if let Err(e) = wmi.restore_auto_fans() {
                set_status(s, e, true, actions);
            }
        }
        s.last_curve_pct = 0;
    }
    actions.repaint = true;
}

fn reset_fan_curve(s: &mut AppState, actions: &mut DeferredActions) {
    if !s.is_elevated || !can_control_fans(s.wmi_status) {
        return;
    }
    let defaults = FanCurveConfig::default();
    s.curve_points = defaults.points.clone();
    s.config.fan_curve.points = defaults.points;
    let _ = s.config.save();
    s.last_curve_temp = f32::NAN;
    if s.config.fan_curve.enabled {
        tick_fan_curve(s, actions);
    }
    actions.repaint = true;
}

fn tick_fan_curve(s: &mut AppState, actions: &mut DeferredActions) {
    if !s.config.fan_curve.enabled {
        return;
    }
    let Some(wmi) = &s.wmi else { return };
    // When hidden, never rely on frozen snapshot temp; require live WMI temp or return to BIOS Auto.
    let live_temp = if s.visible {
        wmi.read_cpu_temp_wmi().or(s.snapshot.cpu_temp_c)
    } else {
        wmi.read_cpu_temp_wmi()
    };
    let Some(temp) = live_temp else {
        if s.last_curve_pct > 0 {
            if let Err(e) = wmi.restore_auto_fans() {
                set_status(s, e, true, actions);
            } else {
                s.last_curve_pct = 0;
            }
        }
        return;
    };
    s.snapshot.cpu_temp_c = Some(temp);
    if s.visible {
        actions.repaint = true;
    }

    let next_latch = update_emergency_latch(temp, s.emergency_auto_latched);
    if next_latch {
        if !s.emergency_auto_latched || s.last_curve_pct > 0 {
            if let Err(e) = wmi.restore_auto_fans() {
                set_status(s, e, true, actions);
            } else {
                s.last_curve_pct = 0;
            }
        }
        s.emergency_auto_latched = true;
        s.last_curve_temp = temp;
        return;
    }
    s.emergency_auto_latched = false;

    let target = evaluate_curve_sanitized(temp, s.last_curve_pct, s.last_curve_temp, &s.config.fan_curve);
    if target != s.last_curve_pct {
        match wmi.set_fan_levels_safe(target, target) {
            Ok(()) => {
                s.last_curve_pct = target;
                s.last_curve_temp = temp;
            }
            Err(e) => set_status(s, e, true, actions),
        }
    } else if wmi.needs_keepalive() {
        if let Err(e) = wmi.keep_alive_tick(target, target) {
            set_status(s, e, true, actions);
        }
    }
}

fn sample_with_cached_wmi(s: &mut AppState) {
    let mut snap = s.sampler.sample();
    if let Some(wmi) = &s.wmi {
        let should_refresh = s
            .last_wmi_ui_sample
            .map(|t| t.elapsed() >= Duration::from_secs(3))
            .unwrap_or(true);
        if should_refresh {
            let (fc, fg) = wmi.read_fan_rpms();
            snap.fan_cpu_rpm = fc;
            snap.fan_gpu_rpm = fg;
            if snap.cpu_temp_c.is_none() {
                snap.cpu_temp_c = wmi.read_cpu_temp_wmi();
            }
            s.last_wmi_ui_sample = Some(Instant::now());
        } else {
            snap.fan_cpu_rpm = s.snapshot.fan_cpu_rpm;
            snap.fan_gpu_rpm = s.snapshot.fan_gpu_rpm;
            if snap.cpu_temp_c.is_none() {
                snap.cpu_temp_c = s.snapshot.cpu_temp_c;
            }
        }
    }
    s.snapshot = snap;
}

fn tick_profiles(s: &mut AppState, actions: &mut DeferredActions) {
    if !s.config.auto_profiles_enabled || s.config.profiles.is_empty() {
        return;
    }
    match find_running_profile(&s.config.profiles) {
        Some(prof) => {
            if s.active_profile_exe.as_deref() == Some(prof.exe.as_str()) {
                return;
            }
            if s.profile_saved_state.is_none() {
                s.profile_saved_state = Some((s.active_mode, s.current_hz));
            }
            s.active_profile_exe = Some(prof.exe.clone());
            switch_mode(s, prof.mode, actions);
            if let Some(hz) = prof.refresh_hz {
                if s.supported_hz.contains(&hz) {
                    switch_refresh(s, hz, actions);
                }
            }
            set_status(
                s,
                format!("{} · {}", prof.name, mode_label(prof.mode, s.lang)),
                false,
                actions,
            );
        }
        None => {
            if s.active_profile_exe.take().is_some() {
                if let Some((prev_mode, prev_hz)) = s.profile_saved_state.take() {
                    switch_mode(s, prev_mode, actions);
                    if let Some(hz) = prev_hz {
                        if s.supported_hz.contains(&hz) {
                            switch_refresh(s, hz, actions);
                        }
                    }
                }
            }
        }
    }
}

fn trigger_gpu_wake_check(s: &mut AppState, actions: &mut DeferredActions) {
    if s.gpu_wake_rx.is_some() {
        return;
    }
    let (tx, rx) = mpsc::channel();
    s.gpu_wake_rx = Some(rx);
    let hwnd_raw = s.hwnd.0 as isize;
    let alive = Arc::clone(&s.alive);
    actions.repaint = true;
    std::thread::spawn(move || {
        let report = catch_unwind(inspect_gpu_processes).unwrap_or(GpuWakeReport::Unavailable);
        let _ = tx.send(report);
        if alive.load(Ordering::Acquire) {
            unsafe {
                let _ = PostMessageW(HWND(hwnd_raw as *mut c_void), WM_GPU_WAKE_RESULT, WPARAM(0), LPARAM(0));
            }
        }
    });
}

fn trigger_wmi_diag(s: &mut AppState, actions: &mut DeferredActions) {
    if s.wmi_diag_rx.is_some() {
        return;
    }
    let (tx, rx) = mpsc::channel();
    s.wmi_diag_rx = Some(rx);
    let hwnd_raw = s.hwnd.0 as isize;
    let alive = Arc::clone(&s.alive);
    actions.repaint = true;
    std::thread::spawn(move || {
        let res = catch_unwind(|| write_wmi_probe_temp().map(|_| ()))
            .unwrap_or_else(|_| Err("WMI diagnostic failed".to_string()));
        let _ = tx.send(res);
        if alive.load(Ordering::Acquire) {
            unsafe {
                let _ = PostMessageW(HWND(hwnd_raw as *mut c_void), WM_WMI_DIAG_RESULT, WPARAM(0), LPARAM(0));
            }
        }
    });
}

fn trigger_update_check(s: &mut AppState, actions: &mut DeferredActions) {
    match &s.update_state {
        UpdateUiState::Checking => return,
        UpdateUiState::Available { .. } => {
            if let Some(url) = &s.update_url {
                actions.open_url = Some(url.clone());
                return;
            }
        }
        _ => {}
    }

    s.update_state = UpdateUiState::Checking;
    actions.repaint = true;
    let (tx, rx) = mpsc::channel();
    s.update_rx = Some(rx);
    let hwnd_raw = s.hwnd.0 as isize;
    let alive = Arc::clone(&s.alive);
    std::thread::spawn(move || {
        let res = catch_unwind(check_latest_release)
            .unwrap_or_else(|_| Err("Update check failed".to_string()));
        let _ = tx.send(res);
        if alive.load(Ordering::Acquire) {
            unsafe {
                let _ = PostMessageW(HWND(hwnd_raw as *mut c_void), WM_UPDATE_RESULT, WPARAM(0), LPARAM(0));
            }
        }
    });
}

fn toggle_option(s: &mut AppState, key: OptionKey, actions: &mut DeferredActions) {
    match key {
        OptionKey::AutoPower => {
            s.config.auto_switch_on_power = !s.config.auto_switch_on_power;
            let _ = s.config.save();
            actions.repaint = true;
        }
        OptionKey::AutoRefresh => {
            s.config.auto_refresh_on_power = !s.config.auto_refresh_on_power;
            let _ = s.config.save();
            actions.repaint = true;
        }
        OptionKey::Autostart => {
            actions.toggle_autostart = Some(!s.autostart);
        }
        OptionKey::AdminAutostart => {
            actions.toggle_admin_autostart = Some(!s.admin_autostart);
        }
        OptionKey::AutoProfiles => {
            if s.config.profiles.is_empty() {
                return;
            }
            s.config.auto_profiles_enabled = !s.config.auto_profiles_enabled;
            let _ = s.config.save();
            if !s.config.auto_profiles_enabled {
                if let Some((prev_mode, prev_hz)) = s.profile_saved_state.take() {
                    switch_mode(s, prev_mode, actions);
                    if let Some(hz) = prev_hz {
                        switch_refresh(s, hz, actions);
                    }
                }
                s.active_profile_exe = None;
            }
            actions.sync_profile_timer = Some(s.config.auto_profiles_enabled);
            actions.repaint = true;
        }
        OptionKey::MinimizeToTray => {
            s.config.minimize_to_tray = !s.config.minimize_to_tray;
            let _ = s.config.save();
            actions.repaint = true;
        }
        OptionKey::GlobalHotkey => {
            s.config.global_hotkey = !s.config.global_hotkey;
            let _ = s.config.save();
            actions.sync_hotkey = Some(s.config.global_hotkey);
            actions.repaint = true;
        }
    }
}

unsafe fn paint(s: &mut AppState) {
    if s.renderer.is_none() {
        match Renderer::new(s.dpi, s.lang) {
            Ok(r) => s.renderer = Some(r),
            Err(_) => return,
        }
    }
    let mut rc = RECT::default();
    let _ = GetClientRect(s.hwnd, &mut rc);
    let w = (rc.right - rc.left).max(0) as u32;
    let h = (rc.bottom - rc.top).max(0) as u32;

    let status_ref = s.status_msg.as_ref().map(|(msg, e)| (msg.as_str(), *e));
    let diag_ref = s.diag_msg.as_ref().map(|(msg, e)| (msg.as_str(), *e));
    let rs = RenderState {
        tab: s.tab,
        lang: s.lang,
        hardware: &s.hardware,
        active_mode: s.active_mode,
        power_state: &s.power_state,
        supported_hz: &s.supported_hz,
        current_hz: s.current_hz,
        omen_action: s.config.omen_key_action,
        snapshot: &s.snapshot,
        has_sample: s.has_sample,
        auto_power: s.config.auto_switch_on_power,
        auto_refresh: s.config.auto_refresh_on_power,
        autostart: s.autostart,
        admin_autostart: s.admin_autostart,
        auto_profiles: s.config.auto_profiles_enabled,
        profile_count: s.config.profiles.len(),
        minimize_to_tray: s.config.minimize_to_tray,
        global_hotkey: s.config.global_hotkey,
        wmi_status: s.wmi_status,
        fan_table: s.wmi.as_ref().map(HpWmiClient::fan_table).unwrap_or(&[]),
        is_elevated: s.is_elevated,
        fan_policy: s.fan_policy,
        fan_curve_enabled: s.config.fan_curve.enabled,
        fan_curve_points: &s.curve_points,
        dragging_point: s.dragging_point,
        ryzen_detected: s.ryzen_detected,
        ryzen_enabled: s.config.ryzen_limits_enabled,
        diag_msg: diag_ref,
        update_state: &s.update_state,
        hover: s.hover,
        pressed: s.pressed,
        status_msg: status_ref,
    };
    if let Some(r) = s.renderer.as_mut() {
        r.render(s.hwnd, w, h, &rs);
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let (taskbar_msg, show_msg) = with_app_ref(|s| (s.msg_taskbar_created, s.msg_show_existing)).unwrap_or((0, 0));
    if taskbar_msg != 0 && msg == taskbar_msg {
        with_app(|s| s.tray.re_add(s.active_mode, s.lang));
        return LRESULT(0);
    }
    if show_msg != 0 && msg == show_msg {
        let mut actions = DeferredActions::default();
        with_app(|s| prepare_show(s, &mut actions));
        execute_actions(hwnd, actions);
        return LRESULT(0);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),

        WM_PAINT => {
            with_app(|s| {
                if s.visible {
                    paint(s);
                }
            });
            let _ = ValidateRect(hwnd, None);
            LRESULT(0)
        }

        WM_UPDATE_RESULT => {
            let mut actions = DeferredActions::default();
            with_app(|s| {
                if let Some(rx) = s.update_rx.take() {
                    match rx.try_recv() {
                        Ok(Ok(info)) => {
                            if info.has_update {
                                s.update_url = Some(info.release_url);
                                s.update_state = UpdateUiState::Available { version: info.latest_version };
                            } else {
                                s.update_url = None;
                                s.update_state = UpdateUiState::UpToDate;
                            }
                        }
                        _ => {
                            s.update_url = None;
                            s.update_state = UpdateUiState::Error;
                        }
                    }
                    if s.visible {
                        actions.repaint = true;
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_GPU_WAKE_RESULT => {
            let mut actions = DeferredActions::default();
            with_app(|s| {
                if let Some(rx) = s.gpu_wake_rx.take() {
                    let t = strings(s.lang);
                    let msg = match rx.try_recv().unwrap_or(GpuWakeReport::Unavailable) {
                        GpuWakeReport::SleepingD3 => t.gpu_sleeping_d3.to_string(),
                        GpuWakeReport::Unavailable => t.gpu_unavailable.to_string(),
                        GpuWakeReport::Active { processes } if processes.is_empty() => t.gpu_wake_none.to_string(),
                        GpuWakeReport::Active { processes } => {
                            let unit = if s.lang == Lang::Fr { "Mo" } else { "MB" };
                            processes
                                .iter()
                                .take(2)
                                .map(|p| match p.mem_mb {
                                    Some(m) => format!("{} ({} {})", p.name, m, unit),
                                    None => p.name.clone(),
                                })
                                .collect::<Vec<_>>()
                                .join(", ")
                        }
                    };
                    s.diag_msg = Some((msg, false));
                    if s.visible {
                        actions.repaint = true;
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_WMI_DIAG_RESULT => {
            let mut actions = DeferredActions::default();
            with_app(|s| {
                if let Some(rx) = s.wmi_diag_rx.take() {
                    let t = strings(s.lang);
                    match rx.try_recv() {
                        Ok(Ok(())) => s.diag_msg = Some((t.wmi_diag_saved.to_string(), false)),
                        Ok(Err(e)) => s.diag_msg = Some((e, true)),
                        Err(_) => s.diag_msg = Some(("WMI diagnostic failed".to_string(), true)),
                    }
                    if s.visible {
                        actions.repaint = true;
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_OMEN_KEY => {
            let mut actions = DeferredActions::default();
            with_app(|s| handle_omen_key(s, &mut actions));
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_POWERBROADCAST => {
            let ev = wparam.0 as u32;
            let mut actions = DeferredActions::default();
            with_app(|s| {
                if ev == PBT_APMPOWERSTATUSCHANGE {
                    handle_guarded_power_transition(s, &mut actions);
                } else if ev == PBT_APMSUSPEND {
                    restore_auto_if_active(s);
                    actions.sync_curve_timer = Some(false);
                } else if ev == PBT_APMRESUMEAUTOMATIC {
                    s.last_curve_temp = f32::NAN;
                    s.emergency_auto_latched = false;
                    s.auto_restored = false;
                    s.current_hz = current_refresh_hz();
                    s.active_mode = detect_current_mode();
                    s.power_state = fallback_power_state(s.active_mode);
                    s.tray.update_tooltip(s.active_mode, s.lang);
                    handle_guarded_power_transition(s, &mut actions);
                    if s.config.fan_curve.enabled && can_control_fans(s.wmi_status) {
                        actions.sync_curve_timer = Some(true);
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(1)
        }

        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_TOGGLE_ID {
                let mut actions = DeferredActions::default();
                with_app(|s| {
                    if s.visible {
                        prepare_hide(s, &mut actions);
                    } else {
                        prepare_show(s, &mut actions);
                    }
                });
                execute_actions(hwnd, actions);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_CAPTURECHANGED | WM_CANCELMODE => {
            let mut actions = DeferredActions::default();
            with_app(|s| {
                let was_dragging = s.dragging_point.take().is_some();
                if was_dragging {
                    s.curve_points = sanitize_points(&s.curve_points);
                    s.config.fan_curve.points = s.curve_points.clone();
                    let _ = s.config.save();
                    s.last_curve_temp = f32::NAN;
                    if s.config.fan_curve.enabled {
                        tick_fan_curve(s, &mut actions);
                    }
                }
                s.pressed = None;
                if msg == WM_CANCELMODE {
                    actions.capture_mouse = Some(false);
                }
                if was_dragging && s.visible {
                    actions.repaint = true;
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_SIZE => {
            let kind = wparam.0 as u32;
            let w = (lparam.0 & 0xFFFF) as u32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            let mut actions = DeferredActions::default();
            with_app(|s| {
                if kind == SIZE_MINIMIZED {
                    if s.config.minimize_to_tray {
                        prepare_hide(s, &mut actions);
                    } else {
                        s.visible = false;
                        pause_state(s, &mut actions);
                    }
                } else if let Some(r) = s.renderer.as_mut() {
                    r.resize(w, h);
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_SYSCOMMAND => {
            let cmd = (wparam.0 & 0xFFF0) as u32;
            if cmd == SC_MINIMIZE {
                let mut actions = DeferredActions::default();
                let handled = with_app(|s| {
                    if s.config.minimize_to_tray {
                        prepare_hide(s, &mut actions);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if handled {
                    execute_actions(hwnd, actions);
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            let mut actions = DeferredActions::default();
            with_app(|s| {
                s.dpi = new_dpi.max(96);
                let (ww, wh) = calc_window_size(s.dpi);
                if lparam.0 != 0 {
                    let suggested = &*(lparam.0 as *const RECT);
                    actions.dpi_pos = Some((suggested.left, suggested.top, ww, wh, s.dpi));
                }
                actions.repaint = true;
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_TIMER => {
            let mut actions = DeferredActions::default();
            with_app(|s| match wparam.0 {
                TIMER_INITIAL_SAMPLE => {
                    let _ = KillTimer(hwnd, TIMER_INITIAL_SAMPLE);
                    if s.visible {
                        sample_with_cached_wmi(s);
                        s.has_sample = true;
                        actions.repaint = true;
                    }
                }
                TIMER_TELEMETRY => {
                    if s.visible {
                        sample_with_cached_wmi(s);
                        s.has_sample = true;
                        actions.repaint = true;
                    } else {
                        pause_state(s, &mut actions);
                    }
                }
                TIMER_FAN_CURVE => tick_fan_curve(s, &mut actions),
                TIMER_PROFILES => tick_profiles(s, &mut actions),
                TIMER_STATUS_CLEAR => {
                    actions.stop_status_timer = true;
                    s.status_msg = None;
                    if s.visible {
                        actions.repaint = true;
                    }
                }
                _ => {}
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_MOUSEMOVE => {
            let mut actions = DeferredActions::default();
            with_app(|s| {
                let (lx, ly) = logical_pos(lparam, s.dpi);
                if let Some(idx) = s.dragging_point {
                    if idx < s.curve_points.len() {
                        let min_t = if idx == 0 { 30 } else { s.curve_points[idx - 1].temp_c.saturating_add(2) };
                        let max_t = if idx + 1 >= s.curve_points.len() { 92 } else { s.curve_points[idx + 1].temp_c.saturating_sub(2) };
                        let lo = min_t.min(max_t);
                        let hi = min_t.max(max_t);
                        let new_t = x_to_temp(lx).clamp(lo, hi);
                        let new_p = y_to_pct(ly);
                        s.curve_points[idx].temp_c = new_t;
                        s.curve_points[idx].fan_pct = new_p;
                        actions.repaint = true;
                    }
                    return;
                }

                if !s.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    s.tracking_leave = true;
                }
                let target = hit_test(lx, ly, &make_hit_ctx(s));
                if target != s.hover {
                    s.hover = target;
                    actions.set_cursor = Some(if target.is_some() { IDC_HAND } else { IDC_ARROW });
                    actions.repaint = true;
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_MOUSELEAVE => {
            let mut actions = DeferredActions::default();
            with_app(|s| {
                s.tracking_leave = false;
                if s.dragging_point.is_none() {
                    s.pressed = None;
                    if s.hover.is_some() {
                        s.hover = None;
                        actions.repaint = true;
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_LBUTTONDOWN => {
            let mut actions = DeferredActions::default();
            with_app(|s| {
                let (lx, ly) = logical_pos(lparam, s.dpi);
                let target = hit_test(lx, ly, &make_hit_ctx(s));
                if let Some(HitTarget::FanCurvePoint(idx)) = target {
                    s.dragging_point = Some(idx);
                    actions.capture_mouse = Some(true);
                    actions.repaint = true;
                } else {
                    s.pressed = target;
                    if target.is_some() {
                        actions.repaint = true;
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_LBUTTONUP => {
            let mut actions = DeferredActions::default();
            with_app(|s| {
                if s.dragging_point.take().is_some() {
                    actions.capture_mouse = Some(false);
                    s.curve_points = sanitize_points(&s.curve_points);
                    s.config.fan_curve.points = s.curve_points.clone();
                    let _ = s.config.save();
                    s.last_curve_temp = f32::NAN;
                    if s.config.fan_curve.enabled {
                        tick_fan_curve(s, &mut actions);
                    }
                    actions.repaint = true;
                    return;
                }
                let (lx, ly) = logical_pos(lparam, s.dpi);
                let target = hit_test(lx, ly, &make_hit_ctx(s));
                let was_pressed = s.pressed.take();
                if let Some(t) = target {
                    if target == was_pressed {
                        match t {
                            HitTarget::Tab(tab) => {
                                if s.tab != tab {
                                    s.tab = tab;
                                    s.hover = None;
                                    if tab == ActiveTab::System {
                                        s.power_state = fallback_power_state(s.active_mode);
                                    }
                                    actions.repaint = true;
                                }
                            }
                            HitTarget::ModeSegment(mode) => switch_mode(s, mode, &mut actions),
                            HitTarget::RefreshRate(hz) => switch_refresh(s, hz, &mut actions),
                            HitTarget::OmenKey(act) => switch_omen_action(s, act, &mut actions),
                            HitTarget::OptionRow(opt) => toggle_option(s, opt, &mut actions),
                            HitTarget::FanAdminBtn => actions.relaunch_admin = true,
                            HitTarget::FanPolicy(pol) => switch_fan_policy(s, pol, &mut actions),
                            HitTarget::FanCurveToggle => toggle_fan_curve(s, &mut actions),
                            HitTarget::FanCurveReset => reset_fan_curve(s, &mut actions),
                            HitTarget::FanCurvePoint(_) => {}
                            HitTarget::RyzenToggle => {
                                s.config.ryzen_limits_enabled = !s.config.ryzen_limits_enabled;
                                let _ = s.config.save();
                                if s.config.ryzen_limits_enabled && s.is_elevated && s.ryzen_detected {
                                    actions.apply_ryzen = Some((s.active_mode, s.config.clone()));
                                }
                                actions.repaint = true;
                            }
                            HitTarget::GpuWakeBtn => trigger_gpu_wake_check(s, &mut actions),
                            HitTarget::WmiDiagBtn => trigger_wmi_diag(s, &mut actions),
                            HitTarget::UpdateBtn => trigger_update_check(s, &mut actions),
                            HitTarget::LangFr => switch_lang(s, Lang::Fr, &mut actions),
                            HitTarget::LangEn => switch_lang(s, Lang::En, &mut actions),
                            HitTarget::HideButton => prepare_hide(s, &mut actions),
                        }
                    }
                } else if was_pressed.is_some() {
                    actions.repaint = true;
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                let mut actions = DeferredActions::default();
                let handled = with_app(|s| {
                    if s.config.minimize_to_tray {
                        prepare_hide(s, &mut actions);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if handled {
                    execute_actions(hwnd, actions);
                    return LRESULT(0);
                }
            } else if vk == VK_TAB.0 {
                let mut actions = DeferredActions::default();
                with_app(|s| {
                    s.tab = match s.tab {
                        ActiveTab::Control => ActiveTab::Fans,
                        ActiveTab::Fans => ActiveTab::System,
                        ActiveTab::System => ActiveTab::Control,
                    };
                    if s.tab == ActiveTab::System {
                        s.power_state = fallback_power_state(s.active_mode);
                    }
                    actions.repaint = true;
                });
                execute_actions(hwnd, actions);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_CHAR => {
            let mode = match char::from_u32(wparam.0 as u32) {
                Some('1') => Some(PowerMode::Silence),
                Some('2') => Some(PowerMode::Balanced),
                Some('3') => Some(PowerMode::PerfMax),
                _ => None,
            };
            if let Some(m) = mode {
                let mut actions = DeferredActions::default();
                with_app(|s| switch_mode(s, m, &mut actions));
                execute_actions(hwnd, actions);
            }
            LRESULT(0)
        }

        WM_TRAY_ICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            let mut actions = DeferredActions::default();
            match ev {
                WM_LBUTTONUP => {
                    with_app(|s| {
                        if s.visible {
                            prepare_hide(s, &mut actions);
                        } else {
                            prepare_show(s, &mut actions);
                        }
                    });
                }
                WM_LBUTTONDBLCLK => {
                    with_app(|s| prepare_show(s, &mut actions));
                }
                WM_RBUTTONUP => {
                    let (mode, supported_hz, current_hz, lang) = with_app_ref(|s| {
                        (s.active_mode, s.supported_hz.clone(), s.current_hz, s.lang)
                    })
                    .unwrap_or((PowerMode::Balanced, Vec::new(), None, Lang::detect_system()));
                    let cmd = show_context_menu(hwnd, mode, &supported_hz, current_hz, lang);
                    with_app(|s| {
                        if cmd == MENU_MODE_SILENCE {
                            switch_mode(s, PowerMode::Silence, &mut actions);
                        } else if cmd == MENU_MODE_BALANCED {
                            switch_mode(s, PowerMode::Balanced, &mut actions);
                        } else if cmd == MENU_MODE_PERF {
                            switch_mode(s, PowerMode::PerfMax, &mut actions);
                        } else if cmd >= MENU_REFRESH_BASE && cmd < MENU_REFRESH_BASE + s.supported_hz.len() {
                            let hz = s.supported_hz[cmd - MENU_REFRESH_BASE];
                            switch_refresh(s, hz, &mut actions);
                        } else if cmd == MENU_OPEN {
                            prepare_show(s, &mut actions);
                        } else if cmd == MENU_QUIT {
                            restore_auto_if_active(s);
                            pause_state(s, &mut actions);
                            s.tray.remove();
                            actions.sync_curve_timer = Some(false);
                            actions.destroy_window = true;
                        }
                    });
                }
                _ => {}
            }
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_CLOSE => {
            let mut actions = DeferredActions::default();
            with_app(|s| {
                if s.config.minimize_to_tray {
                    prepare_hide(s, &mut actions);
                } else {
                    restore_auto_if_active(s);
                    pause_state(s, &mut actions);
                    s.tray.remove();
                    actions.sync_curve_timer = Some(false);
                    actions.destroy_window = true;
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_DESTROY => {
            let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE_ID);
            uninstall_hook();
            let mut actions = DeferredActions::default();
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(mut s) = opt.take() {
                        s.alive.store(false, Ordering::Release);
                        restore_auto_if_active(&mut s);
                        pause_state(&mut s, &mut actions);
                        s.tray.remove();
                    }
                }
            });
            let _ = KillTimer(hwnd, TIMER_INITIAL_SAMPLE);
            let _ = KillTimer(hwnd, TIMER_TELEMETRY);
            let _ = KillTimer(hwnd, TIMER_STATUS_CLEAR);
            let _ = KillTimer(hwnd, TIMER_FAN_CURVE);
            let _ = KillTimer(hwnd, TIMER_PROFILES);
            PostQuitMessage(0);
            LRESULT(0)
        }

        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn acquire_single_instance_mutex(wait_for_release: bool) -> Result<Option<MutexGuard>, String> {
    let attempts = if wait_for_release { 30 } else { 1 };
    for i in 0..attempts {
        let mutex = CreateMutexW(None, false, w!("Local\\VictusControl.UI.SingleInstance"))
            .map_err(|e| format!("Mutex error: {}", e))?;
        let guard = MutexGuard(mutex);
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return Ok(Some(guard));
        }
        drop(guard);
        if i + 1 < attempts {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Ok(None)
}

pub fn run(start_minimized: bool, initial_tab: InitialTab) -> Result<(), String> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        enable_dark_native_menus();

        let msg_show_existing = RegisterWindowMessageW(w!("VictusControl.ShowExisting"));
        let msg_taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));

        let args: Vec<String> = std::env::args().collect();
        let wait_mutex = has_wait_mutex_flag(&args);
        let Some(_mutex_guard) = acquire_single_instance_mutex(wait_mutex)? else {
            if let Ok(hwnd) = FindWindowW(w!("VictusControlWindow"), PCWSTR::null()) {
                if !hwnd.is_invalid() {
                    let _ = PostMessageW(hwnd, msg_show_existing, WPARAM(0), LPARAM(0));
                }
            }
            return Ok(());
        };

        let hinstance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let class_name = w!("VictusControlWindow");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err("Failed to register window class.".to_string());
        }

        let initial_dpi = 96u32;
        let (ww, wh) = calc_window_size(initial_dpi);
        let sx = GetSystemMetrics(SM_CXSCREEN);
        let sy = GetSystemMetrics(SM_CYSCREEN);
        let x = ((sx - ww) / 2).max(0);
        let y = ((sy - wh) / 2).max(0);

        let title = to_wide("VictusControl");
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE_FLAGS,
            x,
            y,
            ww,
            wh,
            None,
            None,
            hinstance,
            Some(null::<c_void>()),
        )
        .map_err(|e| format!("CreateWindowExW failed: {}", e))?;

        let dpi = GetDpiForWindow(hwnd).max(96);
        if dpi != initial_dpi {
            let (dw, dh) = calc_window_size(dpi);
            let dx = ((sx - dw) / 2).max(0);
            let dy = ((sy - dh) / 2).max(0);
            let _ = SetWindowPos(hwnd, None, dx, dy, dw, dh, SWP_NOZORDER | SWP_NOACTIVATE);
        }

        apply_dwm_dark_chrome(hwnd);

        let config = AppConfig::load();
        let lang = Lang::resolve(&config.language);
        let hardware = detect_hardware();
        set_hp_gate(hardware.is_hp);
        let initial_ps = read_power_status();
        let active_mode = detect_current_mode();
        let power_state = fallback_power_state(active_mode);
        let supported_hz = supported_refresh_hz();
        let current_hz = current_refresh_hz();
        let autostart = is_autostart_enabled();
        let admin_autostart = is_admin_autostart_enabled();
        let hotkey_enabled = config.global_hotkey;
        let omen_enabled = config.omen_key_action != OmenKeyAction::Disabled;
        let elevated = is_elevated();
        let ryzen_detected = detect_ryzenadj().is_some();
        let (wmi, wmi_status) = if elevated {
            let client = HpWmiClient::probe();
            let status = client.status();
            (Some(client), status)
        } else {
            (None, HpWmiStatus::NotElevated)
        };
        let curve_points = sanitize_points(&config.fan_curve.points);
        let curve_active = config.fan_curve.enabled && can_control_fans(wmi_status);
        let tab = match initial_tab {
            InitialTab::Control => ActiveTab::Control,
            InitialTab::Fans => ActiveTab::Fans,
            InitialTab::System => ActiveTab::System,
        };
        let visible = !start_minimized && !config.start_minimized;

        let renderer = if visible {
            Some(Renderer::new(dpi, lang).map_err(|e| format!("Direct2D init error: {}", e))?)
        } else {
            None
        };
        let tray = TrayIcon::new(hwnd, active_mode, lang);
        let icon = tray.icon();
        let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(icon.0 as isize));
        let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(icon.0 as isize));

        if hotkey_enabled {
            set_hotkey(hwnd, true);
        }
        let mut init_status = None;
        if omen_enabled {
            if let Err(e) = sync_omen_hook(hwnd, true) {
                init_status = Some((e, true));
            }
        }

        let profile_timer_active = config.auto_profiles_enabled && !config.profiles.is_empty();
        let mut sampler = TelemetrySampler::new();
        if wmi.is_some() {
            // Avoid a duplicate COM/WMI connection when AppState already owns `HpWmiClient`.
            sampler.set_skip_wmi(true);
        }

        APP.with(|cell| {
            *cell.borrow_mut() = Some(AppState {
                hwnd,
                renderer,
                tray,
                sampler,
                hardware,
                power_state,
                last_power_source: initial_ps.source,
                supported_hz,
                current_hz,
                snapshot: empty_snapshot(),
                has_sample: false,
                config,
                lang,
                tab,
                active_mode,
                autostart,
                admin_autostart,
                is_elevated: elevated,
                wmi,
                wmi_status,
                fan_policy: FanPolicyUi::Auto,
                curve_points,
                dragging_point: None,
                last_curve_pct: 0,
                last_curve_temp: f32::NAN,
                emergency_auto_latched: false,
                auto_restored: false,
                active_profile_exe: None,
                profile_saved_state: None,
                last_wmi_ui_sample: None,
                ryzen_detected,
                diag_msg: None,
                update_state: UpdateUiState::Idle,
                update_url: None,
                update_rx: None,
                gpu_wake_rx: None,
                wmi_diag_rx: None,
                alive: Arc::new(AtomicBool::new(true)),
                hover: None,
                pressed: None,
                tracking_leave: false,
                visible,
                status_msg: init_status,
                dpi,
                msg_taskbar_created,
                msg_show_existing,
            });
        });

        if curve_active {
            let _ = SetTimer(hwnd, TIMER_FAN_CURVE, FAN_CURVE_INTERVAL_MS, None);
        }
        if profile_timer_active {
            let _ = SetTimer(hwnd, TIMER_PROFILES, PROFILE_CHECK_INTERVAL_MS, None);
        }

        if visible {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetTimer(hwnd, TIMER_INITIAL_SAMPLE, INITIAL_SAMPLE_DELAY_MS, None);
            let _ = SetTimer(hwnd, TIMER_TELEMETRY, TELEMETRY_INTERVAL_MS, None);
        } else {
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        Ok(())
    }
}
