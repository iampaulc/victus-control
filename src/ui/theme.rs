use crate::fan_curve::{FanCurvePoint, MAX_SAFE_FAN_PCT};
use crate::PowerMode;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

// Logical layout dimensions (at 96 DPI / 100% scaling)
pub const WIN_WIDTH: f32 = 444.0;
pub const WIN_HEIGHT: f32 = 534.0;
pub const PAD_X: f32 = 20.0;
pub const CONTENT_W: f32 = WIN_WIDTH - PAD_X * 2.0;

// Shared header & footer anchors
pub const HEADER_H: f32 = 44.0;
pub const FOOTER_DIVIDER_Y: f32 = 488.0;
pub const FOOTER_Y: f32 = 488.0;

// Control tab anchors
pub const MODE_RAIL_Y: f32 = 58.0;
pub const MODE_RAIL_H: f32 = 36.0;
pub const MODE_HINT_Y: f32 = 101.0;

pub const TELEM_LABEL_Y: f32 = 128.0;
pub const TELEM_TOP_Y: f32 = 147.0;
pub const TELEM_ROW_H: f32 = 32.0;

pub const REFRESH_ROW_Y: f32 = 285.0;
pub const REFRESH_ROW_H: f32 = 34.0;

pub const OPT_LABEL_Y: f32 = 328.0;
pub const OPT_DIVIDER_Y: f32 = 346.0;
pub const OPT_START_Y: f32 = 351.0;
pub const OPT_ROW_H: f32 = 25.0;

// Fans tab anchors
pub const FAN_READOUT_Y: f32 = 58.0;
pub const FAN_READOUT_H: f32 = 50.0;
pub const FAN_BANNER_Y: f32 = 120.0;
pub const FAN_BANNER_H: f32 = 38.0;
pub const GRAPH_BOX_Y: f32 = 172.0;
pub const GRAPH_BOX_H: f32 = 202.0;
pub const PLOT_X: f32 = PAD_X + 34.0;
pub const PLOT_Y: f32 = GRAPH_BOX_Y + 14.0;
pub const PLOT_W: f32 = CONTENT_W - 48.0;
pub const PLOT_H: f32 = GRAPH_BOX_H - 36.0;
pub const FAN_TEMP_MIN: f32 = 30.0;
pub const FAN_TEMP_MAX: f32 = 95.0;
pub const FAN_CTRL_Y: f32 = 388.0;
pub const FAN_CTRL_H: f32 = 26.0;
pub const FAN_NOTE_Y: f32 = 432.0;

// System tab anchors
pub const SYS_LABEL_Y: f32 = 58.0;
pub const SYS_TOP_Y: f32 = 78.0;
pub const SYS_ROW_H: f32 = 34.0;
pub const SYS_NOTE_Y: f32 = 398.0;
pub const SYS_META_Y: f32 = 447.0;

// Restrained matte graphite palette (zero neon / zero rainbow pills)
pub const BG_WINDOW: u32 = 0x111113;
pub const BG_SURFACE: u32 = 0x18181B;
pub const BG_GRAPH: u32 = 0x141417;
pub const BG_DANGER_ZONE: u32 = 0x1D1A1C;
pub const BG_HOVER: u32 = 0x202024;
pub const BG_ACTIVE_SEG: u32 = 0x27272E;
pub const BG_PRESS: u32 = 0x1D1D22;

pub const BORDER_HAIRLINE: u32 = 0x26262B;
pub const BORDER_GRID: u32 = 0x1F1F25;
pub const BORDER_SUBTLE: u32 = 0x2E2E35;
pub const BORDER_ACTIVE: u32 = 0x3F3F48;
pub const BORDER_CHECKBOX: u32 = 0x4A4A55;
pub const CEILING_LINE: u32 = 0x5C5C68;

pub const TEXT_PRIMARY: u32 = 0xF2F2F4;
pub const TEXT_SECONDARY: u32 = 0x9C9CA6;
pub const TEXT_MUTED: u32 = 0x6A6A74;
pub const TEXT_ERROR: u32 = 0xE58080;

pub const ACCENT_MONO: u32 = 0xE4E4E8;
pub const ACCENT_TRACK: u32 = 0x25252B;
pub const CHECK_MARK_FG: u32 = 0x111113;

pub const fn color_f(hex: u32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: alpha,
    }
}

