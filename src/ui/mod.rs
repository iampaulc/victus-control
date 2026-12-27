mod render;
mod theme;
mod tray;

use crate::cli::InitialTab;
use crate::display::{current_refresh_hz, set_refresh_hz, supported_refresh_hz};
use crate::fan_curve::{
    evaluate_curve, sanitize_points, should_handoff_to_auto, FanCurveConfig, FanCurvePoint,
};
use crate::hardware::{detect_hardware, read_power_status, HardwareInfo};
use crate::hp_wmi::{is_elevated, relaunch_as_admin, HpWmiClient, HpWmiStatus, ThermalPolicy};
use crate::i18n::{strings, Lang};
use crate::power::{
    apply_mode, detect_current_mode, handle_power_source_change, mode_label, read_power_state,
    PowerMode, PowerState,
};
use crate::ui::render::{RenderState, Renderer, UpdateUiState};
use crate::ui::theme::{
    colorref, hit_test, x_to_temp, y_to_pct, ActiveTab, FanPolicyUi, HitTarget, OptionKey,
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
use std::ptr::null;
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;
use windows::core::{w, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, RECT, WPARAM,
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
    SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CHAR, WM_CLOSE,
    WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_POWERBROADCAST, WM_RBUTTONUP,
    WM_SETICON, WM_SIZE, WM_SYSCOMMAND, WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_MINIMIZEBOX,
    WS_SYSMENU,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_UPDATE_RESULT: u32 = 0x8002; // WM_APP + 2

const TIMER_TELEMETRY: usize = 1;
const TIMER_INITIAL_SAMPLE: usize = 2;
const TIMER_STATUS_CLEAR: usize = 3;
const TIMER_FAN_CURVE: usize = 4;

const HOTKEY_TOGGLE_ID: i32 = 1;
const HOTKEY_VK_V: u32 = 0x56;

const TELEMETRY_INTERVAL_MS: u32 = 1500;
const INITIAL_SAMPLE_DELAY_MS: u32 = 40;
const STATUS_CLEAR_MS: u32 = 2400;
const FAN_CURVE_INTERVAL_MS: u32 = 3000;

const WINDOW_STYLE_FLAGS: WINDOW_STYLE =
    WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0);

struct AppState {
    hwnd: HWND,
    renderer: Option<Renderer>,
    tray: TrayIcon,
    sampler: TelemetrySampler,
    hardware: HardwareInfo,
    power_state: PowerState,
    supported_hz: Vec<u32>,
    current_hz: Option<u32>,
    snapshot: TelemetrySnapshot,
    has_sample: bool,
    config: AppConfig,
    lang: Lang,
    tab: ActiveTab,
    active_mode: PowerMode,
    autostart: bool,
    is_elevated: bool,
    wmi: Option<HpWmiClient>,
    wmi_status: HpWmiStatus,
    fan_policy: FanPolicyUi,
    curve_points: Vec<FanCurvePoint>,
    dragging_point: Option<usize>,
    last_curve_pct: u8,
    last_curve_temp: f32,
    update_state: UpdateUiState,
    update_url: Option<String>,
    update_rx: Option<Receiver<Result<UpdateInfo, String>>>,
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
    show_window: bool,
    hide_window: bool,
    trim_working_set: bool,
    destroy_window: bool,
    sync_hotkey: Option<bool>,
    set_cursor: Option<PCWSTR>,
    capture_mouse: Option<bool>,
    dpi_pos: Option<(i32, i32, i32, i32, u32)>,
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn can_control_fans(status: HpWmiStatus) -> bool {
    matches!(status, HpWmiStatus::Ready { has_fan_control: true, .. })
}

fn can_set_policy(status: HpWmiStatus) -> bool {
    matches!(status, HpWmiStatus::Ready { has_thermal_policy: true, .. })
}

unsafe fn set_hotkey(hwnd: HWND, enable: bool) {
    let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE_ID);
    if enable {
        let mods = HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0 | MOD_NOREPEAT.0);
        let _ = RegisterHotKey(hwnd, HOTKEY_TOGGLE_ID, mods, HOTKEY_VK_V);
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
    if let Some((x, y, w, h, dpi)) = actions.dpi_pos {
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let cw = (rc.right - rc.left).max(0) as u32;
        let ch = (rc.bottom - rc.top).max(0) as u32;
        APP.with(|cell| {
            if let Ok(mut opt) = cell.try_borrow_mut() {
                if let Some(s) = opt.as_mut() {
                    if let Some(r) = s.renderer.as_mut() {
                        r.set_dpi(dpi, cw, ch);
                    }
                }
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
        detected_mode: mode,
        ac_max_cpu_pct: 100,
        dc_max_cpu_pct: 100,
        ac_boost_mode: 0,
        dc_boost_mode: 0,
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
    s.renderer = None;
    actions.stop_timers = true;
    // Keep 3s fan-curve tick ONLY when user explicitly opted into an active custom curve.
    let keep_curve = s.config.fan_curve.enabled && can_control_fans(s.wmi_status);
    if !keep_curve {
        actions.sync_curve_timer = Some(false);
    }
    actions.trim_working_set = true;
}

fn restore_auto_if_active(s: &mut AppState) {
    if s.config.fan_curve.enabled || s.last_curve_pct > 0 {
        if let Some(wmi) = &s.wmi {
            let _ = wmi.restore_auto_fans();
        }
        s.last_curve_pct = 0;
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

fn switch_mode(s: &mut AppState, mode: PowerMode, actions: &mut DeferredActions) {
    let t0 = Instant::now();
    match apply_mode(mode) {
        Ok(_) => {
            let ms = t0.elapsed().as_millis();
            s.active_mode = mode;
            s.config.last_mode = mode;
            s.power_state = fallback_power_state(mode);
            s.tray.update_tooltip(mode, s.lang);
            if s.config.thermal_policy_sync && can_set_policy(s.wmi_status) {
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
            let msg = format!("{} · {} ms", mode_label(mode, s.lang), ms);
            set_status(s, msg, false, actions);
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

fn switch_lang(s: &mut AppState, lang: Lang, actions: &mut DeferredActions) {
    if s.lang == lang {
        return;
    }
    s.lang = lang;
    s.config.language = lang.as_code().to_string();
    let _ = s.config.save();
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
    if next {
        actions.sync_curve_timer = Some(true);
        tick_fan_curve(s);
    } else {
        actions.sync_curve_timer = Some(false);
        if let Some(wmi) = &s.wmi {
            let _ = wmi.restore_auto_fans();
        }
        s.last_curve_pct = 0;
    }
    actions.repaint = true;
}

fn reset_fan_curve(s: &mut AppState, actions: &mut DeferredActions) {
    let defaults = FanCurveConfig::default();
    s.curve_points = defaults.points.clone();
    s.config.fan_curve.points = defaults.points;
    let _ = s.config.save();
    actions.repaint = true;
}

fn tick_fan_curve(s: &mut AppState) {
    if !s.config.fan_curve.enabled {
        return;
    }
    let Some(wmi) = &s.wmi else { return };
    let Some(temp) = wmi.read_cpu_temp_wmi().or(s.snapshot.cpu_temp_c) else {
        return;
    };
    s.snapshot.cpu_temp_c = Some(temp);
    if should_handoff_to_auto(temp) {
        let _ = wmi.restore_auto_fans();
        s.last_curve_pct = 0;
        s.last_curve_temp = temp;
        return;
    }
    let target = evaluate_curve(temp, s.last_curve_pct, s.last_curve_temp, &s.config.fan_curve);
    if target != s.last_curve_pct {
        if wmi.set_fan_levels_safe(target, target).is_ok() {
            s.last_curve_pct = target;
            s.last_curve_temp = temp;
        }
    }
}

fn trigger_update_check(s: &mut AppState, actions: &mut DeferredActions) {
    match &s.update_state {
        UpdateUiState::Checking => return,
        UpdateUiState::Available { .. } => {
            if let Some(url) = &s.update_url {
                let _ = open_url(url);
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
    std::thread::spawn(move || {
        let res = check_latest_release();
        let _ = tx.send(res);
        unsafe {
            let _ = PostMessageW(HWND(hwnd_raw as *mut c_void), WM_UPDATE_RESULT, WPARAM(0), LPARAM(0));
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
            let next = !s.autostart;
            match set_autostart(next) {
                Ok(()) => {
                    s.autostart = next;
                    let t = strings(s.lang);
                    let suffix = if next { t.msg_autostart_on } else { t.msg_autostart_off };
                    set_status(s, format!("{} {}", t.opt_autostart, suffix), false, actions);
                }
                Err(e) => set_status(s, e, true, actions),
            }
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
        match Renderer::new(s.dpi) {
            Ok(r) => s.renderer = Some(r),
            Err(_) => return,
        }
    }
    let mut rc = RECT::default();
    let _ = GetClientRect(s.hwnd, &mut rc);
    let w = (rc.right - rc.left).max(0) as u32;
    let h = (rc.bottom - rc.top).max(0) as u32;

    let status_ref = s.status_msg.as_ref().map(|(msg, e)| (msg.as_str(), *e));
    let rs = RenderState {
        tab: s.tab,
        lang: s.lang,
        hardware: &s.hardware,
        active_mode: s.active_mode,
        power_state: &s.power_state,
        supported_hz: &s.supported_hz,
        current_hz: s.current_hz,
        snapshot: &s.snapshot,
        has_sample: s.has_sample,
        auto_power: s.config.auto_switch_on_power,
        auto_refresh: s.config.auto_refresh_on_power,
        autostart: s.autostart,
        minimize_to_tray: s.config.minimize_to_tray,
        global_hotkey: s.config.global_hotkey,
        wmi_status: s.wmi_status,
        is_elevated: s.is_elevated,
        fan_policy: s.fan_policy,
        fan_curve_enabled: s.config.fan_curve.enabled,
        fan_curve_points: &s.curve_points,
        dragging_point: s.dragging_point,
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
    let (taskbar_msg, show_msg) = APP.with(|cell| {
        if let Ok(opt) = cell.try_borrow() {
            if let Some(s) = opt.as_ref() {
                return (s.msg_taskbar_created, s.msg_show_existing);
            }
        }
        (0, 0)
    });
    if taskbar_msg != 0 && msg == taskbar_msg {
        APP.with(|cell| {
            if let Ok(mut opt) = cell.try_borrow_mut() {
                if let Some(s) = opt.as_mut() {
                    s.tray.re_add(s.active_mode, s.lang);
                }
            }
        });
        return LRESULT(0);
    }
    if show_msg != 0 && msg == show_msg {
        let mut actions = DeferredActions::default();
        APP.with(|cell| {
            if let Ok(mut opt) = cell.try_borrow_mut() {
                if let Some(s) = opt.as_mut() {
                    prepare_show(s, &mut actions);
                }
            }
        });
        execute_actions(hwnd, actions);
        return LRESULT(0);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),

        WM_PAINT => {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        if s.visible {
                            paint(s);
                        }
                    }
                }
            });
            let _ = ValidateRect(hwnd, None);
            LRESULT(0)
        }

        WM_UPDATE_RESULT => {
            let mut actions = DeferredActions::default();
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        if let Some(rx) = s.update_rx.take() {
                            match rx.try_recv() {
                                Ok(Ok(info)) => {
                                    if info.has_update {
                                        s.update_url = Some(info.release_url);
                                        s.update_state = UpdateUiState::Available {
                                            version: info.latest_version,
                                        };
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
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_POWERBROADCAST => {
            let ev = wparam.0 as u32;
            let mut actions = DeferredActions::default();
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        if ev == PBT_APMPOWERSTATUSCHANGE {
                            let ps = read_power_status();
                            let source = ps.source;
                            s.snapshot.power_status = ps;
                            if let Some(summary) = handle_power_source_change(source, &s.config) {
                                s.active_mode = detect_current_mode();
                                s.power_state = fallback_power_state(s.active_mode);
                                s.current_hz = current_refresh_hz();
                                s.tray.update_tooltip(s.active_mode, s.lang);
                                set_status(s, summary, false, &mut actions);
                            } else if s.visible {
                                actions.repaint = true;
                            }
                        } else if ev == PBT_APMSUSPEND {
                            restore_auto_if_active(s);
                            actions.sync_curve_timer = Some(false);
                        } else if ev == PBT_APMRESUMEAUTOMATIC {
                            if s.config.fan_curve.enabled && can_control_fans(s.wmi_status) {
                                actions.sync_curve_timer = Some(true);
                            }
                            s.active_mode = detect_current_mode();
                            s.power_state = fallback_power_state(s.active_mode);
                            if s.visible {
                                actions.repaint = true;
                            }
                        }
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(1)
        }

        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_TOGGLE_ID {
                let mut actions = DeferredActions::default();
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(s) = opt.as_mut() {
                            if s.visible {
                                prepare_hide(s, &mut actions);
                            } else {
                                prepare_show(s, &mut actions);
                            }
                        }
                    }
                });
                execute_actions(hwnd, actions);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_SIZE => {
            let kind = wparam.0 as u32;
            let w = (lparam.0 & 0xFFFF) as u32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            let mut actions = DeferredActions::default();
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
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
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_SYSCOMMAND => {
            let cmd = (wparam.0 & 0xFFF0) as u32;
            if cmd == SC_MINIMIZE {
                let mut actions = DeferredActions::default();
                let handled = APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(s) = opt.as_mut() {
                            if s.config.minimize_to_tray {
                                prepare_hide(s, &mut actions);
                                return true;
                            }
                        }
                    }
                    false
                });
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
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        s.dpi = new_dpi.max(96);
                        let (ww, wh) = calc_window_size(s.dpi);
                        let suggested = &*(lparam.0 as *const RECT);
                        actions.dpi_pos = Some((suggested.left, suggested.top, ww, wh, s.dpi));
                        actions.repaint = true;
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_TIMER => {
            let mut actions = DeferredActions::default();
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        match wparam.0 {
                            TIMER_INITIAL_SAMPLE => {
                                let _ = KillTimer(hwnd, TIMER_INITIAL_SAMPLE);
                                if s.visible {
                                    s.snapshot = s.sampler.sample();
                                    s.has_sample = true;
                                    actions.repaint = true;
                                }
                            }
                            TIMER_TELEMETRY => {
                                if s.visible {
                                    s.snapshot = s.sampler.sample();
                                    s.has_sample = true;
                                    actions.repaint = true;
                                } else {
                                    pause_state(s, &mut actions);
                                }
                            }
                            TIMER_FAN_CURVE => {
                                tick_fan_curve(s);
                            }
                            TIMER_STATUS_CLEAR => {
                                actions.stop_status_timer = true;
                                s.status_msg = None;
                                if s.visible {
                                    actions.repaint = true;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_MOUSEMOVE => {
            let mut actions = DeferredActions::default();
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        let (lx, ly) = logical_pos(lparam, s.dpi);
                        if let Some(idx) = s.dragging_point {
                            if idx < s.curve_points.len() {
                                let min_t = if idx == 0 {
                                    25
                                } else {
                                    s.curve_points[idx - 1].temp_c.saturating_add(2)
                                };
                                let max_t = if idx + 1 >= s.curve_points.len() {
                                    95
                                } else {
                                    s.curve_points[idx + 1].temp_c.saturating_sub(2)
                                };
                                let new_t = x_to_temp(lx).clamp(min_t, max_t.max(min_t));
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
                        let target = hit_test(
                            lx,
                            ly,
                            s.tab,
                            &s.supported_hz,
                            s.is_elevated,
                            can_set_policy(s.wmi_status),
                            can_control_fans(s.wmi_status),
                            &s.curve_points,
                        );
                        if target != s.hover {
                            s.hover = target;
                            actions.set_cursor = Some(if target.is_some() {
                                IDC_HAND
                            } else {
                                IDC_ARROW
                            });
                            actions.repaint = true;
                        }
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_MOUSELEAVE => {
            let mut actions = DeferredActions::default();
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        s.tracking_leave = false;
                        if s.dragging_point.is_none() {
                            s.pressed = None;
                            if s.hover.is_some() {
                                s.hover = None;
                                actions.repaint = true;
                            }
                        }
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_LBUTTONDOWN => {
            let mut actions = DeferredActions::default();
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        let (lx, ly) = logical_pos(lparam, s.dpi);
                        let target = hit_test(
                            lx,
                            ly,
                            s.tab,
                            &s.supported_hz,
                            s.is_elevated,
                            can_set_policy(s.wmi_status),
                            can_control_fans(s.wmi_status),
                            &s.curve_points,
                        );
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
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_LBUTTONUP => {
            let mut actions = DeferredActions::default();
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        if s.dragging_point.take().is_some() {
                            actions.capture_mouse = Some(false);
                            s.curve_points = sanitize_points(&s.curve_points);
                            s.config.fan_curve.points = s.curve_points.clone();
                            let _ = s.config.save();
                            if s.config.fan_curve.enabled {
                                tick_fan_curve(s);
                            }
                            actions.repaint = true;
                            return;
                        }
                        let (lx, ly) = logical_pos(lparam, s.dpi);
                        let target = hit_test(
                            lx,
                            ly,
                            s.tab,
                            &s.supported_hz,
                            s.is_elevated,
                            can_set_policy(s.wmi_status),
                            can_control_fans(s.wmi_status),
                            &s.curve_points,
                        );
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
                                    HitTarget::OptionRow(opt) => toggle_option(s, opt, &mut actions),
                                    HitTarget::FanAdminBtn => {
                                        match relaunch_as_admin() {
                                            Ok(()) => {
                                                restore_auto_if_active(s);
                                                s.tray.remove();
                                                actions.destroy_window = true;
                                            }
                                            Err(e) => set_status(s, e, true, &mut actions),
                                        }
                                    }
                                    HitTarget::FanPolicy(pol) => switch_fan_policy(s, pol, &mut actions),
                                    HitTarget::FanCurveToggle => toggle_fan_curve(s, &mut actions),
                                    HitTarget::FanCurveReset => reset_fan_curve(s, &mut actions),
                                    HitTarget::FanCurvePoint(_) => {}
                                    HitTarget::UpdateBtn => trigger_update_check(s, &mut actions),
                                    HitTarget::LangFr => switch_lang(s, Lang::Fr, &mut actions),
                                    HitTarget::LangEn => switch_lang(s, Lang::En, &mut actions),
                                    HitTarget::HideButton => prepare_hide(s, &mut actions),
                                }
                            }
                        } else if was_pressed.is_some() {
                            actions.repaint = true;
                        }
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                let mut actions = DeferredActions::default();
                let handled = APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(s) = opt.as_mut() {
                            if s.config.minimize_to_tray {
                                prepare_hide(s, &mut actions);
                                return true;
                            }
                        }
                    }
                    false
                });
                if handled {
                    execute_actions(hwnd, actions);
                    return LRESULT(0);
                }
            } else if vk == VK_TAB.0 {
                let mut actions = DeferredActions::default();
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(s) = opt.as_mut() {
                            s.tab = match s.tab {
                                ActiveTab::Control => ActiveTab::Fans,
                                ActiveTab::Fans => ActiveTab::System,
                                ActiveTab::System => ActiveTab::Control,
                            };
                            if s.tab == ActiveTab::System {
                                s.power_state = fallback_power_state(s.active_mode);
                            }
                            actions.repaint = true;
                        }
                    }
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
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(s) = opt.as_mut() {
                            switch_mode(s, m, &mut actions);
                        }
                    }
                });
                execute_actions(hwnd, actions);
            }
            LRESULT(0)
        }

        WM_TRAY_ICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            let mut actions = DeferredActions::default();
            match ev {
                WM_LBUTTONUP => {
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(s) = opt.as_mut() {
                                if s.visible {
                                    prepare_hide(s, &mut actions);
                                } else {
                                    prepare_show(s, &mut actions);
                                }
                            }
                        }
                    });
                }
                WM_LBUTTONDBLCLK => {
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(s) = opt.as_mut() {
                                prepare_show(s, &mut actions);
                            }
                        }
                    });
                }
                WM_RBUTTONUP => {
                    let (mode, supported_hz, current_hz, lang) = APP.with(|cell| {
                        cell.try_borrow()
                            .ok()
                            .and_then(|opt| {
                                opt.as_ref().map(|s| {
                                    (s.active_mode, s.supported_hz.clone(), s.current_hz, s.lang)
                                })
                            })
                            .unwrap_or((PowerMode::Balanced, Vec::new(), None, Lang::detect_system()))
                    });
                    let cmd = show_context_menu(hwnd, mode, &supported_hz, current_hz, lang);
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(s) = opt.as_mut() {
                                if cmd == MENU_MODE_SILENCE {
                                    switch_mode(s, PowerMode::Silence, &mut actions);
                                } else if cmd == MENU_MODE_BALANCED {
                                    switch_mode(s, PowerMode::Balanced, &mut actions);
                                } else if cmd == MENU_MODE_PERF {
                                    switch_mode(s, PowerMode::PerfMax, &mut actions);
                                } else if cmd >= MENU_REFRESH_BASE
                                    && cmd < MENU_REFRESH_BASE + s.supported_hz.len()
                                {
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
                            }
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
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        if s.config.minimize_to_tray {
                            prepare_hide(s, &mut actions);
                        } else {
                            restore_auto_if_active(s);
                            pause_state(s, &mut actions);
                            s.tray.remove();
                            actions.sync_curve_timer = Some(false);
                            actions.destroy_window = true;
                        }
                    }
                }
            });
            execute_actions(hwnd, actions);
            LRESULT(0)
        }

        WM_DESTROY => {
            let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE_ID);
            let mut actions = DeferredActions::default();
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(mut s) = opt.take() {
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
            PostQuitMessage(0);
            LRESULT(0)
        }

        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run(start_minimized: bool, initial_tab: InitialTab) -> Result<(), String> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        enable_dark_native_menus();

        let msg_show_existing = RegisterWindowMessageW(w!("VictusControl.ShowExisting"));
        let msg_taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));

        let mutex = CreateMutexW(None, false, w!("Local\\VictusControl.UI.SingleInstance"))
            .map_err(|e| format!("Mutex error: {}", e))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(hwnd) = FindWindowW(w!("VictusControlWindow"), PCWSTR::null()) {
                if !hwnd.is_invalid() {
                    let _ = PostMessageW(hwnd, msg_show_existing, WPARAM(0), LPARAM(0));
                }
            }
            let _ = CloseHandle(mutex);
            return Ok(());
        }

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
            let _ = CloseHandle(mutex);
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
        let active_mode = detect_current_mode();
        let power_state = fallback_power_state(active_mode);
        let supported_hz = supported_refresh_hz();
        let current_hz = current_refresh_hz();
        let autostart = is_autostart_enabled();
        let hotkey_enabled = config.global_hotkey;
        let elevated = is_elevated();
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
            Some(Renderer::new(dpi).map_err(|e| format!("Direct2D init error: {}", e))?)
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

        APP.with(|cell| {
            *cell.borrow_mut() = Some(AppState {
                hwnd,
                renderer,
                tray,
                sampler: TelemetrySampler::new(),
                hardware,
                power_state,
                supported_hz,
                current_hz,
                snapshot: empty_snapshot(),
                has_sample: false,
                config,
                lang,
                tab,
                active_mode,
                autostart,
                is_elevated: elevated,
                wmi,
                wmi_status,
                fan_policy: FanPolicyUi::Auto,
                curve_points,
                dragging_point: None,
                last_curve_pct: 0,
                last_curve_temp: 0.0,
                update_state: UpdateUiState::Idle,
                update_url: None,
                update_rx: None,
                hover: None,
                pressed: None,
                tracking_leave: false,
                visible,
                status_msg: None,
                dpi,
                msg_taskbar_created,
                msg_show_existing,
            });
        });

        if curve_active {
            let _ = SetTimer(hwnd, TIMER_FAN_CURVE, FAN_CURVE_INTERVAL_MS, None);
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

        let _ = CloseHandle(mutex);
        Ok(())
    }
}
