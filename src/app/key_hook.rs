//! Windows: a low-level keyboard hook so me-voice's shortcuts win over the app in front.
//!
//! Some apps take keys before Windows turns them into a global hotkey: with T3 Code
//! (Nightly) in front, F5 and F6 never reach `RegisterHotKey`. A keyboard hook installed
//! after theirs runs before it, so this one catches our shortcuts first, swallows them
//! and reports them like a hotkey. `RegisterHotKey` stays as the fallback.
//!
//! The hook runs on its own thread: Windows waits for every key press on it, so it must
//! never sit behind the app's main loop.

use std::sync::{Mutex, OnceLock};

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage, HC_ACTION, KBDLLHOOKSTRUCT, MSG,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

/// The shortcuts the hook catches: (virtual key, modifiers, hotkey id).
static SHORTCUTS: Mutex<Vec<(u32, Modifiers, u32)>> = Mutex::new(Vec::new());
/// Keys the hook swallowed on the way down, so their release is swallowed and reported too.
static DOWN: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());
static SEND: OnceLock<Box<dyn Fn(GlobalHotKeyEvent) + Send + Sync>> = OnceLock::new();

/// Starts the hook thread; `send` gets the shortcut presses and releases it catches.
pub fn start(send: impl Fn(GlobalHotKeyEvent) + Send + Sync + 'static) {
    if SEND.set(Box::new(send)).is_err() {
        return;
    }
    std::thread::spawn(|| unsafe {
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), std::ptr::null_mut(), 0);
        if hook.is_null() {
            crate::app::log::write(&format!("keyboard hook not installed: {}", std::io::Error::last_os_error()));
            return;
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

/// The shortcuts to catch from now on; an empty list stops catching. Keys without a
/// virtual key below (media keys and the like) are left to `RegisterHotKey`.
pub fn set(hotkeys: &[HotKey]) {
    let list = hotkeys.iter().filter_map(|hk| Some((key_vk(hk.key)?, normalized(hk.mods), hk.id()))).collect();
    *SHORTCUTS.lock().unwrap() = list;
}

/// The virtual key `RegisterHotKey` gets for a key: the same table as global-hotkey's
/// `key_to_vk` (Windows), without the browser, media and launch keys.
fn key_vk(key: Code) -> Option<u32> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    use Code::*;
    let vk = match key {
        KeyA => VK_A, KeyB => VK_B, KeyC => VK_C, KeyD => VK_D, KeyE => VK_E, KeyF => VK_F, KeyG => VK_G,
        KeyH => VK_H, KeyI => VK_I, KeyJ => VK_J, KeyK => VK_K, KeyL => VK_L, KeyM => VK_M, KeyN => VK_N,
        KeyO => VK_O, KeyP => VK_P, KeyQ => VK_Q, KeyR => VK_R, KeyS => VK_S, KeyT => VK_T, KeyU => VK_U,
        KeyV => VK_V, KeyW => VK_W, KeyX => VK_X, KeyY => VK_Y, KeyZ => VK_Z,
        Digit0 => VK_0, Digit1 => VK_1, Digit2 => VK_2, Digit3 => VK_3, Digit4 => VK_4,
        Digit5 => VK_5, Digit6 => VK_6, Digit7 => VK_7, Digit8 => VK_8, Digit9 => VK_9,
        Equal => VK_OEM_PLUS, Comma => VK_OEM_COMMA, Minus => VK_OEM_MINUS, Period => VK_OEM_PERIOD,
        Semicolon => VK_OEM_1, Slash => VK_OEM_2, Backquote => VK_OEM_3, BracketLeft => VK_OEM_4,
        Backslash => VK_OEM_5, BracketRight => VK_OEM_6, Quote => VK_OEM_7,
        IntlBackslash | IntlRo => VK_OEM_102, IntlYen => VK_OEM_5,
        Backspace => VK_BACK, Tab => VK_TAB, Space => VK_SPACE, Enter | NumpadEnter => VK_RETURN,
        CapsLock => VK_CAPITAL, ContextMenu => VK_APPS, Escape => VK_ESCAPE,
        PageUp => VK_PRIOR, PageDown => VK_NEXT, End => VK_END, Home => VK_HOME,
        ArrowLeft => VK_LEFT, ArrowUp => VK_UP, ArrowRight => VK_RIGHT, ArrowDown => VK_DOWN,
        PrintScreen => VK_SNAPSHOT, Insert => VK_INSERT, Delete => VK_DELETE, Pause => VK_PAUSE,
        F1 => VK_F1, F2 => VK_F2, F3 => VK_F3, F4 => VK_F4, F5 => VK_F5, F6 => VK_F6,
        F7 => VK_F7, F8 => VK_F8, F9 => VK_F9, F10 => VK_F10, F11 => VK_F11, F12 => VK_F12,
        F13 => VK_F13, F14 => VK_F14, F15 => VK_F15, F16 => VK_F16, F17 => VK_F17, F18 => VK_F18,
        F19 => VK_F19, F20 => VK_F20, F21 => VK_F21, F22 => VK_F22, F23 => VK_F23, F24 => VK_F24,
        Numpad0 => VK_NUMPAD0, Numpad1 => VK_NUMPAD1, Numpad2 => VK_NUMPAD2, Numpad3 => VK_NUMPAD3,
        Numpad4 => VK_NUMPAD4, Numpad5 => VK_NUMPAD5, Numpad6 => VK_NUMPAD6, Numpad7 => VK_NUMPAD7,
        Numpad8 => VK_NUMPAD8, Numpad9 => VK_NUMPAD9, NumpadAdd => VK_ADD, NumpadDecimal => VK_DECIMAL,
        NumpadDivide => VK_DIVIDE, NumpadMultiply => VK_MULTIPLY, NumpadSubtract => VK_SUBTRACT,
        _ => return None,
    };
    Some(vk as u32)
}

/// Only the modifiers a shortcut can have, with Super counted as Meta (as `HotKey::new` does).
#[allow(deprecated)]
fn normalized(mods: Modifiers) -> Modifiers {
    let mut m = mods & (Modifiers::SHIFT | Modifiers::CONTROL | Modifiers::ALT | Modifiers::META | Modifiers::SUPER);
    if m.contains(Modifiers::SUPER) {
        m.remove(Modifiers::SUPER);
        m.insert(Modifiers::META);
    }
    m
}

/// The modifiers held right now.
fn held_modifiers() -> Modifiers {
    let down = |vk: u16| unsafe { GetAsyncKeyState(vk as i32) } < 0;
    let mut mods = Modifiers::empty();
    if down(VK_SHIFT) {
        mods |= Modifiers::SHIFT;
    }
    if down(VK_CONTROL) {
        mods |= Modifiers::CONTROL;
    }
    if down(VK_MENU) {
        mods |= Modifiers::ALT;
    }
    if down(VK_LWIN) || down(VK_RWIN) {
        mods |= Modifiers::META;
    }
    mods
}

/// What the hook does with a key: `Some` when it is ours and must be swallowed.
/// `was_down`: the key was already held before this event (Windows auto-repeat).
fn handle(vk: u32, is_down: bool, was_down: bool, mods: Modifiers) -> Option<Option<GlobalHotKeyEvent>> {
    let mut down = DOWN.lock().unwrap();
    let held = down.iter().position(|&(v, _)| v == vk);
    if !is_down {
        let (_, id) = down.remove(held?);
        return Some(Some(GlobalHotKeyEvent { id, state: HotKeyState::Released }));
    }
    if let Some(i) = held {
        if was_down {
            return Some(None); // auto-repeat while held: swallow, report nothing
        }
        // The release never reached the hook (e.g. let go on the lock screen): a new press.
        down.remove(i);
    }
    let &(_, _, id) = SHORTCUTS.lock().unwrap().iter().find(|&&(v, m, _)| v == vk && m == mods)?;
    down.push((vk, id));
    Some(Some(GlobalHotKeyEvent { id, state: HotKeyState::Pressed }))
}

unsafe extern "system" fn hook_proc(code: i32, wparam: usize, lparam: isize) -> isize {
    if code == HC_ACTION as i32 {
        let message = wparam as u32;
        let is_down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
        if is_down || message == WM_KEYUP || message == WM_SYSKEYUP {
            let vk = unsafe { (*(lparam as *const KBDLLHOOKSTRUCT)).vkCode };
            // The hook runs before Windows updates the key state, so this is the state before.
            let was_down = unsafe { GetAsyncKeyState(vk as i32) } < 0;
            if let Some(event) = handle(vk, is_down, was_down, held_modifiers()) {
                if let (Some(event), Some(send)) = (event, SEND.get()) {
                    send(event);
                }
                return 1;
            }
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catches_registered_f_keys_with_exact_modifiers() {
        let f5: HotKey = "F5".parse().unwrap();
        let shift_f6: HotKey = "Shift+F6".parse().unwrap();
        let alt_1: HotKey = "Alt+Digit1".parse().unwrap();
        let mute: HotKey = HotKey::new(None, Code::AudioVolumeMute);
        set(&[f5, shift_f6, alt_1, mute]);
        assert_eq!(SHORTCUTS.lock().unwrap().len(), 3, "keys without a virtual key are left to RegisterHotKey");

        // Alt+1 is caught, plain 1 is passed on.
        assert!(handle(0x31, true, false, Modifiers::empty()).is_none());
        assert_eq!(handle(0x31, true, false, Modifiers::ALT).unwrap().unwrap().id, alt_1.id());
        assert!(handle(0x31, false, true, Modifiers::ALT).unwrap().is_some());

        // F5 without modifiers: pressed, auto-repeat swallowed, released.
        let pressed = handle(0x74, true, false, Modifiers::empty()).unwrap().unwrap();
        assert_eq!((pressed.id, pressed.state), (f5.id(), HotKeyState::Pressed));
        assert!(handle(0x74, true, true, Modifiers::empty()).unwrap().is_none());
        let released = handle(0x74, false, true, Modifiers::empty()).unwrap().unwrap();
        assert_eq!((released.id, released.state), (f5.id(), HotKeyState::Released));

        // A release the hook never saw doesn't kill the shortcut: the next press counts.
        handle(0x74, true, false, Modifiers::empty()).unwrap().unwrap();
        let again = handle(0x74, true, false, Modifiers::empty()).unwrap().unwrap();
        assert_eq!(again.state, HotKeyState::Pressed);
        handle(0x74, false, true, Modifiers::empty()).unwrap().unwrap();

        // Ctrl+F5 is not a shortcut: passed on, and so is its release.
        assert!(handle(0x74, true, false, Modifiers::CONTROL).is_none());
        assert!(handle(0x74, false, true, Modifiers::empty()).is_none());

        // Shift+F6 still releases when Shift is let go first.
        assert_eq!(handle(0x75, true, false, Modifiers::SHIFT).unwrap().unwrap().id, shift_f6.id());
        assert_eq!(handle(0x75, false, true, Modifiers::empty()).unwrap().unwrap().state, HotKeyState::Released);

        // Plain F6 is not registered.
        assert!(handle(0x75, true, false, Modifiers::empty()).is_none());

        set(&[]);
        assert!(handle(0x74, true, false, Modifiers::empty()).is_none());
    }
}
