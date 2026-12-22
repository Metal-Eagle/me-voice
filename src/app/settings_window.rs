//! Opens the settings window, or brings it to the front, on the screen where you clicked.
//!
//! The window is a separate short-lived process, so it costs nothing once closed. Everything
//! here runs on its own thread: the tray and the shortcuts never wait for it.

use std::process::{Child, Command as Process};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use anyhow::{anyhow, Result};

use crate::app::ipc::{self, Command};
use crate::app::log;

/// Set while a click is being handled; more clicks until then ask for the same window.
static OPENING: AtomicBool = AtomicBool::new(false);
/// The settings process started last.
static CHILD: Mutex<Option<Child>> = Mutex::new(None);

pub fn open() {
    if OPENING.swap(true, Ordering::AcqRel) {
        log::write("settings: already opening");
        return;
    }
    let at = screen::cursor();
    std::thread::spawn(move || {
        if let Err(e) = bring_up(at) {
            log::write(&format!("settings: could not open: {e:#}"));
            super::notify("Could not open settings", &format!("{e:#}"));
        }
        OPENING.store(false, Ordering::Release);
    });
}

fn start(at: Option<(i32, i32)>) -> Result<Child> {
    let mut cmd = Process::new(std::env::current_exe()?);
    cmd.arg("settings");
    if let Some((x, y)) = at {
        cmd.arg(format!("{AT}{x},{y}"));
    }
    if crate::settings::is_dev() {
        cmd.arg("--dev");
    }
    cmd.spawn().map_err(|e| anyhow!("starting the settings window: {e}"))
}

/// Tells the settings process where the click was: `--at=x,y` in screen pixels.
const AT: &str = "--at=";

fn parse_at(arg: &str) -> Option<(i32, i32)> {
    let (x, y) = arg.strip_prefix(AT)?.split_once(',')?;
    Some((x.parse().ok()?, y.parse().ok()?))
}

