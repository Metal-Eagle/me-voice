//! Lab "Pause music": pauses what other apps play while you dictate, and resumes only that.
//! Windows only: it uses the media controls apps such as Spotify and browsers offer there.

/// Whether this platform can pause other apps.
pub const SUPPORTED: bool = cfg!(windows);

/// Pauses (true) or resumes (false) in the background. The requests are handled one by one, in
/// order, so a short dictation can't resume the music before it was paused.
pub fn set_paused(paused: bool) {
    #[cfg(windows)]
    {
        use std::sync::mpsc::{channel, Sender};
        use std::sync::{Mutex, OnceLock};
        static WORKER: OnceLock<Mutex<Sender<bool>>> = OnceLock::new();
        let worker = WORKER.get_or_init(|| {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let mut held = Vec::new();
                for pause in rx {
                    if pause {
                        match windows_impl::pause_playing() {
                            Ok(sessions) => held.extend(sessions),
                            Err(e) => crate::app::log::write(&format!("pause music: {e}")),
                        }
                    } else {
                        windows_impl::resume(std::mem::take(&mut held));
                    }
                }
            });
            Mutex::new(tx)
        });
        let _ = worker.lock().unwrap().send(paused);
    }
    #[cfg(not(windows))]
    let _ = paused;
}

#[cfg(windows)]
mod windows_impl {
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };

    fn status(session: &Session) -> windows::core::Result<Status> {
        session.GetPlaybackInfo()?.PlaybackStatus()
    }

    /// Pauses every app that is playing; returns the ones that did pause.
    pub fn pause_playing() -> windows::core::Result<Vec<Session>> {
        let mut paused = Vec::new();
        for session in Manager::RequestAsync()?.get()?.GetSessions()? {
            if status(&session) == Ok(Status::Playing) && session.TryPauseAsync().and_then(|op| op.get()) == Ok(true) {
                paused.push(session);
            }
        }
        Ok(paused)
    }

    /// Plays them again, except what you started or closed yourself in the meantime.
    pub fn resume(sessions: Vec<Session>) {
        for session in sessions {
            if status(&session) != Ok(Status::Paused) {
                continue;
            }
            if let Err(e) = session.TryPlayAsync().and_then(|op| op.get()) {
                crate::app::log::write(&format!("resume music: {e}"));
            }
        }
    }
}