pub const fn colorref(hex: u32) -> u32 {
    let r = (hex >> 16) & 0xFF;
    let g = (hex >> 8) & 0xFF;
    let b = hex & 0xFF;
    (b << 16) | (g << 8) | r
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActiveTab {
    Control,
    Fans,
    System,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OptionKey {
    AutoPower,
    AutoRefresh,
    Autostart,
    MinimizeToTray,
    GlobalHotkey,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FanPolicyUi {
    Cool,
    Auto,
    Perf,
}

impl FanPolicyUi {
    pub const fn all() -> [Self; 3] {
        [Self::Cool, Self::Auto, Self::Perf]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HitTarget {
    Tab(ActiveTab),
    ModeSegment(PowerMode),
    RefreshRate(u32),
    OptionRow(OptionKey),
    FanAdminBtn,
    FanPolicy(FanPolicyUi),
    FanCurveToggle,
    FanCurveReset,
    FanCurvePoint(usize),
    UpdateBtn,
    LangFr,
    LangEn,
    HideButton,
}

#[derive(Clone, Copy)]
pub struct LogicalRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl LogicalRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn right(self) -> f32 {
        self.x + self.w
    }

    pub const fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }
}

pub const fn tab_control_rect() -> LogicalRect {
    LogicalRect::new(PAD_X, 0.0, 64.0, HEADER_H)
}

pub const fn tab_fans_rect() -> LogicalRect {
    LogicalRect::new(PAD_X + 72.0, 0.0, 86.0, HEADER_H)
}

pub const fn tab_system_rect() -> LogicalRect {
    LogicalRect::new(PAD_X + 166.0, 0.0, 62.0, HEADER_H)
}

pub const fn mode_rail_rect() -> LogicalRect {
    LogicalRect::new(PAD_X, MODE_RAIL_Y, CONTENT_W, MODE_RAIL_H)
}

pub const fn mode_segment_rect(index: usize) -> LogicalRect {
    let w = CONTENT_W / 3.0;
    LogicalRect::new(PAD_X + w * index as f32, MODE_RAIL_Y, w, MODE_RAIL_H)
}

pub fn refresh_rail_rect(count: usize) -> LogicalRect {
    let seg_w = 58.0;
    let total_w = (count as f32 * seg_w).min(240.0);
    LogicalRect::new(PAD_X + CONTENT_W - total_w, REFRESH_ROW_Y + 4.0, total_w, 26.0)
}

pub fn refresh_segment_rect(index: usize, count: usize) -> LogicalRect {
    let rail = refresh_rail_rect(count);
    let w = rail.w / count.max(1) as f32;
    LogicalRect::new(rail.x + w * index as f32, rail.y, w, rail.h)
}

pub fn visible_options(has_multi_refresh: bool) -> Vec<OptionKey> {
    let mut opts = Vec::with_capacity(5);
    opts.push(OptionKey::AutoPower);
    if has_multi_refresh {
        opts.push(OptionKey::AutoRefresh);
    }
    opts.push(OptionKey::Autostart);
    opts.push(OptionKey::MinimizeToTray);
    opts.push(OptionKey::GlobalHotkey);
    opts
}

pub fn options_block_top(has_multi_refresh: bool) -> f32 {
    if has_multi_refresh {
        OPT_LABEL_Y
    } else {
        REFRESH_ROW_Y + 6.0
    }
}

pub fn option_row_rect(index: usize, has_multi_refresh: bool) -> LogicalRect {
    let start_y = options_block_top(has_multi_refresh) + (OPT_START_Y - OPT_LABEL_Y);
    LogicalRect::new(PAD_X, start_y + index as f32 * OPT_ROW_H, CONTENT_W, OPT_ROW_H)
}

// Fans tab geometry
pub const fn fan_admin_btn_rect() -> LogicalRect {
    LogicalRect::new(PAD_X + CONTENT_W - 112.0, FAN_BANNER_Y + 6.0, 102.0, 26.0)
}

pub const fn fan_policy_rail_rect() -> LogicalRect {
    LogicalRect::new(PAD_X + CONTENT_W - 180.0, FAN_BANNER_Y + 5.0, 180.0, 28.0)
}

pub const fn fan_policy_segment_rect(index: usize) -> LogicalRect {
    let rail = fan_policy_rail_rect();
    let w = rail.w / 3.0;
    LogicalRect::new(rail.x + w * index as f32, rail.y, w, rail.h)
}

pub const fn fan_graph_box_rect() -> LogicalRect {
    LogicalRect::new(PAD_X, GRAPH_BOX_Y, CONTENT_W, GRAPH_BOX_H)
}

pub const fn fan_curve_toggle_rect() -> LogicalRect {
    LogicalRect::new(PAD_X, FAN_CTRL_Y, CONTENT_W - 108.0, FAN_CTRL_H)
}

pub const fn fan_curve_reset_rect() -> LogicalRect {
    LogicalRect::new(PAD_X + CONTENT_W - 96.0, FAN_CTRL_Y, 96.0, FAN_CTRL_H)
}

// System tab update button
pub const fn update_btn_rect() -> LogicalRect {
    LogicalRect::new(PAD_X + CONTENT_W - 172.0, SYS_META_Y - 4.0, 172.0, 26.0)
}

// Footer geometry
pub const fn lang_fr_rect() -> LogicalRect {
    LogicalRect::new(PAD_X, FOOTER_Y + 10.0, 26.0, 26.0)
}

pub const fn lang_en_rect() -> LogicalRect {
    LogicalRect::new(PAD_X + 34.0, FOOTER_Y + 10.0, 26.0, 26.0)
}

pub const fn hide_button_rect() -> LogicalRect {
    LogicalRect::new(PAD_X + CONTENT_W - 88.0, FOOTER_Y + 9.0, 88.0, 28.0)
}

// Graph coordinate mapping helpers
pub fn temp_to_x(temp_c: f32) -> f32 {
    let t = ((temp_c - FAN_TEMP_MIN) / (FAN_TEMP_MAX - FAN_TEMP_MIN)).clamp(0.0, 1.0);
    PLOT_X + t * PLOT_W
}

pub fn pct_to_y(pct: f32) -> f32 {
    let p = (pct / 100.0).clamp(0.0, 1.0);
    PLOT_Y + (1.0 - p) * PLOT_H
}

pub fn x_to_temp(px: f32) -> u8 {
    let t = ((px - PLOT_X) / PLOT_W).clamp(0.0, 1.0);
    (FAN_TEMP_MIN + t * (FAN_TEMP_MAX - FAN_TEMP_MIN)).round().clamp(FAN_TEMP_MIN, FAN_TEMP_MAX) as u8
}

pub fn y_to_pct(py: f32) -> u8 {
    let p = (1.0 - (py - PLOT_Y) / PLOT_H).clamp(0.0, 1.0);
    (p * 100.0).round().clamp(0.0, MAX_SAFE_FAN_PCT as f32) as u8
}

pub fn hit_test(
    px: f32,
    py: f32,
    tab: ActiveTab,
    supported_hz: &[u32],
    is_elevated: bool,
    has_policy: bool,
    has_fan_ctrl: bool,
    curve_points: &[FanCurvePoint],
) -> Option<HitTarget> {
    if tab_control_rect().contains(px, py) {
        return Some(HitTarget::Tab(ActiveTab::Control));
    }
    if tab_fans_rect().contains(px, py) {
        return Some(HitTarget::Tab(ActiveTab::Fans));
    }
    if tab_system_rect().contains(px, py) {
        return Some(HitTarget::Tab(ActiveTab::System));
    }
    if lang_fr_rect().contains(px, py) {
        return Some(HitTarget::LangFr);
    }
    if lang_en_rect().contains(px, py) {
        return Some(HitTarget::LangEn);
    }
    if hide_button_rect().contains(px, py) {
        return Some(HitTarget::HideButton);
    }

    match tab {
        ActiveTab::Control => {
            for (i, mode) in PowerMode::all().iter().copied().enumerate() {
                if mode_segment_rect(i).contains(px, py) {
                    return Some(HitTarget::ModeSegment(mode));
                }
            }
            let has_multi_hz = supported_hz.len() >= 2;
            if has_multi_hz {
                for (i, hz) in supported_hz.iter().copied().enumerate() {
                    if refresh_segment_rect(i, supported_hz.len()).contains(px, py) {
                        return Some(HitTarget::RefreshRate(hz));
                    }
                }
            }
            for (i, opt) in visible_options(has_multi_hz).into_iter().enumerate() {
                if option_row_rect(i, has_multi_hz).contains(px, py) {
                    return Some(HitTarget::OptionRow(opt));
                }
            }
        }
        ActiveTab::Fans => {
            if !is_elevated && fan_admin_btn_rect().contains(px, py) {
                return Some(HitTarget::FanAdminBtn);
            }
            if is_elevated && has_policy {
                for (i, pol) in FanPolicyUi::all().iter().copied().enumerate() {
                    if fan_policy_segment_rect(i).contains(px, py) {
                        return Some(HitTarget::FanPolicy(pol));
                    }
                }
            }
            // Allow clicking/dragging curve points whenever elevated with fan control
            if is_elevated && has_fan_ctrl {
                for (i, pt) in curve_points.iter().enumerate() {
                    let cx = temp_to_x(pt.temp_c as f32);
                    let cy = pct_to_y(pt.fan_pct as f32);
                    let dx = px - cx;
                    let dy = py - cy;
                    if dx * dx + dy * dy <= 12.0 * 12.0 {
                        return Some(HitTarget::FanCurvePoint(i));
                    }
                }
                if fan_curve_toggle_rect().contains(px, py) {
                    return Some(HitTarget::FanCurveToggle);
                }
            }
            if fan_curve_reset_rect().contains(px, py) {
                return Some(HitTarget::FanCurveReset);
            }
        }
        ActiveTab::System => {
            if update_btn_rect().contains(px, py) {
                return Some(HitTarget::UpdateBtn);
            }
        }
    }

    None
}
