use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LCONTROL, VK_RCONTROL};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT,
    LLKHF_EXTENDED, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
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
static HP_GATE: AtomicBool = AtomicBool::new(true);
static LCTRL_DOWN: AtomicBool = AtomicBool::new(false);
static RCTRL_DOWN: AtomicBool = AtomicBool::new(false);
static OMEN_KEY_DOWN: AtomicBool = AtomicBool::new(false);

/// Gates OMEN key interception to HP laptops only so non-HP keyboards are never affected.
pub fn set_hp_gate(is_hp: bool) {
    HP_GATE.store(is_hp, Ordering::Relaxed);
}

/// Pure matcher for the dedicated HP OMEN / Victus key scancode (`E0 46`).
/// Avoids false-positive collisions with Calculator (`0xB7`), ACPI Power (`E0 5E`),
/// Down Arrow (`E0 72`), Calculator break (`E0 A1`), ScrollLock (non-extended `0x46`),
/// and `Ctrl+Break` (`vk == 0x03`).
pub fn is_omen_scancode(vk: u32, scan: u32, extended: bool) -> bool {
    extended && scan == 0x46 && vk != 0x03
}

unsafe extern "system" fn ll_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let msg_type = wparam.0 as u32;
        let is_down = msg_type == WM_KEYDOWN || msg_type == WM_SYSKEYDOWN;
        let is_up = msg_type == WM_KEYUP || msg_type == WM_SYSKEYUP;

        // Track Ctrl state inside the hook queue rather than calling GetAsyncKeyState.
        if info.vkCode == VK_LCONTROL.0 as u32 {
            if is_down {
                LCTRL_DOWN.store(true, Ordering::Relaxed);
            } else if is_up {
                LCTRL_DOWN.store(false, Ordering::Relaxed);
            }
        } else if info.vkCode == VK_RCONTROL.0 as u32 {
            if is_down {
                RCTRL_DOWN.store(true, Ordering::Relaxed);
            } else if is_up {
                RCTRL_DOWN.store(false, Ordering::Relaxed);
            }
        }

        let extended = (info.flags.0 & LLKHF_EXTENDED.0) != 0;
        let ctrl_down =
            LCTRL_DOWN.load(Ordering::Relaxed) || RCTRL_DOWN.load(Ordering::Relaxed);

        if HP_GATE.load(Ordering::Relaxed) && is_omen_scancode(info.vkCode, info.scanCode, extended)
        {
            if is_down && !ctrl_down {
                // Suppress auto-repeat spam while held down.
                if !OMEN_KEY_DOWN.swap(true, Ordering::Relaxed) {
                    let hwnd = TARGET_HWND.load(Ordering::Relaxed);
                    let msg = TARGET_MSG.load(Ordering::Relaxed);
                    if hwnd != 0 && msg != 0 {
                        let _ = PostMessageW(HWND(hwnd as *mut _), msg, WPARAM(0), LPARAM(0));
                    }
                }
                return LRESULT(1);
            } else if is_up && OMEN_KEY_DOWN.swap(false, Ordering::Relaxed) {
                // Swallow the matching key-up event so no orphan release reaches the active app.
                return LRESULT(1);
            }
        }
    }
    let h = HOOK_HANDLE.load(Ordering::Relaxed);
    CallNextHookEx(HHOOK(h as *mut _), code, wparam, lparam)
}

/// Installs (or cleanly reinstalls) the low-level keyboard hook on the caller's GUI thread.
/// Reinstalling ensures recovery if Windows silently detached a timed-out hook.
pub fn install_hook(hwnd: isize, msg_id: u32) -> Result<(), String> {
    if !HP_GATE.load(Ordering::Relaxed) {
        uninstall_hook();
        return Ok(());
    }
    let prev = HOOK_HANDLE.swap(0, Ordering::Relaxed);
    if prev != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(prev as *mut _));
        }
    }
    OMEN_KEY_DOWN.store(false, Ordering::Relaxed);
    LCTRL_DOWN.store(false, Ordering::Relaxed);
    RCTRL_DOWN.store(false, Ordering::Relaxed);
    TARGET_HWND.store(hwnd, Ordering::Relaxed);
    TARGET_MSG.store(msg_id, Ordering::Relaxed);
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
    OMEN_KEY_DOWN.store(false, Ordering::Relaxed);
    LCTRL_DOWN.store(false, Ordering::Relaxed);
    RCTRL_DOWN.store(false, Ordering::Relaxed);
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
    fn scancode_matcher_avoids_common_key_collisions() {
        assert!(is_omen_scancode(0x00, 0x46, true));
        assert!(is_omen_scancode(0xFF, 0x46, true));

        // Must NOT match regular keys, ScrollLock, Ctrl+Break, Calculator, ACPI Power, or Arrows.
        assert!(!is_omen_scancode(0x41, 0x1E, false)); // 'A'
        assert!(!is_omen_scancode(0x91, 0x46, false)); // ScrollLock
        assert!(!is_omen_scancode(0x03, 0x46, true)); // VK_CANCEL / Ctrl+Break
        assert!(!is_omen_scancode(0x00, 0x5E, true)); // ACPI System Power
        assert!(!is_omen_scancode(0x00, 0x72, true)); // Set 2 Down Arrow
        assert!(!is_omen_scancode(0x00, 0xA1, true)); // Calculator break
        assert!(!is_omen_scancode(0xB7, 0x21, true)); // VK_LAUNCH_APP2 / Calculator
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
