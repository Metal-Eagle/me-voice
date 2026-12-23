//! Puts the text where the cursor is: paste via the clipboard (default) or type it out.

use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use arboard::Clipboard;
use enigo::Direction::{Click, Press, Release};
use enigo::{Enigo, Key, Keyboard, Settings as EnigoSettings};

use crate::settings::InsertMode;

/// How long the target app gets to read the clipboard before it's restored.
/// Busy computers can be slow to handle Ctrl+V; restoring too early pastes the old text.
const CLIPBOARD_RESTORE_DELAY: Duration = Duration::from_millis(900);

/// Inserts the text; with `press_enter`, presses Enter afterwards (sends chat messages).
pub fn insert(text: &str, mode: InsertMode, press_enter: bool) -> Result<()> {
    if text.is_empty() && !press_enter {
        return Ok(());
    }
    // With a shortcut like Ctrl+Shift+Alt+Space, a still-held Shift or Alt would turn
    // our Ctrl+V into Ctrl+Shift+Alt+V, which apps ignore. Wait until they're released.
    wait_for_keys_released(Duration::from_millis(1500));
    let mut enigo = Enigo::new(&EnigoSettings::default()).map_err(|e| anyhow!("keyboard: {e}"))?;
    if !text.is_empty() {
        match mode {
            InsertMode::Type => type_text(&mut enigo, text)?,
            InsertMode::Paste => paste(&mut enigo, text, press_enter)?,
            InsertMode::T3 => {
                // The T3 CLI submits the message itself, so Enter is never pressed for it below.
                if let Err(e) = crate::app::apps::t3_send(text) {
                    crate::app::log::write(&format!("T3 native insert: {e}"));
                    type_text(&mut enigo, text)?;
                }
            }
        }
    }
    if press_enter && (mode == InsertMode::Type || text.is_empty()) && mode != InsertMode::T3 {
        sleep(Duration::from_millis(60));
        enigo.key(Key::Return, Click).map_err(|e| anyhow!("enter: {e}"))?;
    }
    Ok(())
}

/// Types the text. Line breaks go in as Shift+Enter: a plain Enter sends the message in chat
/// apps and prompt boxes, and editors take Shift+Enter as a line break too.
fn type_text(enigo: &mut Enigo, text: &str) -> Result<()> {
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            let line_break = (|| {
                enigo.key(Key::Shift, Press)?;
                enigo.key(Key::Return, Click)?;
                enigo.key(Key::Shift, Release)
            })();
            line_break.map_err(|e| anyhow!("line break: {e}"))?;
        }
        let line = line.trim_end_matches('\r');
        if !line.is_empty() {
            enigo.text(line).map_err(|e| anyhow!("typing: {e}"))?;
        }
    }
    Ok(())
}

/// Presses Undo (Ctrl+Z, Cmd+Z on macOS) once in the focused app: undoes the last paste.
pub fn undo() -> Result<()> {
    wait_for_keys_released(Duration::from_millis(1500));
    shortcut('z').map_err(|e| anyhow!("undo: {e}"))
}

/// What was on the clipboard before me-voice used it.
enum Previous {
    Text(String),
    Image(arboard::ImageData<'static>),
    Files(Vec<std::path::PathBuf>),
}

impl Previous {
    fn read(clipboard: &mut Clipboard) -> Option<Previous> {
        if let Ok(text) = clipboard.get_text() {
            return Some(Previous::Text(text));
        }
        if let Ok(image) = clipboard.get_image() {
            return Some(Previous::Image(image));
        }
        clipboard.get().file_list().ok().filter(|files| !files.is_empty()).map(Previous::Files)
    }

