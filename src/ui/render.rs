use crate::fan_curve::{FanCurvePoint, MAX_SAFE_FAN_PCT};
use crate::hardware::{HardwareInfo, PowerSource};
use crate::hp_wmi::HpWmiStatus;
use crate::i18n::{strings, Lang};
use crate::power::{mode_hint, mode_label, PowerMode, PowerState};
use crate::ui::theme::{
    self, color_f, fan_admin_btn_rect, fan_curve_reset_rect, fan_curve_toggle_rect,
    fan_graph_box_rect, fan_policy_rail_rect, fan_policy_segment_rect, hide_button_rect,
    lang_en_rect, lang_fr_rect, mode_rail_rect, mode_segment_rect, option_row_rect,
    options_block_top, pct_to_y, refresh_rail_rect, refresh_segment_rect, tab_control_rect,
    tab_fans_rect, tab_system_rect, temp_to_x, update_btn_rect, visible_options, ActiveTab,
    FanPolicyUi, HitTarget, LogicalRect, OptionKey,
};
use crate::{GpuState, TelemetrySnapshot};
use windows::core::{w, Result};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_CAP_STYLE_FLAT,
    D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_DASH, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LINE_JOIN_ROUND,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
    D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

#[derive(Clone, Debug)]
pub enum UpdateUiState {
    Idle,
    Checking,
    UpToDate,
    Available { version: String },
    Error,
}

pub struct RenderState<'a> {
    pub tab: ActiveTab,
    pub lang: Lang,
    pub hardware: &'a HardwareInfo,
    pub active_mode: PowerMode,
    pub power_state: &'a PowerState,
    pub supported_hz: &'a [u32],
    pub current_hz: Option<u32>,
    pub snapshot: &'a TelemetrySnapshot,
    pub has_sample: bool,
    pub auto_power: bool,
    pub auto_refresh: bool,
    pub autostart: bool,
    pub minimize_to_tray: bool,
    pub global_hotkey: bool,
    pub wmi_status: HpWmiStatus,
    pub is_elevated: bool,
    pub fan_policy: FanPolicyUi,
    pub fan_curve_enabled: bool,
    pub fan_curve_points: &'a [FanCurvePoint],
    pub dragging_point: Option<usize>,
    pub update_state: &'a UpdateUiState,
    pub hover: Option<HitTarget>,
    pub pressed: Option<HitTarget>,
    pub status_msg: Option<(&'a str, bool)>,
}

struct TextFormats {
    tab: IDWriteTextFormat,
    header_model: IDWriteTextFormat,
    seg_label: IDWriteTextFormat,
    seg_small: IDWriteTextFormat,
    hint: IDWriteTextFormat,
    section: IDWriteTextFormat,
    row_label: IDWriteTextFormat,
    row_value: IDWriteTextFormat,
    row_value_muted: IDWriteTextFormat,
    fan_metric_label: IDWriteTextFormat,
    fan_metric_value: IDWriteTextFormat,
    axis: IDWriteTextFormat,
    axis_right: IDWriteTextFormat,
    tooltip: IDWriteTextFormat,
    option: IDWriteTextFormat,
    wrap_muted: IDWriteTextFormat,
    footer_lang: IDWriteTextFormat,
    footer_meta: IDWriteTextFormat,
    button: IDWriteTextFormat,
    button_small: IDWriteTextFormat,
}

pub struct Renderer {
    d2d_factory: ID2D1Factory,
    round_stroke: ID2D1StrokeStyle,
    dash_stroke: ID2D1StrokeStyle,
    formats: TextFormats,
    target: Option<ID2D1HwndRenderTarget>,
    dpi: u32,
}

fn make_format(
    dw: &IDWriteFactory,
    family: windows::core::PCWSTR,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
    valign: windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT,
    wrap: bool,
) -> Result<IDWriteTextFormat> {
    unsafe {
        let fmt = dw.CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("fr-FR"),
        )?;
        fmt.SetTextAlignment(align)?;
        fmt.SetParagraphAlignment(valign)?;
        fmt.SetWordWrapping(if wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        })?;
        if !wrap {
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            if let Ok(ellipsis) = dw.CreateEllipsisTrimmingSign(&fmt) {
                let _ = fmt.SetTrimming(&trimming, &ellipsis);
            }
        }
        Ok(fmt)
    }
}