/// Settings process, before its window is shown: moves it to the screen that was clicked.
pub fn move_to_clicked_screen(window: &impl raw_window_handle::HasWindowHandle) {
    #[cfg(windows)]
    if let (Some(at), Ok(handle)) = (std::env::args().find_map(|a| parse_at(&a)), window.window_handle()) {
        if let raw_window_handle::RawWindowHandle::Win32(h) = handle.as_raw() {
            screen::move_to(h.hwnd.get() as _, at);
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}

#[cfg(windows)]
fn bring_up(at: Option<(i32, i32)>) -> Result<()> {
    use std::time::{Duration, Instant};

    /// A settings process that shows no working window for this long is stuck.
    const STUCK: Duration = Duration::from_secs(15);
    const MAX_STARTS: u32 = 3;

    let clicked = Instant::now();
    let mut child = CHILD.lock().unwrap();
    let mut waiting_since = clicked;
    let mut starts = 0;
    loop {
        if let Some(window) = screen::settings_window() {
            screen::show(window, at);
            let took = clicked.elapsed().as_millis();
            // A window that was just closing is gone a moment later: then open a new one.
            std::thread::sleep(Duration::from_millis(200));
            if screen::settings_window().is_some() {
                log::write(&format!("settings: {} after {took} ms", if starts > 0 { "opened" } else { "brought to the front" }));
                return Ok(());
            }
            continue;
        }
        let running = match child.as_mut() {
            Some(c) => c.try_wait()?.is_none(),
            None => false,
        };
        if !running {
            if starts == MAX_STARTS {
                return Err(anyhow!("it closed right after starting, see the log"));
            }
            if starts > 0 {
                // Its lock may still be held by a window that is closing.
                std::thread::sleep(Duration::from_millis(150));
            }
            screen::allow_foreground();
            *child = Some(start(at)?);
            starts += 1;
            waiting_since = Instant::now();
        } else if waiting_since.elapsed() >= STUCK {
            log::write("settings: no working window, starting it again");
            if let Some(mut c) = child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            // It may have paused the shortcuts while capturing a key.
            let _ = ipc::send(Command::ResumeHotkey);
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Elsewhere the settings process brings its own window to the front when asked.
#[cfg(not(windows))]
fn bring_up(at: Option<(i32, i32)>) -> Result<()> {
    let mut child = CHILD.lock().unwrap();
    if let Some(c) = child.as_mut() {
        if c.try_wait()?.is_none() {
            let _ = ipc::send_to(&ipc::settings_socket(), Command::ShowSettings);
            return Ok(());
        }
    }
    *child = Some(start(at)?);
    Ok(())
}

#[cfg(not(windows))]
mod screen {
    pub fn cursor() -> Option<(i32, i32)> {
        None
    }
}

#[cfg(windows)]
mod screen {
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, INPUT_MOUSE};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub fn cursor() -> Option<(i32, i32)> {
        let mut p = POINT { x: 0, y: 0 };
        (unsafe { GetCursorPos(&mut p) } != 0).then_some((p.x, p.y))
    }

    /// The click gives this process the right to take the foreground; pass it on, so the new
    /// window opens in front instead of behind other windows.
    pub fn allow_foreground() {
        unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    }

    /// The settings window, once it is shown and as long as it responds.
    pub fn settings_window() -> Option<HWND> {
        let title: Vec<u16> = crate::ui::settings::window_title().encode_utf16().chain([0]).collect();
        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            (!hwnd.is_null() && IsWindowVisible(hwnd) != 0 && IsHungAppWindow(hwnd) == 0).then_some(hwnd)
        }
    }

    pub fn show(hwnd: HWND, at: Option<(i32, i32)>) {
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            if let Some(at) = at {
                move_to(hwnd, at);
            }
            SetForegroundWindow(hwnd);
            if GetForegroundWindow() != hwnd {
                // Windows only lets the program that got the last input do this, and that right
                // is gone when you did something else while the window was starting. An empty
                // mouse event (it moves nothing) counts as input for this process.
                let input = INPUT { r#type: INPUT_MOUSE, ..std::mem::zeroed() };
                SendInput(1, &input, size_of::<INPUT>() as i32);
                SetForegroundWindow(hwnd);
            }
        }
    }

    /// Centres the window on the screen that holds `at`, unless it is there already.
    pub fn move_to(hwnd: HWND, at: (i32, i32)) {
        unsafe {
            let wanted = MonitorFromPoint(POINT { x: at.0, y: at.1 }, MONITOR_DEFAULTTONEAREST);
            if MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) == wanted {
                return;
            }
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(wanted, &mut info) == 0 {
                return;
            }
            let maximised = IsZoomed(hwnd) != 0;
            if maximised {
                ShowWindow(hwnd, SW_RESTORE);
            }
            let mut now: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut now) != 0 {
                let (x, y, w, h) = centred((now.right - now.left, now.bottom - now.top), &info.rcWork);
                SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            if maximised {
                ShowWindow(hwnd, SW_MAXIMIZE);
            }
        }
    }

    /// Position and size of a window centred in `area`, made smaller when it doesn't fit.
    pub(super) fn centred((w, h): (i32, i32), area: &RECT) -> (i32, i32, i32, i32) {
        let (aw, ah) = (area.right - area.left, area.bottom - area.top);
        let (w, h) = (w.min(aw), h.min(ah));
        (area.left + (aw - w) / 2, area.top + (ah - h) / 2, w, h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_position_is_read_back() {
        assert_eq!(parse_at("--at=-2111,1181"), Some((-2111, 1181)));
        assert_eq!(parse_at("--at=12"), None);
        assert_eq!(parse_at("--dev"), None);
    }

    #[cfg(windows)]
    #[test]
    fn window_is_centred_on_the_clicked_screen_and_fits() {
        use windows_sys::Win32::Foundation::RECT;
        let left = RECT { left: -1920, top: -190, right: 0, bottom: 850 };
        assert_eq!(screen::centred((1000, 800), &left), (-1460, -70, 1000, 800));
        assert_eq!(screen::centred((2400, 1300), &left), (-1920, -190, 1920, 1040));
    }
}