    fn put_back(self, clipboard: &mut Clipboard) -> Result<(), arboard::Error> {
        match self {
            Previous::Text(text) => clipboard.set_text(text),
            Previous::Image(image) => clipboard.set_image(image),
            Previous::Files(files) => {
                // Unlike text and images, files are added to what is there.
                clipboard.clear()?;
                clipboard.set().file_list(&files)
            }
        }
    }
}

/// Copies the selected text of the focused app (Ctrl+C) and puts the old clipboard back.
/// Empty when nothing is selected.
pub fn copy_selection() -> Result<String> {
    wait_for_keys_released(Duration::from_millis(1500));
    let mut clipboard = Clipboard::new()?;
    let previous = Previous::read(&mut clipboard);
    let _ = clipboard.clear();
    shortcut('c').map_err(|e| anyhow!("copy: {e}"))?;
    // Apps put the selection on the clipboard a little later; wait for it briefly.
    let start = Instant::now();
    let mut selection = String::new();
    while start.elapsed() < Duration::from_millis(500) {
        sleep(Duration::from_millis(30));
        if let Ok(text) = clipboard.get_text() {
            selection = text;
            break;
        }
    }
    if let Some(previous) = previous {
        if let Err(e) = previous.put_back(&mut clipboard) {
            crate::app::log::write(&format!("clipboard not put back: {e}"));
        }
    }
    Ok(selection)
}

fn paste(enigo: &mut Enigo, text: &str, press_enter: bool) -> Result<()> {
    let mut clipboard = Clipboard::new()?;
    let previous = Previous::read(&mut clipboard);
    clipboard.set_text(text)?;
    // On Windows SetClipboardData is synchronous; a short settle is enough before Ctrl+V.
    let settle = if cfg!(target_os = "windows") { Duration::from_millis(10) } else { Duration::from_millis(40) };
    sleep(settle);

    #[cfg(target_os = "macos")]
    shortcut('v').map_err(|e| anyhow!("pasting: {e}"))?;
    #[cfg(not(target_os = "macos"))]
    shortcut_with(enigo, 'v').map_err(|e| anyhow!("pasting: {e}"))?;
    if press_enter {
        // Give the app a moment to insert the text before sending it.
        sleep(Duration::from_millis(150));
        enigo.key(Key::Return, Click).map_err(|e| anyhow!("enter: {e}"))?;
    }

    sleep(CLIPBOARD_RESTORE_DELAY);
    if let Some(previous) = previous {
        // Only restore if nobody else changed the clipboard in the meantime.
        if clipboard.get_text().ok().as_deref() == Some(text) {
            if let Err(e) = previous.put_back(&mut clipboard) {
                crate::app::log::write(&format!("clipboard not put back: {e}"));
            }
        }
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn shortcut_with(enigo: &mut Enigo, letter: char) -> Result<(), String> {
    let keys = (|| {
        enigo.key(Key::Control, Press)?;
        enigo.key(Key::Unicode(letter), Click)?;
        enigo.key(Key::Control, Release)
    })();
    keys.map_err(|e| e.to_string())
}

/// Presses Ctrl+`letter` (Cmd+`letter` on macOS), e.g. 'v' to paste.
///
/// On macOS this runs on the main thread: for `Key::Unicode` enigo looks the key up in the
/// keyboard layout (TSMGetInputSourceProperty), which macOS only allows on the main thread
/// and otherwise aborts the app. We insert from worker threads, so the app crashed now and
/// then (often after switching apps). A fixed key code would avoid the lookup but presses
/// the wrong key on other layouts (on AZERTY, Cmd+Z would become Cmd+W).
fn shortcut(letter: char) -> Result<(), String> {
    let press = move || -> Result<(), String> {
        let mut enigo = Enigo::new(&EnigoSettings::default()).map_err(|e| format!("keyboard: {e}"))?;
        let modifier = if cfg!(target_os = "macos") { Key::Meta } else { Key::Control };
        let keys = (|| {
            enigo.key(modifier, Press)?;
            enigo.key(Key::Unicode(letter), Click)?;
            enigo.key(modifier, Release)
        })();
        keys.map_err(|e| e.to_string())
    };
    // Runs directly when already on the main thread (the fix and paragraph windows).
    #[cfg(target_os = "macos")]
    return dispatch2::run_on_main(|_| press());
    #[cfg(not(target_os = "macos"))]
    press()
}

/// Waits (up to `max`) until Shift, Ctrl, Alt and the Windows keys are all up.
fn wait_for_keys_released(max: Duration) {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
        const KEYS: [i32; 5] = [0x10, 0x11, 0x12, 0x5B, 0x5C]; // Shift, Ctrl, Alt, left/right Windows
        let start = Instant::now();
        while start.elapsed() < max {
            let held = KEYS.iter().any(|&k| unsafe { GetAsyncKeyState(k) } as u16 & 0x8000 != 0);
            if !held {
                return;
            }
            sleep(Duration::from_millis(15));
        }
        crate::app::log::write("paste: modifier keys still held, pasting anyway");
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (max, Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Overwrites the clipboard, so it only runs when asked for: `cargo test -- --ignored clipboard`.
    #[test]
    #[ignore]
    fn the_clipboard_comes_back_as_it_was() {
        let mut clipboard = Clipboard::new().unwrap();
        let dictate = |clipboard: &mut Clipboard| {
            let previous = Previous::read(clipboard).unwrap();
            clipboard.set_text("dictated").unwrap();
            assert_eq!(clipboard.get_text().unwrap(), "dictated");
            previous.put_back(clipboard).unwrap();
        };

        clipboard.set_text("old text").unwrap();
        dictate(&mut clipboard);
        assert_eq!(clipboard.get_text().unwrap(), "old text");

        let pixels: Vec<u8> = (0..6u8).flat_map(|i| [i * 40, 10, 200 - i, 255]).collect();
        clipboard.set_image(arboard::ImageData { width: 3, height: 2, bytes: pixels.clone().into() }).unwrap();
        dictate(&mut clipboard);
        let image = clipboard.get_image().unwrap();
        assert_eq!((image.width, image.height, image.bytes.into_owned()), (3, 2, pixels));
        assert!(clipboard.get_text().is_err());

        let file = std::env::current_exe().unwrap();
        clipboard.clear().unwrap();
        clipboard.set().file_list(&[&file]).unwrap();
        dictate(&mut clipboard);
        let files = clipboard.get().file_list().unwrap();
        assert_eq!(files.iter().map(|f| f.file_name()).collect::<Vec<_>>(), [file.file_name()]);
        assert!(clipboard.get_text().is_err());
    }
}
