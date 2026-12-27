use crate::PowerMode;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

// Logical layout dimensions (at 96 DPI / 100% scaling)
pub const WIN_WIDTH: f32 = 424.0;
pub const WIN_HEIGHT: f32 = 530.0;
pub const PAD_X: f32 = 20.0;
pub const CONTENT_W: f32 = WIN_WIDTH - PAD_X * 2.0;

// Shared header & footer anchors
pub const HEADER_H: f32 = 44.0;
pub const FOOTER_DIVIDER_Y: f32 = 484.0;
pub const FOOTER_Y: f32 = 484.0;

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

// System tab anchors
pub const SYS_LABEL_Y: f32 = 58.0;
pub const SYS_TOP_Y: f32 = 78.0;
pub const SYS_ROW_H: f32 = 34.0;
pub const SYS_NOTE_Y: f32 = 400.0;
pub const SYS_FOOTER_META_Y: f32 = 453.0;

// Restrained matte graphite palette (zero neon / zero rainbow pills)
pub const BG_WINDOW: u32 = 0x111113;
pub const BG_SURFACE: u32 = 0x18181B;
pub const BG_HOVER: u32 = 0x202024;
pub const BG_ACTIVE_SEG: u32 = 0x27272E;
pub const BG_PRESS: u32 = 0x1D1D22;

pub const BORDER_HAIRLINE: u32 = 0x26262B;
pub const BORDER_SUBTLE: u32 = 0x2E2E35;
pub const BORDER_ACTIVE: u32 = 0x3F3F48;
pub const BORDER_CHECKBOX: u32 = 0x4A4A55;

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

/// Converts 0xRRGGBB to Win32 COLORREF (0x00BBGGRR).
pub const fn colorref(hex: u32) -> u32 {
    let r = (hex >> 16) & 0xFF;
    let g = (hex >> 8) & 0xFF;
    let b = hex & 0xFF;
    (b << 16) | (g << 8) | r
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActiveTab {
    Control,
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
pub enum HitTarget {
    Tab(ActiveTab),
    ModeSegment(PowerMode),
    RefreshRate(u32),
    OptionRow(OptionKey),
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

pub const fn tab_system_rect() -> LogicalRect {
    LogicalRect::new(PAD_X + 76.0, 0.0, 64.0, HEADER_H)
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

pub const fn lang_fr_rect() -> LogicalRect {
    LogicalRect::new(PAD_X, FOOTER_Y + 9.0, 26.0, 26.0)
}

pub const fn lang_en_rect() -> LogicalRect {
    LogicalRect::new(PAD_X + 34.0, FOOTER_Y + 9.0, 26.0, 26.0)
}

pub const fn hide_button_rect() -> LogicalRect {
    LogicalRect::new(PAD_X + CONTENT_W - 88.0, FOOTER_Y + 8.0, 88.0, 28.0)
}

pub fn hit_test(
    px: f32,
    py: f32,
    tab: ActiveTab,
    supported_hz: &[u32],
) -> Option<HitTarget> {
    if tab_control_rect().contains(px, py) {
        return Some(HitTarget::Tab(ActiveTab::Control));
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

    if tab == ActiveTab::Control {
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

    None
}
