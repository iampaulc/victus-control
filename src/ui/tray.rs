use crate::i18n::{strings, Lang};
use crate::power::mode_label;
use crate::PowerMode;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    SetForegroundWindow, TrackPopupMenu, HICON, ICONINFO, MF_CHECKED, MF_DEFAULT, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON,
};

pub const WM_TRAY_ICON: u32 = 0x8001; // WM_APP + 1
const TRAY_UID: u32 = 1;

pub const MENU_MODE_SILENCE: usize = 1001;
pub const MENU_MODE_BALANCED: usize = 1002;
pub const MENU_MODE_PERF: usize = 1003;
pub const MENU_REFRESH_BASE: usize = 2000;
pub const MENU_OPEN: usize = 1010;
pub const MENU_QUIT: usize = 1011;

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Generates a sober, monochrome 32x32 ARGB rounded-square icon with a crisp geometric "V".
/// Zero loud colors or neon glow — native dark hardware utility style.
pub fn create_monochrome_icon() -> HICON {
    const SIZE: i32 = 32;

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    unsafe {
        let mut bits: *mut c_void = null_mut();
        let color_bmp: HBITMAP =
            match CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !b.is_invalid() && !bits.is_null() => b,
                _ => return HICON::default(),
            };

        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (SIZE * SIZE) as usize);
        let center = (SIZE as f32 - 1.0) * 0.5;
        let half = 14.0_f32;
        let corner = 5.5_f32;

        let sdf_rrect = |px: f32, py: f32, hx: f32, hy: f32, r: f32| -> f32 {
            let dx = (px - center).abs() - (hx - r);
            let dy = (py - center).abs() - (hy - r);
            let out = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
            let inside = dx.max(dy).min(0.0);
            out + inside - r
        };

        let sdf_seg = |px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32| -> f32 {
            let pax = px - ax;
            let pay = py - ay;
            let bax = bx - ax;
            let bay = by - ay;
            let denom = bax * bax + bay * bay;
            let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
            let dx = pax - bax * h;
            let dy = pay - bay * h;
            (dx * dx + dy * dy).sqrt()
        };

        for y in 0..SIZE {
            for x in 0..SIZE {
                let px = x as f32;
                let py = y as f32;
                let d_box = sdf_rrect(px, py, half, half, corner);

                let box_alpha = (0.5 - d_box).clamp(0.0, 1.0);
                if box_alpha <= 0.0 {
                    pixels[(y * SIZE + x) as usize] = 0;
                    continue;
                }

                // Matte graphite base (#18181B) with crisp subtle hairline border (#3B3B45)
                let mut r = 24.0_f32;
                let mut g = 24.0_f32;
                let mut b = 27.0_f32;

                let edge = (1.0 - ((d_box + 1.0).abs() - 0.35).max(0.0) * 1.4).clamp(0.0, 1.0);
                let edge_mix = edge * 0.65;
                r = r * (1.0 - edge_mix) + 74.0 * edge_mix;
                g = g * (1.0 - edge_mix) + 74.0 * edge_mix;
                b = b * (1.0 - edge_mix) + 86.0 * edge_mix;

                // Crisp monochrome geometric "V" (#F2F2F4)
                let d_left = sdf_seg(px, py, 9.0, 9.8, 15.5, 22.4);
                let d_right = sdf_seg(px, py, 22.0, 9.8, 15.5, 22.4);
                let d_v = d_left.min(d_right);
                let v_alpha = (2.1 - d_v).clamp(0.0, 1.0);

                r = r * (1.0 - v_alpha) + 242.0 * v_alpha;
                g = g * (1.0 - v_alpha) + 242.0 * v_alpha;
                b = b * (1.0 - v_alpha) + 244.0 * v_alpha;

                // Premultiplied alpha
                let a_u8 = (box_alpha * 255.0).round().clamp(0.0, 255.0) as u32;
                let r_u8 = (r * box_alpha).round().clamp(0.0, 255.0) as u32;
                let g_u8 = (g * box_alpha).round().clamp(0.0, 255.0) as u32;
                let b_u8 = (b * box_alpha).round().clamp(0.0, 255.0) as u32;
                pixels[(y * SIZE + x) as usize] = (a_u8 << 24) | (r_u8 << 16) | (g_u8 << 8) | b_u8;
            }
        }

        let mask_bmp = CreateBitmap(SIZE, SIZE, 1, 1, None);
        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&icon_info).unwrap_or_default();
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
        icon
    }
}