fn create_formats(dw: &IDWriteFactory) -> Result<TextFormats> {
    let font = w!("Segoe UI Variable Text");
    Ok(TextFormats {
        tab: make_format(dw, font, 12.4, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        header_model: make_format(dw, font, 11.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        seg_label: make_format(dw, font, 12.4, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        seg_small: make_format(dw, font, 11.4, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        hint: make_format(dw, font, 11.1, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        section: make_format(dw, font, 10.6, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        row_label: make_format(dw, font, 12.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        row_value: make_format(dw, font, 12.0, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        row_value_muted: make_format(dw, font, 11.8, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        fan_metric_label: make_format(dw, font, 10.2, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, false)?,
        fan_metric_value: make_format(dw, font, 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        axis: make_format(dw, font, 9.8, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        axis_right: make_format(dw, font, 9.8, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        tooltip: make_format(dw, font, 10.4, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        option: make_format(dw, font, 11.8, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        wrap_muted: make_format(dw, font, 11.1, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, true)?,
        footer_lang: make_format(dw, font, 11.2, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        footer_meta: make_format(dw, font, 10.8, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        button: make_format(dw, font, 11.8, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
        button_small: make_format(dw, font, 11.0, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
    })
}

impl Renderer {
    pub fn new(dpi: u32) -> Result<Self> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let round_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                ..Default::default()
            };
            let round_stroke = d2d_factory.CreateStrokeStyle(&round_props, None)?;
            let dash_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_FLAT,
                endCap: D2D1_CAP_STYLE_FLAT,
                dashCap: D2D1_CAP_STYLE_FLAT,
                dashStyle: D2D1_DASH_STYLE_DASH,
                ..Default::default()
            };
            let dash_stroke = d2d_factory.CreateStrokeStyle(&dash_props, None)?;
            let formats = create_formats(&dwrite_factory)?;
            Ok(Self {
                d2d_factory,
                round_stroke,
                dash_stroke,
                formats,
                target: None,
                dpi: dpi.max(96),
            })
        }
    }

    pub fn set_dpi(&mut self, dpi: u32, width: u32, height: u32) {
        self.dpi = dpi.max(96);
        if let Some(rt) = &self.target {
            unsafe {
                rt.SetDpi(self.dpi as f32, self.dpi as f32);
                let _ = rt.Resize(&D2D_SIZE_U { width, height });
            }
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if let Some(rt) = &self.target {
            unsafe {
                let _ = rt.Resize(&D2D_SIZE_U { width, height });
            }
        }
    }

    fn ensure_target(&mut self, hwnd: HWND, width: u32, height: u32) -> Result<ID2D1HwndRenderTarget> {
        if let Some(rt) = &self.target {
            return Ok(rt.clone());
        }
        unsafe {
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: self.dpi as f32,
                dpiY: self.dpi as f32,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: width.max(1),
                    height: height.max(1),
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let rt = self.d2d_factory.CreateHwndRenderTarget(&rt_props, &hwnd_props)?;
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
            self.target = Some(rt.clone());
            Ok(rt)
        }
    }

    pub fn render(&mut self, hwnd: HWND, width: u32, height: u32, state: &RenderState<'_>) {
        if width == 0 || height == 0 {
            return;
        }
        let rt = match self.ensure_target(hwnd, width, height) {
            Ok(rt) => rt,
            Err(_) => return,
        };

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&color_f(theme::BG_WINDOW, 1.0)));

            let brush = match rt.CreateSolidColorBrush(&color_f(theme::TEXT_PRIMARY, 1.0), None) {
                Ok(b) => b,
                Err(_) => {
                    let _ = rt.EndDraw(None, None);
                    return;
                }
            };

            self.draw_header(&rt, &brush, state);

            match state.tab {
                ActiveTab::Control => self.draw_control_tab(&rt, &brush, state),
                ActiveTab::Fans => self.draw_fans_tab(&rt, &brush, state),
                ActiveTab::System => self.draw_system_tab(&rt, &brush, state),
            }

            self.draw_footer(&rt, &brush, state);

            if rt.EndDraw(None, None).is_err() {
                self.target = None;
            }
        }
    }

    unsafe fn set_color(brush: &ID2D1SolidColorBrush, hex: u32, alpha: f32) {
        let c: D2D1_COLOR_F = color_f(hex, alpha);
        brush.SetColor(&c);
    }

    unsafe fn draw_text(
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        fmt: &IDWriteTextFormat,
        text: &str,
        rect: LogicalRect,
        hex: u32,
        alpha: f32,
    ) {
        Self::set_color(brush, hex, alpha);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let d2d_rect = D2D_RECT_F {
            left: rect.x,
            top: rect.y,
            right: rect.right(),
            bottom: rect.bottom(),
        };
        rt.DrawText(&wide, fmt, &d2d_rect, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, Default::default());
    }

    unsafe fn fill_round_rect(
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        rect: LogicalRect,
        radius: f32,
        hex: u32,
        alpha: f32,
    ) {
        Self::set_color(brush, hex, alpha);
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.x,
                top: rect.y,
                right: rect.right(),
                bottom: rect.bottom(),
            },
            radiusX: radius,
            radiusY: radius,
        };
        rt.FillRoundedRectangle(&rr, brush);
    }

    unsafe fn stroke_round_rect(
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        rect: LogicalRect,
        radius: f32,
        hex: u32,
        alpha: f32,
        stroke_w: f32,
    ) {
        Self::set_color(brush, hex, alpha);
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.x + stroke_w * 0.5,
                top: rect.y + stroke_w * 0.5,
                right: rect.right() - stroke_w * 0.5,
                bottom: rect.bottom() - stroke_w * 0.5,
            },
            radiusX: radius,
            radiusY: radius,
        };
        rt.DrawRoundedRectangle(&rr, brush, stroke_w, None);
    }

    unsafe fn draw_hline(
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        x1: f32,
        x2: f32,
        y: f32,
        hex: u32,
    ) {
        Self::set_color(brush, hex, 1.0);
        rt.DrawLine(
            D2D_POINT_2F { x: x1, y: y + 0.5 },
            D2D_POINT_2F { x: x2, y: y + 0.5 },
            brush,
            1.0,
            None,
        );
    }

    unsafe fn draw_header(&self, rt: &ID2D1HwndRenderTarget, brush: &ID2D1SolidColorBrush, state: &RenderState<'_>) {
        let t = strings(state.lang);

        Self::draw_hline(rt, brush, 0.0, theme::WIN_WIDTH, theme::HEADER_H - 1.0, theme::BORDER_HAIRLINE);

        let tabs = [
            (ActiveTab::Control, tab_control_rect(), t.tab_control),
            (ActiveTab::Fans, tab_fans_rect(), t.tab_fans),
            (ActiveTab::System, tab_system_rect(), t.tab_system),
        ];

        for (tab, rect, label) in tabs {
            let active = state.tab == tab;
            let hovered = state.hover == Some(HitTarget::Tab(tab));
            let color = if active {
                theme::TEXT_PRIMARY
            } else if hovered {
                0xC4C4CC
            } else {
                theme::TEXT_MUTED
            };
            Self::draw_text(rt, brush, &self.formats.tab, label, rect, color, 1.0);
            if active {
                let line = LogicalRect::new(rect.x + 6.0, theme::HEADER_H - 2.0, rect.w - 12.0, 2.0);
                Self::fill_round_rect(rt, brush, line, 0.0, theme::ACCENT_MONO, 1.0);
            }
        }

        let model_label = shorten_model_name(&state.hardware.model);
        let model_rect = LogicalRect::new(
            theme::PAD_X + 236.0,
            0.0,
            theme::CONTENT_W - 236.0,
            theme::HEADER_H,
        );
        Self::draw_text(rt, brush, &self.formats.header_model, &model_label, model_rect, theme::TEXT_MUTED, 1.0);
    }

    unsafe fn draw_control_tab(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        state: &RenderState<'_>,
    ) {
        let t = strings(state.lang);

        let rail = mode_rail_rect();
        Self::fill_round_rect(rt, brush, rail, 6.0, theme::BG_SURFACE, 1.0);
        Self::stroke_round_rect(rt, brush, rail, 6.0, theme::BORDER_SUBTLE, 1.0, 1.0);

        for (i, mode) in PowerMode::all().iter().copied().enumerate() {
            let seg = mode_segment_rect(i);
            let active = state.active_mode == mode;
            let hovered = state.hover == Some(HitTarget::ModeSegment(mode));
            let pressed = state.pressed == Some(HitTarget::ModeSegment(mode));

            if active {
                let inset = LogicalRect::new(seg.x + 2.0, seg.y + 2.0, seg.w - 4.0, seg.h - 4.0);
                Self::fill_round_rect(rt, brush, inset, 4.0, theme::BG_ACTIVE_SEG, 1.0);
                Self::stroke_round_rect(rt, brush, inset, 4.0, theme::BORDER_ACTIVE, 1.0, 1.0);
                let bar = LogicalRect::new(inset.x + inset.w * 0.34, inset.bottom() - 2.0, inset.w * 0.32, 1.5);
                Self::fill_round_rect(rt, brush, bar, 0.5, theme::ACCENT_MONO, 0.85);
            } else if pressed {
                let inset = LogicalRect::new(seg.x + 2.0, seg.y + 2.0, seg.w - 4.0, seg.h - 4.0);
                Self::fill_round_rect(rt, brush, inset, 4.0, theme::BG_PRESS, 1.0);
            } else if hovered {
                let inset = LogicalRect::new(seg.x + 2.0, seg.y + 2.0, seg.w - 4.0, seg.h - 4.0);
                Self::fill_round_rect(rt, brush, inset, 4.0, theme::BG_HOVER, 1.0);
            }

            if i > 0 && !active && state.active_mode != PowerMode::all()[i - 1] {
                Self::set_color(brush, theme::BORDER_HAIRLINE, 1.0);
                rt.DrawLine(
                    D2D_POINT_2F { x: seg.x, y: seg.y + 8.0 },
                    D2D_POINT_2F { x: seg.x, y: seg.bottom() - 8.0 },
                    brush,
                    1.0,
                    None,
                );
            }

            let fg = if active {
                theme::TEXT_PRIMARY
            } else if hovered {
                0xD0D0D6
            } else {
                theme::TEXT_SECONDARY
            };
            Self::draw_text(rt, brush, &self.formats.seg_label, mode_label(mode, state.lang), seg, fg, 1.0);
        }

        let hint_rect = LogicalRect::new(theme::PAD_X, theme::MODE_HINT_Y, theme::CONTENT_W, 16.0);
        if let Some((msg, is_err)) = state.status_msg {
            let color = if is_err { theme::TEXT_ERROR } else { theme::TEXT_PRIMARY };
            Self::draw_text(rt, brush, &self.formats.hint, msg, hint_rect, color, 1.0);
        } else {
            Self::draw_text(
                rt,
                brush,
                &self.formats.hint,
                mode_hint(state.active_mode, state.lang),
                hint_rect,
                theme::TEXT_SECONDARY,
                1.0,
            );
        }

        Self::draw_text(
            rt,
            brush,
            &self.formats.section,
            t.section_telemetry,
            LogicalRect::new(theme::PAD_X, theme::TELEM_LABEL_Y, theme::CONTENT_W, 15.0),
            theme::TEXT_MUTED,
            1.0,
        );
        Self::draw_hline(rt, brush, theme::PAD_X, theme::PAD_X + theme::CONTENT_W, theme::TELEM_TOP_Y, theme::BORDER_HAIRLINE);

        let cpu_val = if !state.has_sample {
            "—".to_string()
        } else {
            let mut parts: Vec<String> = Vec::with_capacity(3);
            if let Some(p) = state.snapshot.cpu_pct {
                parts.push(format!("{:.0} %", p.clamp(0.0, 100.0)));
            }
            if let Some(mhz) = state.snapshot.cpu_mhz {
                parts.push(format!("{} MHz", fmt_int(mhz, state.lang)));
            }
            if let Some(temp) = state.snapshot.cpu_temp_c {
                parts.push(format!("{:.0} °C", temp));
            }
            if parts.is_empty() { "—".to_string() } else { parts.join(" · ") }
        };
        self.draw_kv_row(rt, brush, 0, theme::TELEM_TOP_Y, theme::TELEM_ROW_H, t.label_cpu, &cpu_val, false);

        let ram_val = if state.snapshot.ram_total_gb > 0.0 {
            let unit = if state.lang == Lang::Fr { "Go" } else { "GB" };
            format!(
                "{} / {} {}",
                fmt_dec(state.snapshot.ram_used_gb, state.lang),
                fmt_dec(state.snapshot.ram_total_gb, state.lang),
                unit
            )
        } else {
            "—".to_string()
        };
        let r1_y = theme::TELEM_TOP_Y + theme::TELEM_ROW_H;
        self.draw_kv_row(rt, brush, 1, theme::TELEM_TOP_Y, theme::TELEM_ROW_H, t.label_ram, &ram_val, false);
        if state.snapshot.ram_total_gb > 0.0 {
            let ratio = (state.snapshot.ram_used_gb / state.snapshot.ram_total_gb).clamp(0.0, 1.0);
            let bar_w = 56.0;
            let bar_x = theme::PAD_X + 104.0;
            let bar_y = r1_y + (theme::TELEM_ROW_H - 2.0) * 0.5;
            Self::fill_round_rect(rt, brush, LogicalRect::new(bar_x, bar_y, bar_w, 2.0), 1.0, theme::ACCENT_TRACK, 1.0);
            Self::fill_round_rect(rt, brush, LogicalRect::new(bar_x, bar_y, (bar_w * ratio).max(2.0), 2.0), 1.0, theme::ACCENT_MONO, 0.85);
        }

        let (gpu_val, gpu_muted) = match state.snapshot.gpu_state {
            GpuState::SleepingD3 => (t.gpu_sleeping_d3.to_string(), true),
            GpuState::Unavailable => (t.gpu_unavailable.to_string(), true),
            GpuState::Active { temp_c, power_w, util_pct, .. } => {
                let mut parts: Vec<String> = Vec::with_capacity(3);
                if let Some(temp) = temp_c {
                    parts.push(format!("{:.0} °C", temp));
                }
                if let Some(w) = power_w {
                    parts.push(format!("{} W", fmt_dec(w, state.lang)));
                }
                if let Some(u) = util_pct {
                    parts.push(format!("{} %", u));
                }
                if parts.is_empty() { ("D0".to_string(), false) } else { (parts.join(" · "), false) }
            }
        };
        let gpu_label = if state.hardware.gpu_short_name.is_empty() {
            "GPU"
        } else {
            state.hardware.gpu_short_name.as_str()
        };
        self.draw_kv_row(rt, brush, 2, theme::TELEM_TOP_Y, theme::TELEM_ROW_H, gpu_label, &gpu_val, gpu_muted);

        let pwr = &state.snapshot.power_status;
        let pwr_val = match (pwr.source, pwr.battery_pct) {
            (PowerSource::Ac, Some(pct)) => format!("{} · {} %", t.power_ac, pct),
            (PowerSource::Ac, None) => t.power_ac.to_string(),
            (PowerSource::Battery, Some(pct)) => format!("{} · {} %", t.power_battery, pct),
            (PowerSource::Battery, None) => t.power_battery.to_string(),
            (PowerSource::Unknown, Some(pct)) => format!("{} · {} %", t.power_unknown, pct),
            (PowerSource::Unknown, None) => t.power_unknown.to_string(),
        };
        self.draw_kv_row(rt, brush, 3, theme::TELEM_TOP_Y, theme::TELEM_ROW_H, t.label_power, &pwr_val, false);

        let has_multi_hz = state.supported_hz.len() >= 2;
        if has_multi_hz {
            let lbl = LogicalRect::new(theme::PAD_X, theme::REFRESH_ROW_Y, 160.0, theme::REFRESH_ROW_H);
            Self::draw_text(rt, brush, &self.formats.row_label, t.label_refresh, lbl, theme::TEXT_SECONDARY, 1.0);

            let rail = refresh_rail_rect(state.supported_hz.len());
            Self::fill_round_rect(rt, brush, rail, 5.0, theme::BG_SURFACE, 1.0);
            Self::stroke_round_rect(rt, brush, rail, 5.0, theme::BORDER_SUBTLE, 1.0, 1.0);

            for (i, hz) in state.supported_hz.iter().copied().enumerate() {
                let seg = refresh_segment_rect(i, state.supported_hz.len());
                let active = state.current_hz == Some(hz);
                let hovered = state.hover == Some(HitTarget::RefreshRate(hz));
                if active {
                    let inset = LogicalRect::new(seg.x + 2.0, seg.y + 2.0, seg.w - 4.0, seg.h - 4.0);
                    Self::fill_round_rect(rt, brush, inset, 3.0, theme::BG_ACTIVE_SEG, 1.0);
                    Self::stroke_round_rect(rt, brush, inset, 3.0, theme::BORDER_ACTIVE, 1.0, 1.0);
                } else if hovered {
                    let inset = LogicalRect::new(seg.x + 2.0, seg.y + 2.0, seg.w - 4.0, seg.h - 4.0);
                    Self::fill_round_rect(rt, brush, inset, 3.0, theme::BG_HOVER, 1.0);
                }
                let text = format!("{} Hz", hz);
                let fg = if active { theme::TEXT_PRIMARY } else if hovered { 0xD0D0D6 } else { theme::TEXT_SECONDARY };
                Self::draw_text(rt, brush, &self.formats.seg_small, &text, seg, fg, 1.0);
            }
        }

        let opt_top = options_block_top(has_multi_hz);
        Self::draw_text(
            rt,
            brush,
            &self.formats.section,
            t.section_options,
            LogicalRect::new(theme::PAD_X, opt_top, theme::CONTENT_W, 15.0),
            theme::TEXT_MUTED,
            1.0,
        );
        Self::draw_hline(
            rt,
            brush,
            theme::PAD_X,
            theme::PAD_X + theme::CONTENT_W,
            opt_top + (theme::OPT_DIVIDER_Y - theme::OPT_LABEL_Y),
            theme::BORDER_HAIRLINE,
        );

        for (i, key) in visible_options(has_multi_hz).into_iter().enumerate() {
            let row = option_row_rect(i, has_multi_hz);
            let hovered = state.hover == Some(HitTarget::OptionRow(key));
            let (checked, label) = match key {
                OptionKey::AutoPower => (state.auto_power, t.opt_auto_power),
                OptionKey::AutoRefresh => (state.auto_refresh, t.opt_auto_refresh),
                OptionKey::Autostart => (state.autostart, t.opt_autostart),
                OptionKey::MinimizeToTray => (state.minimize_to_tray, t.opt_minimize_to_tray),
                OptionKey::GlobalHotkey => (state.global_hotkey, t.opt_hotkey),
            };
            self.draw_checkbox_row(rt, brush, row, label, checked, hovered, true);
        }
    }

    unsafe fn draw_fans_tab(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        state: &RenderState<'_>,
    ) {
        let t = strings(state.lang);

        // 1. Hairline 4-column readout strip: CPU temp | Fan CPU | GPU temp | Fan GPU
        let r_top = theme::FAN_READOUT_Y;
        let r_h = theme::FAN_READOUT_H;
        Self::draw_hline(rt, brush, theme::PAD_X, theme::PAD_X + theme::CONTENT_W, r_top, theme::BORDER_HAIRLINE);
        Self::draw_hline(rt, brush, theme::PAD_X, theme::PAD_X + theme::CONTENT_W, r_top + r_h, theme::BORDER_HAIRLINE);

        let col_w = theme::CONTENT_W / 4.0;
        for i in 1..4 {
            let lx = theme::PAD_X + col_w * i as f32;
            Self::set_color(brush, theme::BORDER_HAIRLINE, 1.0);
            rt.DrawLine(
                D2D_POINT_2F { x: lx, y: r_top + 10.0 },
                D2D_POINT_2F { x: lx, y: r_top + r_h - 10.0 },
                brush,
                1.0,
                None,
            );
        }

        let cpu_temp = state
            .snapshot
            .cpu_temp_c
            .map(|c| format!("{:.0} °C", c))
            .unwrap_or_else(|| "—".to_string());
        let fan_cpu = state
            .snapshot
            .fan_cpu_rpm
            .map(|r| format!("{} RPM", fmt_int(r as u32, state.lang)))
            .unwrap_or_else(|| "—".to_string());
        let gpu_label = if state.hardware.gpu_short_name.is_empty() {
            "GPU"
        } else {
            state.hardware.gpu_short_name.as_str()
        };
        let (gpu_temp, gpu_muted) = match state.snapshot.gpu_state {
            GpuState::SleepingD3 => (t.gpu_sleeping_d3.to_string(), true),
            GpuState::Unavailable => ("—".to_string(), true),
            GpuState::Active { temp_c: Some(c), .. } => (format!("{:.0} °C", c), false),
            GpuState::Active { temp_c: None, .. } => ("D0".to_string(), false),
        };
        let fan_gpu = state
            .snapshot
            .fan_gpu_rpm
            .map(|r| format!("{} RPM", fmt_int(r as u32, state.lang)))
            .unwrap_or_else(|| "—".to_string());

        let metrics: [(&str, &str, bool); 4] = [
            ("CPU", &cpu_temp, state.snapshot.cpu_temp_c.is_none()),
            (t.fan_cpu_label, &fan_cpu, state.snapshot.fan_cpu_rpm.is_none()),
            (gpu_label, &gpu_temp, gpu_muted),
            (t.fan_gpu_label, &fan_gpu, state.snapshot.fan_gpu_rpm.is_none()),
        ];

        for (i, (lbl, val, muted)) in metrics.iter().enumerate() {
            let x = theme::PAD_X + col_w * i as f32 + if i == 0 { 0.0 } else { 10.0 };
            let w = col_w - if i == 0 { 6.0 } else { 12.0 };
            Self::draw_text(rt, brush, &self.formats.fan_metric_label, lbl, LogicalRect::new(x, r_top + 7.0, w, 14.0), theme::TEXT_MUTED, 1.0);
            Self::draw_text(
                rt,
                brush,
                &self.formats.fan_metric_value,
                val,
                LogicalRect::new(x, r_top + 20.0, w, 24.0),
                if *muted { theme::TEXT_MUTED } else { theme::TEXT_PRIMARY },
                1.0,
            );
        }

        // 2. Elevation / capability banner OR BIOS thermal policy selector
        let (has_policy, has_fan_ctrl) = match state.wmi_status {
            HpWmiStatus::Ready { has_thermal_policy, has_fan_control, .. } => (has_thermal_policy, has_fan_control),
            _ => (false, false),
        };

        if !state.is_elevated {
            let banner = LogicalRect::new(theme::PAD_X, theme::FAN_BANNER_Y, theme::CONTENT_W, theme::FAN_BANNER_H);
            Self::fill_round_rect(rt, brush, banner, 5.0, theme::BG_SURFACE, 1.0);
            Self::stroke_round_rect(rt, brush, banner, 5.0, theme::BORDER_SUBTLE, 1.0, 1.0);

            let txt_r = LogicalRect::new(banner.x + 12.0, banner.y, banner.w - 130.0, banner.h);
            Self::draw_text(rt, brush, &self.formats.hint, t.fan_admin_required, txt_r, theme::TEXT_SECONDARY, 1.0);

            let btn = fan_admin_btn_rect();
            let hov = state.hover == Some(HitTarget::FanAdminBtn);
            Self::fill_round_rect(rt, brush, btn, 4.0, if hov { theme::BG_ACTIVE_SEG } else { theme::BG_HOVER }, 1.0);
            Self::stroke_round_rect(rt, brush, btn, 4.0, if hov { theme::BORDER_ACTIVE } else { theme::BORDER_SUBTLE }, 1.0, 1.0);
            Self::draw_text(rt, brush, &self.formats.button_small, t.fan_admin_btn, btn, theme::TEXT_PRIMARY, 1.0);
        } else if !has_policy && !has_fan_ctrl {
            let banner = LogicalRect::new(theme::PAD_X, theme::FAN_BANNER_Y, theme::CONTENT_W, theme::FAN_BANNER_H);
            Self::fill_round_rect(rt, brush, banner, 5.0, theme::BG_SURFACE, 1.0);
            Self::stroke_round_rect(rt, brush, banner, 5.0, theme::BORDER_SUBTLE, 1.0, 1.0);
            let txt_r = LogicalRect::new(banner.x + 12.0, banner.y, banner.w - 24.0, banner.h);
            Self::draw_text(rt, brush, &self.formats.hint, t.fan_unsupported, txt_r, theme::TEXT_SECONDARY, 1.0);
        } else if has_policy {
            let lbl_r = LogicalRect::new(theme::PAD_X, theme::FAN_BANNER_Y, 210.0, theme::FAN_BANNER_H);
            Self::draw_text(rt, brush, &self.formats.row_label, t.fan_policy_label, lbl_r, theme::TEXT_SECONDARY, 1.0);

            let rail = fan_policy_rail_rect();
            Self::fill_round_rect(rt, brush, rail, 5.0, theme::BG_SURFACE, 1.0);
            Self::stroke_round_rect(rt, brush, rail, 5.0, theme::BORDER_SUBTLE, 1.0, 1.0);

            for (i, pol) in FanPolicyUi::all().iter().copied().enumerate() {
                let seg = fan_policy_segment_rect(i);
                let active = state.fan_policy == pol;
                let hov = state.hover == Some(HitTarget::FanPolicy(pol));
                if active {
                    let inset = LogicalRect::new(seg.x + 2.0, seg.y + 2.0, seg.w - 4.0, seg.h - 4.0);
                    Self::fill_round_rect(rt, brush, inset, 3.0, theme::BG_ACTIVE_SEG, 1.0);
                    Self::stroke_round_rect(rt, brush, inset, 3.0, theme::BORDER_ACTIVE, 1.0, 1.0);
                } else if hov {
                    let inset = LogicalRect::new(seg.x + 2.0, seg.y + 2.0, seg.w - 4.0, seg.h - 4.0);
                    Self::fill_round_rect(rt, brush, inset, 3.0, theme::BG_HOVER, 1.0);
                }
                let text = match pol {
                    FanPolicyUi::Cool => t.fan_policy_cool,
                    FanPolicyUi::Auto => t.fan_policy_auto,
                    FanPolicyUi::Perf => t.fan_policy_perf,
                };
                Self::draw_text(
                    rt,
                    brush,
                    &self.formats.seg_small,
                    text,
                    seg,
                    if active { theme::TEXT_PRIMARY } else { theme::TEXT_SECONDARY },
                    1.0,
                );
            }
        }

        // 3. Pure Direct2D interactive 5-point fan curve graph
        self.draw_fan_graph(rt, brush, state, state.is_elevated && has_fan_ctrl);

        // 4. Enable curve toggle + reset button
        let interactive = state.is_elevated && has_fan_ctrl;
        self.draw_checkbox_row(
            rt,
            brush,
            fan_curve_toggle_rect(),
            t.fan_curve_enable,
            state.fan_curve_enabled,
            interactive && state.hover == Some(HitTarget::FanCurveToggle),
            interactive,
        );

        let reset = fan_curve_reset_rect();
        let reset_hov = state.hover == Some(HitTarget::FanCurveReset);
        Self::fill_round_rect(rt, brush, reset, 4.0, if reset_hov { theme::BG_HOVER } else { theme::BG_SURFACE }, 1.0);
        Self::stroke_round_rect(rt, brush, reset, 4.0, if reset_hov { theme::BORDER_ACTIVE } else { theme::BORDER_SUBTLE }, 1.0, 1.0);
        Self::draw_text(rt, brush, &self.formats.button_small, t.fan_curve_reset, reset, theme::TEXT_SECONDARY, 1.0);

        // 5. Inline status message OR safety handoff note
        let note_rect = LogicalRect::new(theme::PAD_X, theme::FAN_NOTE_Y, theme::CONTENT_W, 42.0);
        if let Some((msg, is_err)) = state.status_msg {
            Self::draw_text(
                rt,
                brush,
                &self.formats.wrap_muted,
                msg,
                note_rect,
                if is_err { theme::TEXT_ERROR } else { theme::TEXT_PRIMARY },
                1.0,
            );
        } else {
            Self::draw_text(rt, brush, &self.formats.wrap_muted, t.fan_safety_note, note_rect, theme::TEXT_MUTED, 1.0);
        }
    }

    unsafe fn draw_fan_graph(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        state: &RenderState<'_>,
        interactive: bool,
    ) {
        let t = strings(state.lang);
        let box_r = fan_graph_box_rect();
        Self::fill_round_rect(rt, brush, box_r, 5.0, theme::BG_GRAPH, 1.0);
        Self::stroke_round_rect(rt, brush, box_r, 5.0, theme::BORDER_SUBTLE, 1.0, 1.0);

        // Faint tinted zone above safe 80% EC ceiling
        let ceiling_y = pct_to_y(MAX_SAFE_FAN_PCT as f32);
        let danger_r = LogicalRect::new(theme::PLOT_X, theme::PLOT_Y, theme::PLOT_W, ceiling_y - theme::PLOT_Y);
        Self::fill_round_rect(rt, brush, danger_r, 0.0, theme::BG_DANGER_ZONE, 0.85);

        // Horizontal grid lines & Y axis labels
        for pct in [0u32, 20, 40, 60, 80, 100] {
            let gy = pct_to_y(pct as f32);
            if pct != 80 {
                Self::draw_hline(rt, brush, theme::PLOT_X, theme::PLOT_X + theme::PLOT_W, gy, theme::BORDER_GRID);
            }
            if pct == 0 || pct == 40 || pct == 80 {
                let lbl = format!("{}%", pct);
                Self::draw_text(
                    rt,
                    brush,
                    &self.formats.axis_right,
                    &lbl,
                    LogicalRect::new(box_r.x + 2.0, gy - 7.0, 28.0, 14.0),
                    if pct == 80 { theme::TEXT_SECONDARY } else { theme::TEXT_MUTED },
                    1.0,
                );
            }
        }

        // Vertical grid lines & X axis labels
        for temp in [30u32, 50, 70, 90] {
            let gx = temp_to_x(temp as f32);
            Self::set_color(brush, theme::BORDER_GRID, 1.0);
            rt.DrawLine(
                D2D_POINT_2F { x: gx, y: theme::PLOT_Y },
                D2D_POINT_2F { x: gx, y: theme::PLOT_Y + theme::PLOT_H },
                brush,
                1.0,
                None,
            );
            let lbl = format!("{}°", temp);
            Self::draw_text(
                rt,
                brush,
                &self.formats.axis,
                &lbl,
                LogicalRect::new(gx - 16.0, theme::PLOT_Y + theme::PLOT_H + 3.0, 32.0, 15.0),
                theme::TEXT_MUTED,
                1.0,
            );
        }

        // Dashed horizontal 80% EC safety ceiling line + label
        Self::set_color(brush, theme::CEILING_LINE, 1.0);
        rt.DrawLine(
            D2D_POINT_2F { x: theme::PLOT_X, y: ceiling_y },
            D2D_POINT_2F { x: theme::PLOT_X + theme::PLOT_W, y: ceiling_y },
            brush,
            1.2,
            &self.dash_stroke,
        );
        Self::draw_text(
            rt,
            brush,
            &self.formats.axis_right,
            t.fan_safe_cap,
            LogicalRect::new(theme::PLOT_X + theme::PLOT_W - 150.0, theme::PLOT_Y + 3.0, 146.0, 14.0),
            theme::TEXT_SECONDARY,
            1.0,
        );

        let pts = state.fan_curve_points;
        if pts.is_empty() {
            return;
        }

        let line_alpha = if interactive && state.fan_curve_enabled {
            0.95
        } else if interactive {
            0.60
        } else {
            0.38
        };

        // Subtle filled area under curve
        if pts.len() >= 2 {
            if let Ok(area_geom) = self.d2d_factory.CreatePathGeometry() {
                if let Ok(sink) = area_geom.Open() {
                    let base_y = pct_to_y(0.0);
                    let first_x = temp_to_x(pts[0].temp_c as f32);
                    sink.BeginFigure(D2D_POINT_2F { x: first_x, y: base_y }, D2D1_FIGURE_BEGIN_FILLED);
                    for p in pts {
                        sink.AddLine(D2D_POINT_2F {
                            x: temp_to_x(p.temp_c as f32),
                            y: pct_to_y(p.fan_pct as f32),
                        });
                    }
                    sink.AddLine(D2D_POINT_2F {
                        x: temp_to_x(pts[pts.len() - 1].temp_c as f32),
                        y: base_y,
                    });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    let _ = sink.Close();
                    Self::set_color(brush, theme::ACCENT_MONO, line_alpha * 0.08);
                    rt.FillGeometry(&area_geom, brush, None);
                }
            }

            // Crisp polyline connecting the 5 points
            if let Ok(line_geom) = self.d2d_factory.CreatePathGeometry() {
                if let Ok(sink) = line_geom.Open() {
                    sink.BeginFigure(
                        D2D_POINT_2F {
                            x: temp_to_x(pts[0].temp_c as f32),
                            y: pct_to_y(pts[0].fan_pct as f32),
                        },
                        D2D1_FIGURE_BEGIN_HOLLOW,
                    );
                    for p in &pts[1..] {
                        sink.AddLine(D2D_POINT_2F {
                            x: temp_to_x(p.temp_c as f32),
                            y: pct_to_y(p.fan_pct as f32),
                        });
                    }
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    let _ = sink.Close();
                    Self::set_color(brush, theme::ACCENT_MONO, line_alpha);
                    rt.DrawGeometry(&line_geom, brush, 1.75, &self.round_stroke);
                }
            }
        }

        // Crisp draggable point handles
        for (i, p) in pts.iter().enumerate() {
            let cx = temp_to_x(p.temp_c as f32);
            let cy = pct_to_y(p.fan_pct as f32);
            let is_drag = state.dragging_point == Some(i);
            let is_hov = interactive && state.hover == Some(HitTarget::FanCurvePoint(i));
            let r = if is_drag || is_hov { 5.0 } else { 3.8 };

            Self::set_color(brush, theme::BG_GRAPH, 1.0);
            rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: r + 1.0, radiusY: r + 1.0 }, brush);

            if is_drag || is_hov {
                Self::set_color(brush, theme::ACCENT_MONO, 1.0);
                rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: r, radiusY: r }, brush);
            } else {
                Self::set_color(brush, theme::ACCENT_MONO, line_alpha);
                rt.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: r, radiusY: r }, brush, 1.5, None);
            }

            // Live inline tooltip while dragging (or hovering) a handle
            if is_drag || is_hov {
                let tip = format!("{} °C → {} %", p.temp_c, p.fan_pct);
                let tw = 82.0;
                let th = 19.0;
                let tx = (cx - tw * 0.5).clamp(theme::PLOT_X + 2.0, theme::PLOT_X + theme::PLOT_W - tw - 2.0);
                let ty = (cy - th - 9.0).max(theme::PLOT_Y + 2.0);
                let tr = LogicalRect::new(tx, ty, tw, th);
                Self::fill_round_rect(rt, brush, tr, 3.0, theme::BG_ACTIVE_SEG, 0.96);
                Self::stroke_round_rect(rt, brush, tr, 3.0, theme::BORDER_ACTIVE, 1.0, 1.0);
                Self::draw_text(rt, brush, &self.formats.tooltip, &tip, tr, theme::TEXT_PRIMARY, 1.0);
            }
        }
    }

    unsafe fn draw_system_tab(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        state: &RenderState<'_>,
    ) {
        let t = strings(state.lang);
        let hw = state.hardware;

        Self::draw_text(
            rt,
            brush,
            &self.formats.section,
            t.section_system,
            LogicalRect::new(theme::PAD_X, theme::SYS_LABEL_Y, theme::CONTENT_W, 15.0),
            theme::TEXT_MUTED,
            1.0,
        );
        Self::draw_hline(rt, brush, theme::PAD_X, theme::PAD_X + theme::CONTENT_W, theme::SYS_TOP_Y, theme::BORDER_HAIRLINE);

        let bios_str = if hw.bios_date.is_empty() {
            hw.bios_version.clone()
        } else {
            format!("{} · {}", hw.bios_version, hw.bios_date)
        };
        let dgpu_str = hw.gpu_name.as_deref().unwrap_or(t.sys_not_detected);
        let igpu_str = hw.igpu_name.as_deref().unwrap_or(t.sys_not_detected);
        let unit = if state.lang == Lang::Fr { "Go" } else { "GB" };
        let ram_str = format!("{} {}", fmt_dec(hw.ram_total_gb, state.lang), unit);
        let scheme_str = format_scheme_summary(state.power_state, state.lang);

        let rows: [(&str, &str, bool); 9] = [
            (t.sys_model, &hw.model, false),
            (t.sys_board, &hw.board_id, false),
            (t.sys_bios, &bios_str, false),
            (t.sys_cpu, &hw.cpu_name, false),
            (t.sys_dgpu, dgpu_str, hw.gpu_name.is_none()),
            (t.sys_igpu, igpu_str, hw.igpu_name.is_none()),
            (t.sys_ram, &ram_str, false),
            (t.sys_scheme, &scheme_str, false),
            (t.sys_ec, t.sys_ec_value, false),
        ];

        for (i, (k, v, muted)) in rows.iter().enumerate() {
            self.draw_kv_row(rt, brush, i, theme::SYS_TOP_Y, theme::SYS_ROW_H, k, v, *muted);
        }

        let note_rect = LogicalRect::new(theme::PAD_X, theme::SYS_NOTE_Y, theme::CONTENT_W, 40.0);
        Self::draw_text(rt, brush, &self.formats.wrap_muted, t.msg_safety_note, note_rect, theme::TEXT_SECONDARY, 1.0);

        // Version footer + quiet on-demand update checker button
        let meta_rect = LogicalRect::new(theme::PAD_X, theme::SYS_META_Y, 215.0, 18.0);
        Self::draw_text(rt, brush, &self.formats.hint, t.sys_footer, meta_rect, theme::TEXT_MUTED, 1.0);

        let ubtn = update_btn_rect();
        let uhov = state.hover == Some(HitTarget::UpdateBtn);
        let (utext, ucol) = match state.update_state {
            UpdateUiState::Idle => (t.update_check.to_string(), if uhov { theme::TEXT_PRIMARY } else { theme::TEXT_SECONDARY }),
            UpdateUiState::Checking => (t.update_checking.to_string(), theme::TEXT_MUTED),
            UpdateUiState::UpToDate => (t.update_up_to_date.to_string(), theme::TEXT_SECONDARY),
            UpdateUiState::Available { version } => (format!("{} (v{})", t.update_available, version), theme::TEXT_PRIMARY),
            UpdateUiState::Error => (t.update_error.to_string(), theme::TEXT_ERROR),
        };
        Self::fill_round_rect(rt, brush, ubtn, 4.0, if uhov { theme::BG_HOVER } else { theme::BG_SURFACE }, 1.0);
        Self::stroke_round_rect(rt, brush, ubtn, 4.0, if uhov { theme::BORDER_ACTIVE } else { theme::BORDER_SUBTLE }, 1.0, 1.0);
        Self::draw_text(rt, brush, &self.formats.button_small, &utext, ubtn, ucol, 1.0);
    }

    unsafe fn draw_kv_row(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        index: usize,
        top_y: f32,
        row_h: f32,
        label: &str,
        value: &str,
        value_muted: bool,
    ) {
        let y = top_y + index as f32 * row_h;
        let label_w = 104.0;
        let lbl_rect = LogicalRect::new(theme::PAD_X, y, label_w, row_h);
        let val_rect = LogicalRect::new(
            theme::PAD_X + label_w + 8.0,
            y,
            theme::CONTENT_W - label_w - 8.0,
            row_h,
        );
        Self::draw_text(rt, brush, &self.formats.row_label, label, lbl_rect, theme::TEXT_SECONDARY, 1.0);
        let (fmt, color) = if value_muted {
            (&self.formats.row_value_muted, theme::TEXT_MUTED)
        } else {
            (&self.formats.row_value, theme::TEXT_PRIMARY)
        };
        Self::draw_text(rt, brush, fmt, value, val_rect, color, 1.0);
        Self::draw_hline(rt, brush, theme::PAD_X, theme::PAD_X + theme::CONTENT_W, y + row_h, theme::BORDER_HAIRLINE);
    }

    unsafe fn draw_checkbox_row(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        row: LogicalRect,
        label: &str,
        checked: bool,
        hovered: bool,
        enabled: bool,
    ) {
        let box_sz = 13.5;
        let bx = LogicalRect::new(row.x + 1.0, row.y + (row.h - box_sz) * 0.5, box_sz, box_sz);
        let alpha = if enabled { 1.0 } else { 0.42 };

        if checked && enabled {
            Self::fill_round_rect(rt, brush, bx, 3.0, theme::ACCENT_MONO, alpha);
            if let Ok(geom) = self.d2d_factory.CreatePathGeometry() {
                if let Ok(sink) = geom.Open() {
                    sink.BeginFigure(D2D_POINT_2F { x: bx.x + 3.1, y: bx.y + 6.9 }, D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddLine(D2D_POINT_2F { x: bx.x + 5.7, y: bx.y + 9.6 });
                    sink.AddLine(D2D_POINT_2F { x: bx.x + 10.5, y: bx.y + 4.1 });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    let _ = sink.Close();
                    Self::set_color(brush, theme::CHECK_MARK_FG, 1.0);
                    rt.DrawGeometry(&geom, brush, 1.75, &self.round_stroke);
                }
            }
        } else {
            Self::fill_round_rect(rt, brush, bx, 3.0, if hovered { theme::BG_HOVER } else { theme::BG_SURFACE }, alpha);
            Self::stroke_round_rect(rt, brush, bx, 3.0, if hovered { 0x6A6A76 } else { theme::BORDER_CHECKBOX }, alpha, 1.0);
        }

        let lbl_rect = LogicalRect::new(bx.right() + 9.0, row.y, row.w - box_sz - 12.0, row.h);
        let fg = if !enabled {
            theme::TEXT_MUTED
        } else if hovered || checked {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SECONDARY
        };
        Self::draw_text(rt, brush, &self.formats.option, label, lbl_rect, fg, alpha);
    }

    unsafe fn draw_footer(&self, rt: &ID2D1HwndRenderTarget, brush: &ID2D1SolidColorBrush, state: &RenderState<'_>) {
        let t = strings(state.lang);

        Self::draw_hline(rt, brush, 0.0, theme::WIN_WIDTH, theme::FOOTER_DIVIDER_Y, theme::BORDER_HAIRLINE);

        let fr_rect = lang_fr_rect();
        let en_rect = lang_en_rect();
        let fr_col = if state.lang == Lang::Fr {
            theme::TEXT_PRIMARY
        } else if state.hover == Some(HitTarget::LangFr) {
            0xC8C8D0
        } else {
            theme::TEXT_MUTED
        };
        let en_col = if state.lang == Lang::En {
            theme::TEXT_PRIMARY
        } else if state.hover == Some(HitTarget::LangEn) {
            0xC8C8D0
        } else {
            theme::TEXT_MUTED
        };
        Self::draw_text(rt, brush, &self.formats.footer_lang, "FR", fr_rect, fr_col, 1.0);
        Self::draw_text(
            rt,
            brush,
            &self.formats.footer_meta,
            "|",
            LogicalRect::new(fr_rect.right(), theme::FOOTER_Y + 10.0, 8.0, 26.0),
            theme::BORDER_CHECKBOX,
            1.0,
        );
        Self::draw_text(rt, brush, &self.formats.footer_lang, "EN", en_rect, en_col, 1.0);

        if state.global_hotkey {
            let meta = LogicalRect::new(en_rect.right() + 12.0, theme::FOOTER_Y + 10.0, 200.0, 26.0);
            Self::draw_text(rt, brush, &self.formats.footer_meta, "Ctrl+Alt+V", meta, theme::TEXT_MUTED, 1.0);
        }

        let btn = hide_button_rect();
        let hovered = state.hover == Some(HitTarget::HideButton);
        let pressed = state.pressed == Some(HitTarget::HideButton);
        let (bg, border) = if pressed {
            (theme::BG_PRESS, theme::BORDER_ACTIVE)
        } else if hovered {
            (theme::BG_HOVER, theme::BORDER_ACTIVE)
        } else {
            (theme::BG_SURFACE, theme::BORDER_SUBTLE)
        };
        Self::fill_round_rect(rt, brush, btn, 5.0, bg, 1.0);
        Self::stroke_round_rect(rt, brush, btn, 5.0, border, 1.0, 1.0);
        let btn_fg = if hovered { theme::TEXT_PRIMARY } else { 0xD8D8DE };
        Self::draw_text(rt, brush, &self.formats.button, t.btn_hide_tray, btn, btn_fg, 1.0);
    }
}

fn shorten_model_name(model: &str) -> String {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .replace("by HP Gaming Laptop ", "")
        .replace("Gaming Laptop ", "")
        .replace("Laptop ", "")
}

fn format_scheme_summary(ps: &PowerState, lang: Lang) -> String {
    let guid = ps.active_scheme_guid.to_ascii_lowercase();
    let name = if guid.starts_with("381b4222") {
        if lang == Lang::Fr { "Utilisation normale" } else { "Balanced" }
    } else if guid.starts_with("8c5e7fda") {
        if lang == Lang::Fr { "Haute performance" } else { "High performance" }
    } else if guid.len() >= 8 {
        &ps.active_scheme_guid[..8]
    } else {
        "?"
    };
    let boost = match (ps.ac_boost_mode, lang) {
        (0, Lang::Fr) => "boost coupé",
        (0, Lang::En) => "boost off",
        (1, _) => "boost on",
        (2, Lang::Fr) => "agressif",
        (2, Lang::En) => "aggressive",
        (3, Lang::Fr) => "efficace",
        (3, Lang::En) => "efficient",
        (4, _) => "eff. agr.",
        _ => "auto",
    };
    let pct_suffix = if lang == Lang::Fr { " %" } else { "%" };
    format!("{} · {}{} · {}", name, ps.ac_max_cpu_pct, pct_suffix, boost)
}

fn fmt_dec(v: f32, lang: Lang) -> String {
    let s = format!("{:.1}", v);
    if lang == Lang::Fr {
        s.replace('.', ",")
    } else {
        s
    }
}

fn fmt_int(v: u32, lang: Lang) -> String {
    let s = v.to_string();
    let sep = if lang == Lang::Fr { ' ' } else { ',' };
    let mut out = String::with_capacity(s.len() + 2);
    for (idx, ch) in s.chars().enumerate() {
        let remaining = s.len() - idx;
        if idx > 0 && remaining % 3 == 0 {
            out.push(sep);
        }
        out.push(ch);
    }
    out
}
