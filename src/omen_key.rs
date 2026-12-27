use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT,
    LLKHF_EXTENDED, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OmenKeyAction {
    Disabled,
    #[default]
    ToggleWindow,
    CycleMode,
    ToggleRefresh,
}

impl OmenKeyAction {
    pub const fn all() -> [Self; 4] {
        [
            Self::Disabled,
            Self::ToggleWindow,
            Self::CycleMode,
            Self::ToggleRefresh,
        ]
    }

    pub const fn as_id(self) -> &'static str {
        match self {
            Self::Disabled => "off",
            Self::ToggleWindow => "toggle",
            Self::CycleMode => "mode",
            Self::ToggleRefresh => "hz",
        }
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "disabled" | "none" | "0" => Some(Self::Disabled),
            "toggle" | "toggle_window" | "app" | "window" => Some(Self::ToggleWindow),
            "mode" | "cycle" | "cycle_mode" => Some(Self::CycleMode),
            "hz" | "refresh" | "toggle_refresh" => Some(Self::ToggleRefresh),
            _ => None,
        }
    }
}

static HOOK_HANDLE: AtomicIsize = AtomicIsize::new(0);
static TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static TARGET_MSG: AtomicU32 = AtomicU32::new(0);

/// Pure matcher for HP OMEN / Victus dedicated key scancodes.
/// Never intercepts regular typing keys or `Ctrl+Break` / non-extended `Pause`.
pub fn is_omen_scancode(vk: u32, scan: u32, extended: bool) -> bool {
    // Extended scan codes reported across HP Victus / OMEN keyboards:
    // - 0x46 (E0 46): dedicated OMEN / Victus key (excluding Ctrl+Break)
    // - 0x5E (E0 5E): alternate HP launch scan code
    // - 0x72 (E0 72): alternate HP gaming key scan code
    // - 0xA1 (E0 A1): HP OMEN key on newer Victus 16 firmware
    if extended && matches!(scan, 0x46 | 0x5E | 0x72 | 0xA1) && vk != 0x03 {
        return true;
    }
    // Some BIOS revisions map the OMEN key to VK_LAUNCH_APP2 (0xB7) with extended flag.
    extended && vk == 0xB7
}

unsafe extern "system" fn ll_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 && (wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN) {
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let extended = (info.flags.0 & LLKHF_EXTENDED.0) != 0;
        let ctrl_down = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
        if !ctrl_down && is_omen_scancode(info.vkCode, info.scanCode, extended) {
            let hwnd = TARGET_HWND.load(Ordering::Relaxed);
            let msg = TARGET_MSG.load(Ordering::Relaxed);
            if hwnd != 0 && msg != 0 {
                let _ = PostMessageW(HWND(hwnd as *mut _), msg, WPARAM(0), LPARAM(0));
            }
            // Swallow the OMEN key event so Windows doesn't beep or launch dead HP handlers.
            return LRESULT(1);
        }
    }
    let h = HOOK_HANDLE.load(Ordering::Relaxed);
    CallNextHookEx(HHOOK(h as *mut _), code, wparam, lparam)
}

/// Installs the low-level keyboard hook on the caller's GUI thread (zero extra threads,
/// zero polling). Safe to call repeatedly; replaces target HWND/message if already installed.
pub fn install_hook(hwnd: isize, msg_id: u32) -> Result<(), String> {
    TARGET_HWND.store(hwnd, Ordering::Relaxed);
    TARGET_MSG.store(msg_id, Ordering::Relaxed);
    if HOOK_HANDLE.load(Ordering::Relaxed) != 0 {
        return Ok(());
    }
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) }
        .map_err(|e| format!("SetWindowsHookExW failed: {e}"))?;
    HOOK_HANDLE.store(hook.0 as isize, Ordering::Relaxed);
    Ok(())
}

/// Removes the low-level keyboard hook cleanly (idempotent).
pub fn uninstall_hook() {
    let prev = HOOK_HANDLE.swap(0, Ordering::Relaxed);
    TARGET_HWND.store(0, Ordering::Relaxed);
    TARGET_MSG.store(0, Ordering::Relaxed);
    if prev != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(prev as *mut _));
        }
    }
}

pub fn is_hook_installed() -> bool {
    HOOK_HANDLE.load(Ordering::Relaxed) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scancode_matcher_accepts_hp_omen_keys_only() {
        assert!(is_omen_scancode(0x00, 0x46, true));
        assert!(is_omen_scancode(0x00, 0x5E, true));
        assert!(is_omen_scancode(0x00, 0x72, true));
        assert!(is_omen_scancode(0x00, 0xA1, true));
        assert!(is_omen_scancode(0xB7, 0x21, true));

        // Ordinary keys / non-extended ScrollLock / Ctrl+Break must NOT match.
        assert!(!is_omen_scancode(0x41, 0x1E, false)); // 'A'
        assert!(!is_omen_scancode(0x91, 0x46, false)); // ScrollLock
        assert!(!is_omen_scancode(0x03, 0x46, true)); // VK_CANCEL / Ctrl+Break
        assert!(!is_omen_scancode(0xB7, 0x21, false));
    }

    #[test]
    fn action_parsing_round_trips() {
        assert_eq!(OmenKeyAction::from_str_loose("off"), Some(OmenKeyAction::Disabled));
        assert_eq!(
            OmenKeyAction::from_str_loose("toggle"),
            Some(OmenKeyAction::ToggleWindow)
        );
        assert_eq!(OmenKeyAction::from_str_loose("mode"), Some(OmenKeyAction::CycleMode));
        assert_eq!(OmenKeyAction::from_str_loose("hz"), Some(OmenKeyAction::ToggleRefresh));
        assert_eq!(OmenKeyAction::from_str_loose("bad"), None);
    }
}