pub struct TrayIcon {
    hwnd: HWND,
    icon: HICON,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, mode: PowerMode, lang: Lang) -> Self {
        let icon = create_monochrome_icon();
        let mut tray = Self {
            hwnd,
            icon,
            added: false,
        };
        tray.add(mode, lang);
        tray
    }

    pub fn icon(&self) -> HICON {
        self.icon
    }

    fn build_nid(&self, mode: PowerMode, lang: Lang) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: self.icon,
            ..Default::default()
        };
        let tip = format!("VictusControl — {}", mode_label(mode, lang));
        let wide: Vec<u16> = tip.encode_utf16().take(nid.szTip.len() - 1).collect();
        nid.szTip[..wide.len()].copy_from_slice(&wide);
        nid
    }

    pub fn add(&mut self, mode: PowerMode, lang: Lang) {
        let nid = self.build_nid(mode, lang);
        unsafe {
            self.added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
        }
    }

    pub fn update_tooltip(&mut self, mode: PowerMode, lang: Lang) {
        let nid = self.build_nid(mode, lang);
        unsafe {
            if self.added {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
            } else {
                self.added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
            }
        }
    }

    pub fn re_add(&mut self, mode: PowerMode, lang: Lang) {
        self.added = false;
        self.add(mode, lang);
    }

    pub fn remove(&mut self) {
        if self.added {
            let nid = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_UID,
                ..Default::default()
            };
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.added = false;
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
        unsafe {
            if !self.icon.is_invalid() {
                let _ = DestroyIcon(self.icon);
                self.icon = HICON::default();
            }
        }
    }
}

/// Shows the native dark context menu at the cursor position and returns the chosen command ID.
pub fn show_context_menu(
    hwnd: HWND,
    current_mode: PowerMode,
    supported_hz: &[u32],
    current_hz: Option<u32>,
    lang: Lang,
) -> usize {
    let t = strings(lang);
    unsafe {
        let menu = match CreatePopupMenu() {
            Ok(m) => m,
            Err(_) => return 0,
        };

        let items = [
            (MENU_MODE_SILENCE, PowerMode::Silence),
            (MENU_MODE_BALANCED, PowerMode::Balanced),
            (MENU_MODE_PERF, PowerMode::PerfMax),
        ];

        for (id, mode) in items {
            let flag = if mode == current_mode {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING | MF_UNCHECKED
            };
            let label = to_wide(mode_label(mode, lang));
            let _ = AppendMenuW(menu, flag, id, PCWSTR(label.as_ptr()));
        }

        if supported_hz.len() >= 2 {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            for (idx, hz) in supported_hz.iter().copied().enumerate() {
                let flag = if current_hz == Some(hz) {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING | MF_UNCHECKED
                };
                let label = to_wide(&format!("{} Hz", hz));
                let _ = AppendMenuW(menu, flag, MENU_REFRESH_BASE + idx, PCWSTR(label.as_ptr()));
            }
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let open_label = to_wide(t.tray_open);
        let _ = AppendMenuW(menu, MF_STRING | MF_DEFAULT, MENU_OPEN, PCWSTR(open_label.as_ptr()));

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let quit_label = to_wide(t.tray_quit);
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, PCWSTR(quit_label.as_ptr()));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        cmd.0 as usize
    }
}
