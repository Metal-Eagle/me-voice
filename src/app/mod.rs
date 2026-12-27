//! The tray app: waits for the shortcut, records, transcribes and pastes.
//!
//! Everything is event driven. Between dictations the event loop sleeps
//! (`ControlFlow::Wait`), the microphone is closed and, after the idle
//! timeout, the model is unloaded from memory.

pub mod apps;
pub mod instance;
pub mod ipc;
#[cfg(windows)]
mod key_hook;
pub mod log;
pub mod login;
pub mod power;
pub mod settings_window;
pub mod t3_mcp;
pub mod t3_usage;
pub mod t3_watch;
pub mod tray;
pub mod update;

mod dictation;
mod t3_flow;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tray_icon::menu::MenuEvent;

use crate::settings::{AiProvider, ContextLevel, HotkeyMode, InsertMode, LabAction, Settings, ShortcutAction};
use crate::speech::audio::{self, Recording};
use crate::speech::models;
use crate::speech::sound::{self, Beep};
use crate::speech::transcriber::{Request, Transcriber, SAMPLE_RATE};
use crate::text::cleanup;
use crate::text::context::Context;
use crate::text::insert;
use crate::text::profiles;
use crate::ui::overlay::{self, Overlay, Phase};

pub use dictation::transcribe;
use dictation::*;
use ipc::Command;
use tray::{Status, Tray};

/// Clips shorter than this are treated as an accidental press.
const MIN_CLIP: Duration = Duration::from_millis(300);
/// Sound-wave refresh rate while listening (the only time the app redraws anything).
const FRAME: Duration = Duration::from_millis(33);
/// Re-run live transcription once this much new audio has come in (at least; on a slow
/// computer it waits longer, see `partial_interval`).
const PARTIAL_EVERY_SECONDS: f32 = 0.3;
const PARTIAL_EVERY_SECONDS_LOW_POWER: f32 = 1.0;
/// The live preview only re-reads this many recent seconds.
const PARTIAL_WINDOW_SECONDS: usize = 10;
const PARTIAL_WINDOW_SECONDS_LOW_POWER: usize = 5;
/// Transcribe-while-talking: a pause this long ends a piece...
const CHUNK_PAUSE: Duration = Duration::from_millis(450);
/// ...or a shorter breath pause once unchunked audio grows long, so long continuous
/// speech doesn't leave 20+ s of audio waiting after you stop.
const CHUNK_PAUSE_MEDIUM: Duration = Duration::from_millis(260);
const CHUNK_PAUSE_SHORT: Duration = Duration::from_millis(140);
/// ...when the piece holds at least this much audio (short sentences included so auto-stop
/// and brief pauses finish transcribing before you even stop talking).
const CHUNK_MIN_MS: usize = 1200;
const CHUNK_MEDIUM_SECONDS: usize = 8;
const CHUNK_LONG_SECONDS: usize = 14;
/// Force a split at the quietest dip in the last 3 s if someone speaks non-stop this long.
const CHUNK_MAX_SECONDS: usize = 18;
/// A pause this long may be the end: what was said since the last piece is transcribed already.
/// Longer than the 200 ms of silence kept after speech, so the audio is the same after stop.
const EARLY_PAUSE: Duration = Duration::from_millis(240);
/// Characters of the text before a piece given to Whisper as a prompt, for continuity.
const CHUNK_PROMPT_CHARS: usize = 200;
/// How long the final text stays in the pill after pasting.
const SHOW_RESULT: Duration = Duration::from_millis(1800);
/// First automatic update check after start, then every `UPDATE_EVERY`.
const UPDATE_FIRST: Duration = Duration::from_secs(60);
const UPDATE_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// Longer than this without answering to shortcuts or the tray is noticeable, so it is logged.
const STALL: Duration = Duration::from_millis(400);

enum UserEvent {
    HotKey(GlobalHotKeyEvent),
    Menu(MenuEvent),
    Tray(tray_icon::TrayIconEvent),
    Ipc(Command),
    /// The microphone is open (or could not be opened) for this recording.
    Started { recording: u64, result: Result<Recording> },
    /// T3 Code's recent threads, looked up while the dictation already runs.
    T3Found { recording: u64, found: T3Lookup },
    /// Recent threads on linked machines, which take longer to look up.
    T3Elsewhere { recording: u64, threads: Vec<apps::T3Thread> },
    /// The agent's last message in a thread, asked for with "read it".
    T3Answer { thread: String, text: Option<String> },
    /// A spoken reply to a thread with a question, and whether that question is still open.
    T3Reply { thread: String, text: String, open: bool },
    /// Something looked up to say about a thread, such as "status".
    T3Say { thread: String, text: String },
    /// A message whose thread had to be looked up first.
    T3Send { recording: u64, message: apps::Message },
    Transcribed { recording: u64, result: Result<Dictation> },
    /// The text went to the AI; the pill shows it.
    Polishing,
    /// Live (partial) transcription while still recording.
    Partial { recording: u64, text: String, took: Duration },
    Update(UpdateResult),
    /// A watched T3 thread changed (working, finished, question...).
    Watch(t3_watch::WatchEvent),
    /// A line that expects an answer has been spoken: listen for the reply to this thread.
    ListenForReply(String),
}

/// Result of an update check from the worker thread.
enum UpdateResult {
    UpToDate,
    /// Downloaded and ready to install.
    Ready { version: String, installer: std::path::PathBuf },
    /// Newer, but it can't be installed by itself (no installer, or not Windows).
    Available { version: String },
    Failed(String),
}

/// What the card offers when dictating to T3 Code.
struct T3Lookup {
    threads: Vec<apps::T3Thread>,
    projects: Vec<apps::T3Project>,
    /// Index in `threads` of the thread T3 Code is showing.
    shown: Option<usize>,
    /// Everything that can be named in a dictation.
    places: crate::text::t3_route::Places,
    /// The text selected when the dictation started.
    selection: String,
}

enum State {
    Idle,
    /// The microphone is being opened on its own thread. `stop`: already asked to stop.
    Starting { pressed_at: Instant, latched: bool, stop: bool },
    /// `latched` = started with a tap, so the next press stops it.
    Recording { rec: Recording, pressed_at: Instant, latched: bool },
    Transcribing,
}

/// The last dictation as it was spoken, for the Lab's "try again". Only ever in memory.
struct LastAudio {
    samples: Arc<Vec<f32>>,
    settings: Settings,
    target_app: Option<String>,
}

struct App {
    /// Set while the recording is a spoken reply to this T3 thread (not pasted anywhere).
    reply_to: Option<String>,
    /// The answer being read out with "read it" / "more": thread, pieces, next piece.
    reading: Option<(String, Vec<String>, usize)>,
    settings: Settings,
    hotkeys: GlobalHotKeyManager,
    dictation: Option<HotKey>,
    cancel: Option<HotKey>,
    hotkey_paused: bool,
    hotkeys_dirty: bool,
    state: State,
    tray: Tray,
    overlay: Option<Overlay>,
    /// Words recognised so far, shown in the pill.
    live_text: String,
    partial_running: bool,
    recording_id: u64,
    /// Live preview runs in this dictation (logged, to see that it works).
    partial_count: u32,
    /// Tells a running live preview to stop, so the final transcription can start at once.
    partial_abort: Arc<std::sync::atomic::AtomicBool>,
    partial_seconds: f32,
    /// Seconds between live preview runs: longer when a run takes long (slow computer).
    partial_interval: f32,
    /// Transcribe-while-talking: text of the finished pieces, in order.
    chunks: Arc<Mutex<Vec<String>>>,
    /// 16 kHz sample where the next piece starts.
    chunk_start: usize,
    /// The piece being transcribed right now.
    chunk_job: Option<std::thread::JoinHandle<()>>,
    /// The audio after the last piece, transcribed in a short pause in case you stop there.
    early: Option<Early>,
    /// Screen context, once it has arrived from `context`.
    context_value: Option<Context>,
    quit_requested: bool,
    /// Length of the last recording, for the history.
    clip_seconds: f32,
    /// After pasting, the pill shows the result until this moment.
    show_result_until: Option<Instant>,
    transcriber: Arc<Mutex<Transcriber>>,
    proxy: EventLoopProxy<UserEvent>,
    /// Program in front when the current dictation started (for profiles and the dashboard).
    target_app: Option<String>,
    /// Profile name forced by an extra shortcut for the next dictation; `None` = pick by app.
    forced_profile: Option<String>,
    /// Settings for the current dictation: `settings` with the matching profile applied.
    active: Settings,
    /// Name of the profile in use, `None` when no profile matched (shown as a badge).
    active_profile: Option<String>,
    /// Extra shortcuts that are registered, by hotkey id.
    extra: HashMap<u32, (HotKey, ShortcutAction)>,
    /// Lab shortcuts that are registered, by hotkey id.
    lab_keys: HashMap<u32, (HotKey, LabAction)>,
    /// The current dictation is a voice note: it goes to the notes file instead of the app.
    note_mode: bool,
    /// Kept while the Lab's "try again" is on.
    last_audio: Option<LastAudio>,
    /// The last dictation was one paste without Enter, so one undo takes it back.
    last_undoable: bool,
    /// The last dictation is being transcribed again.
    retrying: bool,
    music_paused: bool,
    /// Status label on the card once the text is done.
    done_label: &'static str,
    /// Hotkey id of the shortcut that started the current dictation.
    started_by: Option<u32>,
    /// Last dictation, kept in memory only (for paste again, copy and fix).
    last_text: String,
    /// Seconds left before an automatic stop, shown in the pill (`None` = no countdown).
    countdown: Option<f32>,
    /// The current dictation is a Command Mode instruction for the selected text.
    command_mode: bool,
    /// The current dictation goes to T3 Code, whatever program is in front.
    force_t3: bool,
    /// Recent T3 Code threads offered in the card while dictating to T3 (newest first).
    t3_threads: Vec<apps::T3Thread>,
    /// Index in `t3_threads` of the thread the text goes to, picked with the number keys.
    t3_choice: usize,
    /// Recent T3 projects, offered after 0 to start a new thread in one.
    t3_projects: Vec<apps::T3Project>,
    /// 0 was pressed: the text starts a new thread in `t3_projects[t3_project]`.
    t3_new: bool,
    t3_project: usize,
    /// A number key was pressed this dictation; until then nothing is chosen and nothing is sent.
    t3_picked: bool,
    /// The threads are still being looked up; nothing is sent before they are known.
    t3_pending: bool,
    /// A dictation that was done before the threads were known.
    t3_held: Option<Result<Dictation>>,
    /// The text, done but not yet sent: waits for a number key until the deadline, then is dropped.
    t3_waiting: Option<(crate::text::t3_route::Route, Instant)>,
    /// Threads, projects and models that can be named in this dictation.
    t3_places: crate::text::t3_route::Places,
    /// Selected text that goes along with this dictation.
    t3_selection: String,
    /// Sent at this moment, unless the cancel key is pressed first.
    t3_sending: Option<(t3_flow::Outgoing, Instant)>,
    /// Where the last message goes, for the card; `true` for a new thread.
    t3_rows: Option<(Vec<String>, bool)>,
    /// Open questions that were read out, by thread id.
    asking: HashMap<String, t3_flow::Asking>,
    /// Number keys registered while dictating to T3, by hotkey id, with their number.
    digit_keys: HashMap<u32, (HotKey, usize)>,
    /// Screen context read when the dictation started, arriving from a background thread.
    context: Option<std::sync::mpsc::Receiver<Context>>,
    /// The AI provider, started with the dictation so it is ready when the text is.
    warm: Option<crate::text::polish::Warm>,
    /// The AI is working on the text (shown in the pill).
    polishing: bool,
    /// An update check or download is running.
    update_running: bool,
    /// The user asked for this check from the menu, so "up to date" is shown too.
    update_manual: bool,
    next_update_check: Instant,
    /// Downloaded installer, run as soon as no dictation is in progress.
    pending_install: Option<std::path::PathBuf>,
}

/// What a shortcut event does to the dictation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Start,
    Stop,
    /// Keep recording and remember that it was latched by a tap.
    Latch,
    Nothing,
}

/// The dictation as the shortcut sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Idle,
    /// `latched`: started with a tap; `held_for`: how long the key has been down.
    Recording { latched: bool, held_for: Duration },
    /// Transcribing: presses do nothing.
    Busy,
}

/// Decides what a shortcut press or release does, depending on the shortcut mode.
fn decide(mode: HotkeyMode, stage: Stage, edge: HotKeyState, threshold: Duration) -> Step {
    match (stage, edge) {
        (Stage::Idle, HotKeyState::Pressed) => Step::Start,
        (Stage::Recording { latched: true, .. }, HotKeyState::Pressed) => Step::Stop,
        (Stage::Recording { latched: false, held_for }, HotKeyState::Released) => match mode {
            HotkeyMode::HoldOrTap if held_for < threshold => Step::Latch,
            HotkeyMode::TapOnly => Step::Nothing,
            HotkeyMode::HoldOrTap | HotkeyMode::HoldOnly => Step::Stop,
        },
        _ => Step::Nothing,
    }
}

fn finish_preview(current: u64, result: u64, running: &mut bool) -> bool {
    if result != current {
        return false;
    }
    *running = false;
    true
}

pub fn run() -> Result<()> {
    crate::settings::migrate_from_mc_voice();
    // Only one tray app at a time: a second start just opens the settings window.
    let Some(_instance) = instance::acquire("app") else {
        let _ = ipc::send(Command::ShowSettings);
        return Ok(());
    };

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();

    let proxy = event_loop.create_proxy();
    GlobalHotKeyEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(UserEvent::HotKey(e));
    }));
    // F-key shortcuts also come through a keyboard hook, for apps that take them first.
    #[cfg(windows)]
    {
        let proxy = Mutex::new(event_loop.create_proxy());
        key_hook::start(move |e| {
            let _ = proxy.lock().unwrap().send_event(UserEvent::HotKey(e));
        });
    }
    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(UserEvent::Menu(e));
    }));
    let proxy = event_loop.create_proxy();
    tray_icon::TrayIconEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(UserEvent::Tray(e));
    }));
    let proxy = Mutex::new(event_loop.create_proxy());
    ipc::listen(move |cmd| {
        let _ = proxy.lock().unwrap().send_event(UserEvent::Ipc(cmd));
    })?;

    let mut app = None;
    let proxy = event_loop.create_proxy();
    event_loop.run(move |event, target, control_flow| {
        if matches!(event, Event::NewEvents(StartCause::Init)) {
            match App::new(proxy.clone()) {
                Ok(initialized) => app = Some(initialized),
                Err(e) => {
                    log::write(&format!("app initialization failed: {e:#}"));
                    notify("me-voice could not start", &format!("{e:#}"));
                    *control_flow = ControlFlow::ExitWithCode(1);
                    return;
                }
            }
        }
        let Some(app) = app.as_mut() else { return };
        let (began, what) = (Instant::now(), event_name(&event));
        match event {
            Event::UserEvent(UserEvent::HotKey(e)) => app.on_hotkey(e),
            Event::UserEvent(UserEvent::Menu(e)) => {
                if e.id == *app.tray.settings.id() {
                    settings_window::open();
                } else if e.id == *app.tray.paste_last.id() {
                    app.paste_last();
                } else if e.id == *app.tray.fix_last.id() {
                    app.fix_last();
                } else if e.id == *app.tray.copy_last.id() {
                    app.copy_last();
                } else if e.id == *app.tray.check_update.id() {
                    app.check_for_update(true);
                } else if e.id == *app.tray.quit.id() {
                    app.quit_requested = true;
                }
            }
            // Left-click on the tray icon opens settings.
            Event::UserEvent(UserEvent::Tray(tray_icon::TrayIconEvent::Click {
                button: tray_icon::MouseButton::Left,
                button_state: tray_icon::MouseButtonState::Up,
                ..
            })) => settings_window::open(),
            Event::UserEvent(UserEvent::Ipc(cmd)) => app.on_ipc(cmd),
            Event::UserEvent(UserEvent::Started { recording, result }) => app.on_started(recording, result),
            Event::UserEvent(UserEvent::T3Found { recording, found }) => app.on_t3_found(recording, found),
            Event::UserEvent(UserEvent::T3Elsewhere { recording, threads }) => app.on_t3_elsewhere(recording, threads),
            Event::UserEvent(UserEvent::T3Answer { thread, text }) => app.on_t3_answer(thread, text),
            Event::UserEvent(UserEvent::T3Reply { thread, text, open }) => app.on_checked_reply(thread, text, open),
            Event::UserEvent(UserEvent::T3Say { thread, text }) => app.reply_and_listen(text, &thread),
            Event::UserEvent(UserEvent::T3Send { recording, message }) => app.on_t3_send(recording, message),
            // A cancelled dictation is dropped.
            Event::UserEvent(UserEvent::Transcribed { recording, result }) if recording == app.recording_id => app.on_transcribed(result),
            Event::UserEvent(UserEvent::Polishing) => app.polishing = true,
            Event::UserEvent(UserEvent::Update(result)) => app.on_update(result),
            Event::UserEvent(UserEvent::Watch(event)) => app.on_watch(event),
            Event::UserEvent(UserEvent::ListenForReply(thread)) => app.listen_for_reply(thread),
            Event::UserEvent(UserEvent::Partial { recording, text, took }) => app.on_partial(recording, text, took),
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => app.unload_if_idle(),
            Event::RedrawRequested(id) => {
                if let Some(o) = app.overlay.as_mut().filter(|o| o.window_id() == id) {
                    o.paint();
                }
                return;
            }
            _ => {}
        }
        if app.settings.auto_update && Instant::now() >= app.next_update_check {
            app.check_for_update(false);
        }
        if app.pending_install.is_some() && matches!(app.state, State::Idle) && app.t3_sending.is_none() {
            app.install_update();
        }
        if app.quit_requested {
            // Quit means everything: close an open settings window too.
            if *control_flow != ControlFlow::Exit {
                let _ = ipc::send_to(&ipc::settings_socket(), Command::Quit);
                log::write("quit");
            }
            app.overlay = None;
            if std::mem::take(&mut app.music_paused) {
                crate::speech::music::set_paused(false);
                // The music starts again on its own thread, which ends with the app.
                std::thread::sleep(Duration::from_millis(300));
            }
            *control_flow = ControlFlow::Exit;
            return;
        }
        app.check_auto_stop();
        app.sync_music();
        app.check_t3_timeout();
        app.update_overlay(target);
        if matches!(app.state, State::Idle) && app.hotkeys_dirty && !app.hotkey_paused {
            app.register_hotkey();
            app.hotkeys_dirty = false;
        }
        *control_flow = app.next_wake();
        if began.elapsed() >= STALL {
            log::write(&format!("the app was stuck for {} ms ({what})", began.elapsed().as_millis()));
        }
    });
}

/// For the log line about a stall.
fn event_name(event: &Event<UserEvent>) -> &'static str {
    match event {
        Event::UserEvent(UserEvent::HotKey(_)) => "shortcut",
        Event::UserEvent(UserEvent::Menu(_) | UserEvent::Tray(_)) => "tray",
        Event::UserEvent(UserEvent::Ipc(_)) => "command from another window",
        Event::UserEvent(UserEvent::Started { .. }) => "microphone started",
        Event::UserEvent(UserEvent::Transcribed { .. }) => "text ready",
        Event::UserEvent(UserEvent::Watch(_)) => "T3 news",
        Event::UserEvent(_) => "other news",
        _ => "tick",
    }
}

impl App {
    fn new(proxy: EventLoopProxy<UserEvent>) -> Result<Self> {
        let settings = Settings::load();
        // Load the voice in the background now, so the first spoken line doesn't wait for it.
        let voice = settings.voice.clone();
        std::thread::spawn(move || crate::speech::tts::warm_up(&voice));
        STILL_EVERY.store(settings.voice.say_still_working_minutes, std::sync::atomic::Ordering::Relaxed);
        let watch_proxy = proxy.clone();
        t3_watch::start(
            move |event| {
                let _ = watch_proxy.send_event(UserEvent::Watch(event));
            },
            || STILL_EVERY.load(std::sync::atomic::Ordering::Relaxed),
        );
        let mut app = Self {
            reply_to: None,
            reading: None,
            active: settings.clone(),
            settings,
            hotkeys: GlobalHotKeyManager::new().map_err(|e| anyhow!("shortcuts: {e}"))?,
            dictation: None,
            cancel: None,
            hotkey_paused: false,
            hotkeys_dirty: false,
            state: State::Idle,
            tray: Tray::new()?,
            overlay: None,
            live_text: String::new(),
            partial_running: false,
            recording_id: 0,
            partial_count: 0,
            partial_abort: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            partial_seconds: 0.0,
            partial_interval: PARTIAL_EVERY_SECONDS,
            chunks: Arc::new(Mutex::new(Vec::new())),
            chunk_start: 0,
            chunk_job: None,
            early: None,
            context_value: None,
            show_result_until: None,
            clip_seconds: 0.0,
            quit_requested: false,
            transcriber: Arc::new(Mutex::new(Transcriber::new())),
            proxy,
            target_app: None,
            forced_profile: None,
            active_profile: None,
            extra: HashMap::new(),
            lab_keys: HashMap::new(),
            note_mode: false,
            last_audio: None,
            last_undoable: false,
            retrying: false,
            music_paused: false,
            done_label: "PASTED",
            started_by: None,
            last_text: String::new(),
            countdown: None,
            command_mode: false,
            force_t3: false,
            t3_threads: Vec::new(),
            t3_choice: 0,
            t3_projects: Vec::new(),
            t3_new: false,
            t3_project: 0,
            t3_picked: false,
            t3_pending: false,
            t3_held: None,
            t3_waiting: None,
            t3_places: Default::default(),
            t3_selection: String::new(),
            t3_sending: None,
            t3_rows: None,
            asking: HashMap::new(),
            digit_keys: HashMap::new(),
            context: None,
            polishing: false,
            warm: None,
            update_running: false,
            update_manual: false,
            next_update_check: Instant::now() + UPDATE_FIRST,
            pending_install: None,
        };
        app.register_hotkey();
        app.sync_t3();
        if !models::find(&app.settings.model_id).is_some_and(|m| m.is_downloaded()) {
            settings_window::open();
        } else if app.settings.unload_after_minutes != 0 {
            // Warm up the speech model in the background at launch so the very first dictation
            // starts instantly with zero model-load wait.
            app.preload_models();
        }
        #[cfg(windows)]
        if !crate::settings::is_dev() {
            login::remove_dev_entry();
            if login::replace_old_entry() {
                log::write("replaced the mc-voice start-at-login entry");
            }
        }
        #[cfg(target_os = "macos")]
        if app.settings.start_at_login {
            if let Err(e) = login::set_enabled(true) {
                log::write(&format!("could not restore start at login: {e:#}"));
                notify("Could not enable start at login", &format!("{e:#}"));
            }
        }
        log::write("app initialized");
        Ok(app)
    }

    fn register_hotkey(&mut self) {
        self.unregister_hotkeys();
        match self.settings.hotkey.parse::<HotKey>() {
            Ok(hk) => match self.hotkeys.register(hk) {
                Ok(()) => {
                    log::write(&format!("shortcut {} registered", self.settings.hotkey));
                    self.dictation = Some(hk);
                }
                Err(e) => log::write(&format!("could not register shortcut {}: {e}", self.settings.hotkey)),
            },
            Err(e) => log::write(&format!("invalid shortcut {}: {e}", self.settings.hotkey)),
        }
        for extra in self.settings.extra_shortcuts.clone() {
            let off = match extra.action {
                ShortcutAction::DictateToT3 => !self.settings.lab.t3.is_on(),
                ShortcutAction::Command => !self.settings.lab.ai_on(),
                _ => false,
            };
            if off {
                continue;
            }
            match extra.hotkey.parse::<HotKey>() {
                Ok(hk) => match self.hotkeys.register(hk) {
                    Ok(()) => {
                        log::write(&format!("shortcut {} registered", extra.hotkey));
                        self.extra.insert(hk.id(), (hk, extra.action));
                    }
                    Err(e) => log::write(&format!("could not register shortcut {}: {e}", extra.hotkey)),
                },
                Err(e) => log::write(&format!("invalid shortcut {}: {e}", extra.hotkey)),
            }
        }
        for (hotkey, action) in self.settings.lab.shortcuts() {
            let registered = hotkey.parse::<HotKey>().map_err(|e| e.to_string()).and_then(|hk| self.hotkeys.register(hk).map(|()| hk).map_err(|e| e.to_string()));
            match registered {
                Ok(hk) => {
                    log::write(&format!("lab shortcut {hotkey} registered"));
                    self.lab_keys.insert(hk.id(), (hk, action));
                }
                Err(e) => log::write(&format!("could not register lab shortcut {hotkey}: {e}")),
            }
        }
        self.sync_key_hook();
    }

    /// Hands the keyboard hook every shortcut this app holds right now, so they win over the
    /// app in front. Only keys this app registered: one another app holds stays theirs.
    fn sync_key_hook(&self) {
        #[cfg(windows)]
        {
            let held: Vec<HotKey> = self
                .dictation
                .iter()
                .copied()
                .chain(self.extra.values().map(|(hk, _)| *hk))
                .chain(self.lab_keys.values().map(|(hk, _)| *hk))
                .chain(self.cancel)
                .chain(self.digit_keys.values().map(|(hk, _)| *hk))
                .collect();
            key_hook::set(&held);
        }
    }

    /// Releases the dictation and extra shortcuts (the cancel key is handled separately).
    fn unregister_hotkeys(&mut self) {
        if let Some(old) = self.dictation.take() {
            let _ = self.hotkeys.unregister(old);
        }
        for (_, (hk, _)) in self.extra.drain() {
            let _ = self.hotkeys.unregister(hk);
        }
        for (_, (hk, _)) in self.lab_keys.drain() {
            let _ = self.hotkeys.unregister(hk);
        }
        self.sync_key_hook();
    }

    /// The cancel key is only registered while recording, so it never steals Esc otherwise.
    fn set_cancel_key(&mut self, active: bool) {
        if let Some(old) = self.cancel.take() {
            let _ = self.hotkeys.unregister(old);
        }
        if active {
            if let Ok(hk) = self.settings.cancel_key.parse::<HotKey>() {
                if self.hotkeys.register(hk).is_ok() {
                    self.cancel = Some(hk);
                }
            }
        }
        self.sync_key_hook();
    }

    /// While dictating to T3, the number keys (top row and numpad) pick the thread, 0 switches
    /// to a new thread and then 1 and up pick its project. Only registered then, so they
    /// never steal digits otherwise.
    fn set_digit_keys(&mut self, active: bool) {
        self.register_digit_keys(active);
        self.sync_key_hook();
    }

    fn register_digit_keys(&mut self, active: bool) {
        use global_hotkey::hotkey::Code;
        for (_, (hk, _)) in self.digit_keys.drain() {
            let _ = self.hotkeys.unregister(hk);
        }
        if !active {
            return;
        }
        const KEYS: [(Code, Code); 10] = [
            (Code::Digit0, Code::Numpad0),
            (Code::Digit1, Code::Numpad1),
            (Code::Digit2, Code::Numpad2),
            (Code::Digit3, Code::Numpad3),
            (Code::Digit4, Code::Numpad4),
            (Code::Digit5, Code::Numpad5),
            (Code::Digit6, Code::Numpad6),
            (Code::Digit7, Code::Numpad7),
            (Code::Digit8, Code::Numpad8),
            (Code::Digit9, Code::Numpad9),
        ];
        if self.t3_threads.is_empty() && self.t3_projects.is_empty() {
            return;
        }
        let rows = self.t3_threads.len().max(self.t3_projects.len());
        for (i, (digit, numpad)) in KEYS.into_iter().take(rows + 1).enumerate() {
            for code in [digit, numpad] {
                let hk = HotKey::new(None, code);
                if self.hotkeys.register(hk).is_ok() {
                    self.digit_keys.insert(hk.id(), (hk, i));
                }
            }
        }
    }

    fn on_hotkey(&mut self, e: GlobalHotKeyEvent) {
        log::write(&format!("shortcut {:?}", e.state));
        if self.cancel.is_some_and(|c| c.id() == e.id) {
            if e.state == HotKeyState::Pressed && !self.cancel_t3() {
                self.cancel_recording();
            }
            return;
        }
        if let Some(&(_, n)) = self.digit_keys.get(&e.id) {
            if e.state == HotKeyState::Pressed {
                self.pick_t3(n);
            }
            return;
        }
        if self.hotkey_paused {
            return;
        }
        // Any shortcut stops the reading aloud; its own shortcut does only that.
        let was_reading = e.state == HotKeyState::Pressed && crate::speech::tts::stop_reading();
        // Pressing a shortcut while it talks cuts the voice off (and starts listening as usual).
        if e.state == HotKeyState::Pressed && self.settings.voice.interrupt_by_talking && crate::speech::tts::is_speaking() {
            crate::speech::tts::stop();
        }
        let is_main = self.dictation.is_some_and(|d| d.id() == e.id);
        // Profile for an extra dictation shortcut; `None` for the main shortcut.
        let mut profile = None;
        let mut command = false;
        let mut to_t3 = false;
        let mut note = false;
        if let Some(&(_, action)) = self.lab_keys.get(&e.id) {
            match action {
                LabAction::VoiceNote => note = true,
                LabAction::TryAgain => {
                    if e.state == HotKeyState::Pressed {
                        self.try_again();
                    }
                    return;
                }
                LabAction::ReadAloud => {
                    if e.state == HotKeyState::Pressed && !was_reading && matches!(self.state, State::Idle) {
                        read_selection(self.settings.voice.clone());
                    }
                    return;
                }
            }
        } else if !is_main {
            let action = match self.extra.get(&e.id) {
                Some((_, action)) => action.clone(),
                None => return,
            };
            match action {
                ShortcutAction::Dictate { profile: name } => profile = Some(name),
                ShortcutAction::DictateToT3 => to_t3 = true,
                ShortcutAction::PasteLast if e.state == HotKeyState::Pressed => self.paste_last(),
                ShortcutAction::FixLast if e.state == HotKeyState::Pressed => self.fix_last(),
                ShortcutAction::Paragraph if e.state == HotKeyState::Pressed => crate::ui::paragraph_window::open_or_new_line(),
                ShortcutAction::Command => command = true,
                ShortcutAction::DoNotDisturb if e.state == HotKeyState::Pressed => toggle_dnd(),
                _ => {}
            }
            if profile.is_none() && !command && !to_t3 {
                return;
            }
        }
        // While recording, only the shortcut that started it, or the main one, can stop it.
        if !is_main && !matches!(self.state, State::Idle) && self.started_by != Some(e.id) {
            return;
        }
        let stage = match &self.state {
            State::Idle => Stage::Idle,
            State::Starting { pressed_at, latched, stop: false } => Stage::Recording { latched: *latched, held_for: pressed_at.elapsed() },
            State::Starting { stop: true, .. } => Stage::Busy,
            State::Recording { pressed_at, latched, .. } => Stage::Recording { latched: *latched, held_for: pressed_at.elapsed() },
            State::Transcribing => Stage::Busy,
        };
        let current = if matches!(self.state, State::Starting { .. } | State::Recording { .. }) { &self.active } else { &self.settings };
        let threshold = Duration::from_millis(current.hold_threshold_ms);
        match decide(current.hotkey_mode, stage, e.state, threshold) {
            Step::Start => {
                self.forced_profile = profile.filter(|p| !p.trim().is_empty());
                self.started_by = Some(e.id);
                self.command_mode = command;
                self.note_mode = note;
                self.force_t3 = to_t3;
                self.reply_to = None;
                self.start_recording(self.settings.hotkey_mode == HotkeyMode::TapOnly);
            }
            Step::Stop => self.stop_recording(),
            Step::Latch => {
                if let State::Starting { latched, .. } | State::Recording { latched, .. } = &mut self.state {
                    *latched = true;
                }
            }
            Step::Nothing => {}
        }
    }

    fn on_ipc(&mut self, cmd: Command) {
        match cmd {
            Command::NewLine => {}
            Command::Toggle => match self.state {
                State::Idle => {
                    self.forced_profile = None;
                    self.command_mode = false;
                    self.note_mode = false;
                    self.force_t3 = false;
                    self.start_recording(true);
                }
                State::Starting { .. } | State::Recording { .. } => self.stop_recording(),
                State::Transcribing => {}
            },
            Command::Reload => {
                let old_model = self.settings.model_id.clone();
                self.settings = Settings::load();
                self.hotkeys_dirty = true;
                self.sync_t3();
                if !self.settings.lab.try_again {
                    self.last_audio = None;
                }
                let voice = self.settings.voice.clone();
                STILL_EVERY.store(voice.say_still_working_minutes, std::sync::atomic::Ordering::Relaxed);
                std::thread::spawn(move || crate::speech::tts::warm_up(&voice));
                if self.settings.model_id != old_model && matches!(self.state, State::Idle) {
                    unload_models(&self.transcriber);
                }
            }
            // Fully release the shortcut while the settings window captures a new one,
            // otherwise Windows keeps swallowing that key combination.
            Command::PauseHotkey => {
                log::write("shortcuts paused while settings captures a key");
                self.hotkey_paused = true;
                self.unregister_hotkeys();
            }
            Command::ResumeHotkey => {
                if self.hotkey_paused {
                    log::write("shortcuts resumed");
                }
                self.hotkey_paused = false;
                self.settings = Settings::load();
                self.hotkeys_dirty = true;
            }
            Command::ShowSettings => settings_window::open(),
            Command::Quit => self.quit_requested = true,
        }
    }

    fn start_recording(&mut self, latched: bool) {
        // A message still waiting for the cancel key goes out now.
        self.flush_t3();
        self.target_app = crate::text::foreground::app_name();
        let forced = self.forced_profile.take();
        self.active = profiles::effective(&self.settings, self.target_app.as_deref(), forced.as_deref());
        if self.active.lab.code_words {
            self.active.ai_style.push_str(" Keep code names such as userName, user_name and user-name exactly as they are.");
        }
        let t3 = self.settings.lab.t3.clone();
        if self.note_mode {
            // Goes to the notes file, never to T3 Code.
            self.active.insert_mode = InsertMode::Paste;
        } else if self.force_t3 && t3.is_on() {
            // This shortcut is for T3 Code: the CLI sends the text there from any program.
            self.active.insert_mode = InsertMode::T3;
        } else if self.active.insert_mode == InsertMode::T3 && !(t3.is_on() && self.target_app.as_deref().is_some_and(apps::is_t3_code_exe)) {
            // T3 native only sends from T3 Code itself; a forced or mixed profile types elsewhere.
            self.active.insert_mode = InsertMode::Type;
        }
        self.end_t3_choice();
        self.t3_threads.clear();
        self.t3_projects.clear();
        self.t3_choice = 0;
        self.t3_new = false;
        self.t3_project = 0;
        self.t3_picked = false;
        self.t3_places = Default::default();
        self.t3_selection.clear();
        self.t3_rows = None;
        self.active_profile = profiles::matching(&self.settings, self.target_app.as_deref(), forced.as_deref()).map(|p| p.name.clone());
        let model_ready = models::find(&self.active.model_id).is_some_and(|m| m.is_downloaded());
        if !model_ready {
            log::write(&format!("model {} is not downloaded; opening settings", self.active.model_id));
            settings_window::open();
            return;
        }
        // Opening the microphone and asking T3 Code can take seconds: both run next to the
        // event loop, which stays free for the tray and the shortcuts.
        self.recording_id = self.recording_id.wrapping_add(1);
        self.state = State::Starting { pressed_at: Instant::now(), latched, stop: false };
        self.show_result_until = None;
        self.set_cancel_key(true);
        let recording = self.recording_id;
        let (microphone, clean) = (self.active.microphone.clone(), self.active.lab.weak_mic);
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = audio::start(microphone.as_deref(), clean);
            let _ = proxy.send_event(UserEvent::Started { recording, result });
        });
        if self.active.insert_mode == InsertMode::T3 {
            self.t3_pending = true;
            let in_t3 = self.target_app.as_deref().is_some_and(apps::is_t3_code_exe);
            let proxy = self.proxy.clone();
            let selection = t3.take_selection && !self.command_mode && self.reply_to.is_none();
            std::thread::spawn(move || {
                let _ = proxy.send_event(UserEvent::T3Found { recording, found: look_up_t3(in_t3, selection) });
                if t3.machines {
                    let threads = t3_mcp::threads_elsewhere(3);
                    let _ = proxy.send_event(UserEvent::T3Elsewhere { recording, threads });
                }
            });
        }
        self.preload_models();
        self.context_value = None;
        self.context = start_context(&self.active);
        self.warm = Some(crate::text::polish::warm_up(&self.active, self.command_mode, &self.active.ai_style));
    }

    /// The microphone answered: listen, unless the dictation was cancelled meanwhile.
    fn on_started(&mut self, recording: u64, result: Result<Recording>) {
        let (pressed_at, latched, stop) = match &self.state {
            State::Starting { pressed_at, latched, stop } if recording == self.recording_id => (*pressed_at, *latched, *stop),
            _ => {
                if let Ok(rec) = result {
                    drop(rec.stop());
                }
                return;
            }
        };
        let rec = match result {
            Ok(rec) => rec,
            Err(e) => {
                log::write(&format!("microphone: {e}"));
                self.cancel_recording();
                return;
            }
        };
        self.partial_running = false;
        self.state = State::Recording { rec, pressed_at, latched };
        self.live_text.clear();
        self.partial_seconds = 0.0;
        self.partial_count = 0;
        self.partial_interval = PARTIAL_EVERY_SECONDS;
        self.chunks = Arc::new(Mutex::new(Vec::new()));
        self.chunk_start = 0;
        self.chunk_job = None;
        self.early = None;
        self.polishing = false;
        log::write(&format!("listening after {} ms", pressed_at.elapsed().as_millis()));
        if stop {
            self.stop_recording();
            return;
        }
        self.tray.set_status(Status::Recording);
        // Low-power mode leaves the CPU to the speech model while you talk.
        if self.active.sounds && !self.active.low_power {
            // Load Kokoro and render the lines while you talk, so they play instantly.
            let voice = self.active.voice.clone();
            std::thread::spawn(move || crate::speech::tts::warm_up(&voice));
            sound::play(Beep::Start);
        }
    }

    /// The T3 threads are known: offer them, and handle a dictation that was already done.
    fn on_t3_found(&mut self, recording: u64, found: T3Lookup) {
        if recording != self.recording_id || !self.t3_pending {
            return;
        }
        self.t3_pending = false;
        self.t3_threads = found.threads;
        self.t3_projects = found.projects;
        self.t3_places = found.places;
        self.t3_selection = found.selection;
        if let Some(i) = found.shown {
            self.t3_choice = i;
            self.t3_picked = true;
        }
        self.set_digit_keys(true);
        if let Some(result) = self.t3_held.take() {
            self.on_transcribed(result);
        }
    }

    fn cancel_recording(&mut self) {
        self.retrying = false;
        self.reply_to = None;
        self.warm = None;
        self.early = None;
        self.partial_abort.store(true, std::sync::atomic::Ordering::Relaxed);
        // Whatever still arrives for this dictation is dropped.
        self.recording_id = self.recording_id.wrapping_add(1);
        self.polishing = false;
        if let State::Recording { rec, .. } = std::mem::replace(&mut self.state, State::Idle) {
            drop(rec.stop());
        }
        self.end_t3_choice();
        self.tray.set_status(Status::Idle);
        self.unload_right_away();
    }

    /// With "free memory" on 0 minutes the models go as soon as a dictation is over, however it ended.
    fn unload_right_away(&self) {
        if self.settings.unload_after_minutes == 0 {
            unload_models(&self.transcriber);
        }
    }

    fn stop_recording(&mut self) {
        if let State::Starting { stop, .. } = &mut self.state {
            *stop = true;
            return;
        }
        let State::Recording { rec, .. } = std::mem::replace(&mut self.state, State::Transcribing) else {
            return;
        };
        if !self.t3_offers_choice() {
            // For T3 the keys stay: a thread can still be picked (or Escape pressed) once the text is done.
            self.end_t3_choice();
        }
        self.partial_abort.store(true, std::sync::atomic::Ordering::Relaxed);
        log::write(&format!("live preview updated {} times", self.partial_count));
        self.clip_seconds = rec.seconds();
        // Only what came after the pieces already transcribed while you talked.
        let pieces = self.chunks.clone();
        let job = self.chunk_job.take();
        let has_pieces = job.is_some() || !pieces.lock().unwrap().is_empty();
        let ordinary = self.reply_to.is_none() && !self.command_mode && !self.note_mode && self.active.insert_mode != InsertMode::T3;
        let audio = (self.active.lab.try_again && ordinary).then(|| rec.snapshot());
        let tail = rec.stop_from(self.chunk_start);
        // Quiet parts are cut before transcribing: faster, and no made-up words from silence.
        let tail = if self.active.trim_silence { audio::trim_silence(&tail, self.active.silence_level) } else { tail };
        if self.active.sounds {
            match self.active.voice.stop_sound {
                crate::settings::StopSound::Off => {}
                crate::settings::StopSound::Voice if crate::speech::tts::announce(crate::speech::tts::Line::Stop, &self.active.voice) => {}
                _ => sound::play(Beep::Stop),
            }
        }
        let min_clip = SAMPLE_RATE * MIN_CLIP.as_millis() as usize / 1000;
        if !has_pieces && tail.len() < min_clip {
            if self.reply_to.take().is_some() {
                log::write("reply: nothing said");
            }
            self.warm = None;
            self.end_t3_choice();
            self.state = State::Idle;
            self.tray.set_status(Status::Idle);
            self.unload_right_away();
            return;
        }
        self.last_audio = audio.map(|samples| LastAudio {
            samples: Arc::new(samples),
            settings: self.active.clone(),
            target_app: self.target_app.clone(),
        });
        // A bit of trailing noise after the last piece is not worth transcribing.
        let tail = if tail.len() < min_clip { Vec::new() } else { tail };
        self.tray.set_status(Status::Transcribing);

        let settings = self.active.clone();
        let transcriber = self.transcriber.clone();
        let proxy = self.proxy.clone();
        let recording = self.recording_id;
        let command_mode = self.command_mode;
        let context = match self.context_value.take() {
            // Already arrived while talking: hand it over through a fresh channel.
            Some(c) => {
                let (tx, rx) = std::sync::mpsc::channel();
                let _ = tx.send(c);
                self.context = None;
                Some(rx)
            }
            None => self.context.take(),
        };
        let warm = self.warm.take().unwrap_or_else(crate::text::polish::Warm::none);
        let early = self.early.take();
        std::thread::spawn(move || {
            let started = Instant::now();
            power::set_priority(power::Priority::High);
            if let Some(job) = job {
                let _ = job.join();
                log::write(&format!("waited {:.2} s for the last piece", started.elapsed().as_secs_f32()));
            }
            let pieces = std::mem::take(&mut *pieces.lock().unwrap());
            let result = finish(&settings, &transcriber, &pieces, &tail, early, command_mode, context, warm, &proxy);
            power::set_priority(power::Priority::Normal);
            log::write(&format!(
                "after stop: {:.1} s of audio left ({} pieces done while talking), ready in {:.2} s",
                tail.len() as f32 / SAMPLE_RATE as f32,
                pieces.len(),
                started.elapsed().as_secs_f32()
            ));
            let _ = proxy.send_event(UserEvent::Transcribed { recording, result });
        });
    }

    /// Text of the pieces already transcribed while talking (raw, for the pill).
    fn committed_text(&self) -> String {
        self.chunks.lock().unwrap().iter().filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join(" ")
    }

    /// Loads the speech model(s) in the background as soon as you start talking, so the
    /// load is done by the time the first transcription needs it.
    fn preload_models(&self) {
        let settings = self.active.clone();
        let transcriber = self.transcriber.clone();
        std::thread::spawn(move || {
            // Load the main model first so short dictations never wait behind the preview model.
            let wanted: Vec<_> = [pick_model(&settings, false), pick_model(&settings, true)].into_iter().flatten().collect();
            for m in wanted {
                if let Err(e) = transcriber.lock().unwrap().preload(&m.path(), m.engine, settings.threads) {
                    log::write(&format!("preload: {e}"));
                }
            }
        });
    }

    /// Transcribe-while-talking: at a pause (or a natural dip during long continuous speech),
    /// send the finished piece to the main model in the background. One piece at a time, so
    /// each can use the one before as a prompt.
    fn maybe_start_chunk(&mut self) {
        if !self.active.transcribe_while_talking || self.command_mode {
            return;
        }
        if self.chunk_job.as_ref().is_some_and(|j| !j.is_finished()) {
            return;
        }
        let State::Recording { rec, .. } = &self.state else { return };
        let level = self.active.silence_level;
        let end = (rec.seconds() * SAMPLE_RATE as f32) as usize;
        if end < self.chunk_start + SAMPLE_RATE * CHUNK_MIN_MS / 1000 {
            return;
        }
        let unchunked = end - self.chunk_start;
        let needed_pause = if unchunked >= SAMPLE_RATE * CHUNK_LONG_SECONDS {
            CHUNK_PAUSE_SHORT
        } else if unchunked >= SAMPLE_RATE * CHUNK_MEDIUM_SECONDS {
            CHUNK_PAUSE_MEDIUM
        } else {
            CHUNK_PAUSE
        };
        let has_pause = rec.silent_for(level).is_some_and(|q| q >= needed_pause);
        let force_split = unchunked >= SAMPLE_RATE * CHUNK_MAX_SECONDS;
        if !has_pause && !force_split {
            return;
        }
        let raw_piece = rec.snapshot_from(self.chunk_start);
        let cut = if !has_pause && force_split {
            audio::quietest_split(&raw_piece, SAMPLE_RATE * 3)
        } else {
            raw_piece.len()
        };
        let piece_end = self.chunk_start + cut;
        let piece = if self.active.trim_silence {
            audio::trim_silence(&raw_piece[..cut], level)
        } else {
            raw_piece[..cut].to_vec()
        };
        self.chunk_start = piece_end;
        if piece.len() < SAMPLE_RATE * MIN_CLIP.as_millis() as usize / 1000 {
            return;
        }
        // Abort any in-flight live preview so the chunk gets the speech engine immediately.
        self.partial_abort.store(true, std::sync::atomic::Ordering::Relaxed);
        let hints = self.context_hints();
        let early = self.early.take();
        let settings = self.active.clone();
        let transcriber = self.transcriber.clone();
        let chunks = self.chunks.clone();
        // Hold the slot now so the pieces stay in order.
        let index = {
            let mut c = chunks.lock().unwrap();
            c.push(String::new());
            c.len() - 1
        };
        self.chunk_job = Some(std::thread::spawn(move || {
            power::set_priority(power::Priority::AboveNormal);
            let prompt = piece_prompt(&hints, &chunks.lock().unwrap()[..index]);
            let started = Instant::now();
            match piece_text(&settings, &transcriber, &piece, &prompt, early) {
                Ok(text) => {
                    log::write(&format!(
                        "piece {} ({:.1} s) transcribed while talking in {:.2} s",
                        index + 1,
                        piece.len() as f32 / SAMPLE_RATE as f32,
                        started.elapsed().as_secs_f32()
                    ));
                    chunks.lock().unwrap()[index] = text;
                }
                Err(e) => log::write(&format!("piece {}: {e}", index + 1)),
            }
            power::set_priority(power::Priority::Normal);
        }));
    }

    /// Names from the screen for the prompt, once they are there.
    fn context_hints(&mut self) -> String {
        if self.context_value.is_none() {
            self.context_value = self.context.as_ref().and_then(|rx| rx.try_recv().ok());
        }
        self.context_value.as_ref().map(|c| c.keywords(HINT_CHARS)).unwrap_or_default()
    }

    /// In a short pause, transcribes what came after the last piece. When you stop there, or the
    /// pause turns out to end a piece, the text is ready or nearly so.
    fn maybe_start_early(&mut self) {
        // Without trimming, every moment of silence would make it different audio.
        if !self.active.transcribe_while_talking || !self.active.trim_silence || self.active.low_power || self.command_mode {
            return;
        }
        if self.chunk_job.as_ref().is_some_and(|j| !j.is_finished()) || self.early.as_ref().is_some_and(Early::is_running) {
            return;
        }
        let State::Recording { rec, .. } = &self.state else { return };
        let level = self.active.silence_level;
        let Some(quiet) = rec.silent_for(level).filter(|q| *q >= EARLY_PAUSE) else { return };
        let speech_end = ((rec.seconds() - quiet.as_secs_f32()).max(0.0) * SAMPLE_RATE as f32) as usize;
        // Nothing new since the last piece, or since the last early run (give or take a frame or two).
        let done = self.early.as_ref().map_or(0, |e| e.speech_end + SAMPLE_RATE / 20).max(self.chunk_start);
        if speech_end <= done {
            return;
        }
        let audio = audio::trim_silence(&rec.snapshot_from(self.chunk_start), level);
        if audio.len() < SAMPLE_RATE * MIN_CLIP.as_millis() as usize / 1000 {
            return;
        }
        let hints = self.context_hints();
        let prompt = piece_prompt(&hints, &self.chunks.lock().unwrap());
        self.early = Some(Early::start(self.active.clone(), self.transcriber.clone(), audio, prompt, speech_end));
    }

    fn on_transcribed(&mut self, result: Result<Dictation>) {
        if self.t3_pending && self.reply_to.is_none() {
            // Not sent before it is known which threads there are to send it to.
            self.t3_held = Some(result);
            return;
        }
        self.state = State::Idle;
        self.polishing = false;
        self.tray.set_status(Status::Idle);
        if std::mem::take(&mut self.retrying) {
            self.end_t3_choice();
            self.on_tried_again(result);
            return;
        }
        if let Some(thread) = self.reply_to.take() {
            self.end_t3_choice();
            match result {
                Ok(Dictation { text, .. }) => self.on_reply(thread, text),
                Err(e) => log::write(&format!("reply: {e}")),
            }
            self.unload_right_away();
            return;
        }
        match result {
            Ok(Dictation { text, command }) => {
                // A stop/send word at the end is a command, not part of the text.
                let (text, send) = match command {
                    Some(cleanup::VoiceCommand::Scratch) => {
                        // "scratch that": undo the previous paste; nothing is pasted (text is empty).
                        // Not while noting: nothing was pasted then.
                        log::write("voice command: scratch");
                        self.last_audio = None;
                        if !self.note_mode {
                            std::thread::spawn(|| {
                                if let Err(e) = insert::undo() {
                                    log::write(&e.to_string());
                                }
                            });
                        }
                        (String::new(), false)
                    }
                    Some(command) => (text, command == cleanup::VoiceCommand::Send),
                    None => (text, false),
                };
                let text = if self.active.drop_final_period && !self.command_mode { drop_final_period(&text) } else { text };
                let press_enter = send || (self.active.press_enter_after_paste && !text.is_empty());
                let words = crate::text::history::count_words(&text);
                if words > 0 {
                    crate::text::history::append(&crate::text::history::Entry {
                        time: chrono::Local::now().timestamp(),
                        seconds: self.clip_seconds,
                        words,
                        text: if self.active.keep_history { text.clone() } else { String::new() },
                        app: self.target_app.clone().filter(|_| !self.note_mode),
                    });
                    self.last_text = text.clone();
                    self.tray.set_last(&text);
                }
                self.live_text = text.clone();
                log::write(&format!("transcribed {} characters", text.chars().count()));
                self.done_label = "PASTED";
                self.last_undoable = !self.note_mode && self.active.insert_mode == InsertMode::Paste && !press_enter && !text.is_empty();
                if self.note_mode {
                    self.end_t3_choice();
                    if !text.is_empty() {
                        let path = crate::text::lab::notes_path(&self.active.lab);
                        match crate::text::lab::append_note(&path, &text) {
                            Ok(()) => {
                                self.done_label = "NOTED";
                                self.show_result_until = Some(Instant::now() + SHOW_RESULT);
                            }
                            Err(e) => {
                                log::write(&format!("voice note: {e:#}"));
                                notify("Couldn't save the note", &format!("{e:#}. \"Paste last dictation\" still has the text."));
                            }
                        }
                    }
                } else if self.active.insert_mode == InsertMode::T3 && !text.is_empty() {
                    self.on_t3_text(text);
                } else {
                    self.end_t3_choice();
                    self.show_result_until = Some(Instant::now() + SHOW_RESULT);
                    send_text(text, self.active.insert_mode, press_enter);
                }
            }
            Err(e) => {
                self.end_t3_choice();
                log::write(&e.to_string());
            }
        }
        self.unload_right_away();
    }

    /// Lab "Try again, better": transcribes the last dictation again with a larger model.
    fn try_again(&mut self) {
        if !matches!(self.state, State::Idle) || self.t3_waiting.is_some() || self.t3_sending.is_some() {
            return;
        }
        let Some(last) = &self.last_audio else {
            notify("Nothing to try again", "Dictate something first, then press the shortcut.");
            return;
        };
        let Some(model) = better_model(&last.settings, &self.settings.lab.try_again_model) else {
            notify("No larger model yet", "Download a larger model for this language on the Speech page.");
            return;
        };
        log::write(&format!("trying again with {}", model.id));
        self.active = last.settings.clone();
        self.active.model_id = model.id;
        self.target_app = last.target_app.clone();
        let samples = last.samples.clone();
        self.command_mode = false;
        self.note_mode = false;
        self.retrying = true;
        self.recording_id = self.recording_id.wrapping_add(1);
        self.state = State::Transcribing;
        self.live_text = self.last_text.clone();
        self.set_cancel_key(true);
        self.tray.set_status(Status::Transcribing);
        let (settings, transcriber, proxy, recording) = (self.active.clone(), self.transcriber.clone(), self.proxy.clone(), self.recording_id);
        std::thread::spawn(move || {
            power::set_priority(power::Priority::High);
            let warm = crate::text::polish::warm_up(&settings, false, &settings.ai_style);
            let trimmed = if settings.trim_silence { audio::trim_silence(&samples, settings.silence_level) } else { samples.to_vec() };
            let result = finish(&settings, &transcriber, &[], &trimmed, None, false, None, warm, &proxy);
            power::set_priority(power::Priority::Normal);
            let _ = proxy.send_event(UserEvent::Transcribed { recording, result });
        });
    }

    /// Swaps the last paste for the better text, or pastes it when you're in another program.
    fn on_tried_again(&mut self, result: Result<Dictation>) {
        let text = match result {
            Ok(d) if self.active.drop_final_period => drop_final_period(&d.text),
            Ok(d) => d.text,
            Err(e) => {
                log::write(&format!("try again: {e:#}"));
                notify("Trying again failed", "Your first text is still there.");
                String::new()
            }
        };
        if !text.trim().is_empty() {
            self.show_result_until = Some(Instant::now() + SHOW_RESULT);
            self.live_text = text.clone();
            if text == self.last_text {
                self.done_label = "SAME TEXT";
            } else {
                self.done_label = "REPLACED";
                let undo = self.last_undoable && crate::text::foreground::app_name() == self.target_app;
                if !undo {
                    self.done_label = "PASTED";
                }
                let mode = self.active.insert_mode;
                log::write(&format!("try again: {} characters, {}", text.chars().count(), self.done_label.to_lowercase()));
                self.last_undoable = mode == InsertMode::Paste;
                self.last_text = text.clone();
                self.tray.set_last(&text);
                if std::env::var("ME_VOICE_NO_INSERT").as_deref() != Ok("1") {
                    std::thread::spawn(move || {
                        let undone = if undo { insert::undo() } else { Ok(()) };
                        // Give the app a moment to take the old text out.
                        std::thread::sleep(Duration::from_millis(if undo { 80 } else { 0 }));
                        if let Err(e) = undone.and_then(|()| insert::insert(&text, mode, false)) {
                            log::write(&format!("try again: {e:#}"));
                        }
                    });
                }
            }
        }
        self.unload_right_away();
    }

    /// Lab "Pause music": other apps are paused exactly as long as the microphone is open.
    fn sync_music(&mut self) {
        let listening = matches!(self.state, State::Starting { .. } | State::Recording { .. });
        let pause = listening && self.active.lab.pause_music;
        if pause != self.music_paused {
            self.music_paused = pause;
            crate::speech::music::set_paused(pause);
        }
    }

    /// Speaks what a watched T3 thread is doing. Finished, questions and OK requests then
    /// listen for your answer (when that's switched on).
    fn on_watch(&mut self, event: t3_watch::WatchEvent) {
        use crate::speech::tts::{fill, Line};
        use t3_watch::WatchEvent::*;
        if !self.settings.lab.t3.is_on() {
            return;
        }
        // Any other news from a thread means its question isn't open any more.
        if let Working(t) | NeedsOk(t) | Finished(t) | Failed(t) = &event {
            self.asking.remove(&t.id);
        }
        let v = self.settings.voice.clone();
        let a = |t: &str| fill(t, &v.address);
        let (line, text, listen_to) = match &event {
            Working(t) => (Line::Working, a(&format!("{}: working on it.", t.name)), None),
            StillWorking(list) => {
                let names: Vec<&str> = list.iter().map(|t| t.name.as_str()).collect();
                let text = match names.as_slice() {
                    [] => return,
                    [one] => a(&format!("{one}: still working{{a}}.")),
                    [rest @ .., last] if names.len() <= 3 => format!("{} threads still working: {} and {last}.", names.len(), rest.join(", ")),
                    _ => format!("{} threads still working. Say status for the list.", names.len()),
                };
                (Line::StillWorking, text, None)
            }
            NeedsOk(t) => (Line::NeedsOk, format!("{} needs your OK. Please approve it in T3 Code.", t.name), None),
            Question(t, ask, thread) => {
                let (text, listen) = self.on_question(t, ask, thread.as_ref());
                (Line::Question, text, listen.then(|| t.id.clone()))
            }
            Finished(t) => (Line::Finished, a(&format!("{} is finished{{a}}. Shall I read you the answer?", t.name)), Some(t.id.clone())),
            Failed(t) => (Line::Error, format!("{} ran into an error.", t.name), None),
        };
        log::write(&format!("T3 watch: {event:?}"));
        self.speak_and_listen(line, text, listen_to);
    }

    /// Says a line; with `listen_to` set it then listens for a reply to that thread.
    fn speak_and_listen(&self, line: crate::speech::tts::Line, text: String, listen_to: Option<String>) {
        let v = &self.settings.voice;
        let proxy = self.proxy.clone();
        let listen = listen_to.filter(|_| v.listen_after_speaking);
        if !line.enabled(v) || !crate::speech::tts::installed() {
            return;
        }
        if crate::speech::dnd::is_on() {
            log::write("T3 watch: do not disturb, not spoken");
            return;
        }
        let v = v.clone();
        // Checking takes a moment, so do it off the UI thread.
        std::thread::spawn(move || {
            // Never talk into a call: hold the update until the call ends. "Still working"
            // is stale by then, so that one is dropped.
            if crate::speech::busy::in_call() {
                if line == crate::speech::tts::Line::StillWorking {
                    log::write("T3 watch: in a call, \"still working\" not spoken");
                    return;
                }
                log::write("T3 watch: in a call, waiting until it ends");
                while crate::speech::busy::in_call() {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            }
            // Don't talk over music: hold the update until it's quiet
            // (at most 10 minutes, then say it anyway so it's never lost).
            if v.wait_for_quiet && crate::speech::busy::other_audio_playing() {
                log::write("T3 watch: other audio playing, waiting for quiet");
                let started = std::time::Instant::now();
                while started.elapsed() < std::time::Duration::from_secs(600) && crate::speech::busy::other_audio_playing() {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
            crate::speech::tts::announce_text(line, text, &v, move || {
                if let Some(thread) = listen {
                    let _ = proxy.send_event(UserEvent::ListenForReply(thread));
                }
            });
        });
    }

    /// Says free text (answers to "read it", "status"...) and listens again afterwards.
    fn reply_and_listen(&self, text: String, thread: &str) {
        let v = self.settings.voice.clone();
        if !v.talk_back || !crate::speech::tts::installed() {
            return;
        }
        let proxy = self.proxy.clone();
        let listen = v.listen_after_speaking.then(|| thread.to_string());
        crate::speech::tts::say_then(text, v, move || {
            if let Some(thread) = listen {
                let _ = proxy.send_event(UserEvent::ListenForReply(thread));
            }
        });
    }

    /// Starts a short recording for a spoken reply, unless you're already dictating.
    fn listen_for_reply(&mut self, thread: String) {
        if self.t3_sending.is_some() {
            // The cancel key is still for the message on its way: listen right after it.
            let proxy = self.proxy.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(500));
                let _ = proxy.send_event(UserEvent::ListenForReply(thread));
            });
            return;
        }
        if !matches!(self.state, State::Idle) || self.t3_waiting.is_some() {
            return;
        }
        log::write("reply: listening");
        self.forced_profile = None;
        self.command_mode = false;
        self.note_mode = false;
        self.force_t3 = false;
        self.started_by = self.dictation.map(|d| d.id());
        self.reply_to = Some(thread);
        self.start_recording(true);
        if !matches!(self.state, State::Starting { .. }) {
            self.reply_to = None;
        }
    }

    /// Acts on a spoken reply: a command, or a message for the thread.
    fn on_reply(&mut self, thread: String, text: String) {
        use crate::text::speakable::{parse_reply, Reply};
        if self.check_question(&thread, &text) {
            return;
        }
        if self.on_answer(&thread, &text) {
            return;
        }
        let v = self.settings.voice.clone();
        let reply = parse_reply(&text, &v);
        log::write(&format!("reply: {reply:?}"));
        match reply {
            Reply::Read => self.fetch_answer(thread),
            Reply::More => self.read_piece(&thread),
            Reply::Repeat => {
                let last = crate::speech::tts::last_spoken().unwrap_or_else(|| "Nothing to repeat.".into());
                self.reply_and_listen(last, &thread);
            }
            Reply::Stop => crate::speech::tts::stop(),
            Reply::Status => {
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let _ = proxy.send_event(UserEvent::T3Say { thread, text: t3_watch::status_text() });
                });
            }
            Reply::End => {
                self.reading = None;
                crate::speech::tts::say(crate::speech::tts::fill("Very good{a}.", &v.address), v);
            }
            Reply::Other(message) if !message.trim().is_empty() && v.cmd_other => {
                // Anything else is your next message to the same thread.
                self.reading = None;
                self.reply_to_thread(&thread, message);
            }
            Reply::Other(_) => {}
        }
    }

    /// The answer asked for with "read it" is there: read its first piece.
    fn on_t3_answer(&mut self, thread: String, text: Option<String>) {
        use crate::text::speakable::{chunks, speakable};
        match text {
            Some(answer) => {
                self.reading = Some((thread.clone(), chunks(&speakable(&answer), 400), 0));
                self.read_piece(&thread);
            }
            None => self.reply_and_listen("There's no answer to read yet.".into(), &thread),
        }
    }

    fn read_piece(&mut self, thread: &str) {
        if let Some((t, pieces, next)) = self.reading.as_mut() {
            if let Some(piece) = pieces.get(*next).cloned() {
                *next += 1;
                let more = *next < pieces.len();
                let thread = t.clone();
                let text = if more && self.settings.voice.cmd_more { format!("{piece} Say more for the rest.") } else { piece };
                self.reply_and_listen(text, &thread);
                return;
            }
        }
        self.reply_and_listen("That's all of it.".into(), thread);
    }

    /// Paste the last dictation again, with the current insert mode.
    fn paste_last(&mut self) {
        if self.last_text.is_empty() {
            return;
        }
        let text = self.last_text.clone();
        let mode = match self.settings.insert_mode {
            InsertMode::T3 if !self.settings.lab.t3.is_on() => InsertMode::Type,
            mode => mode,
        };
        self.last_undoable = false;
        std::thread::spawn(move || {
            if let Err(e) = insert::insert(&text, mode, false) {
                log::write(&e.to_string());
            }
        });
    }

    /// Copy the last dictation to the clipboard.
    fn copy_last(&mut self) {
        if self.last_text.is_empty() {
            return;
        }
        match arboard::Clipboard::new().and_then(|mut c| c.set_text(self.last_text.clone())) {
            Ok(()) => log::write("copied last dictation"),
            Err(e) => log::write(&format!("copy: {e}")),
        }
    }

    /// Open the "Fix last dictation" window with the last dictation.
    fn fix_last(&mut self) {
        if !self.last_text.is_empty() {
            crate::ui::fix_window::spawn(&self.last_text);
        }
    }

    fn unload_deadline(&self) -> Option<Instant> {
        let minutes = self.settings.unload_after_minutes;
        // Low-power mode keeps the model loaded: loading it again is slow on such machines.
        if self.settings.low_power && minutes != 0 {
            return None;
        }
        if minutes <= 0 || !matches!(self.state, State::Idle) {
            return None;
        }
        idle_deadline(&self.transcriber, Duration::from_secs(minutes as u64 * 60))
    }

    fn unload_if_idle(&mut self) {
        if self.unload_deadline().is_some_and(|d| Instant::now() >= d) {
            self.last_audio = None;
            if let Ok(mut t) = self.transcriber.try_lock() {
                let models = t.take_models();
                // Freeing a few hundred MB takes a moment.
                std::thread::spawn(move || drop(models));
            }
        }
    }

    /// Sleep until the next event, or until the model should be unloaded.
    /// The pill exists only while dictating and briefly afterwards.
    fn update_overlay(&mut self, target: &tao::event_loop::EventLoopWindowTarget<UserEvent>) {
        let showing_result = self.show_result_until.is_some_and(|t| Instant::now() < t);
        let (phase, levels) = match &self.state {
            State::Recording { rec, .. } => (Phase::Listening, rec.levels(overlay::BARS)),
            State::Transcribing if self.polishing => {
                (Phase::Polishing(self.active.ai_provider == AiProvider::ClaudeCli), vec![0.0; overlay::BARS])
            }
            State::Transcribing => (Phase::Transcribing, vec![0.0; overlay::BARS]),
            State::Idle if self.t3_waiting.is_some() => {
                let left = self.t3_waiting.as_ref().map_or(0, |(_, d)| d.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as u32);
                (Phase::Choosing(left), vec![0.0; overlay::BARS])
            }
            State::Idle if self.t3_sending.is_some() => {
                let left = self.t3_sending.as_ref().map_or(0, |(_, at)| at.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as u32);
                (Phase::Sending(left), vec![0.0; overlay::BARS])
            }
            State::Idle if showing_result => (Phase::Done, vec![0.0; overlay::BARS]),
            State::Idle | State::Starting { .. } => {
                if let Some(o) = self.overlay.as_mut() {
                    o.hide();
                }
                self.show_result_until = None;
                return;
            }
        };
        if let Some(o) = self.overlay.as_mut() {
            o.show(target);
        } else {
            self.overlay = Overlay::open(target);
        }
        let mut badge = if self.note_mode { Some("Note".to_string()) } else { self.active_profile.clone() };
        if !self.t3_selection.is_empty() {
            badge = Some(badge.map_or_else(|| "+ selection".to_string(), |b| format!("{b} + selection")));
        }
        if let Some(o) = self.overlay.as_mut() {
            o.set_badge(badge);
            o.set_done_label(self.done_label);
            o.set_countdown(self.countdown);
            // Nothing is highlighted until a number key is pressed.
            if let Some((rows, new)) = &self.t3_rows {
                o.set_threads(rows.clone(), (rows.len() == 1).then_some(0), *new);
            } else if self.t3_new {
                o.set_threads(self.t3_projects.iter().map(|p| p.title.clone()).collect(), self.t3_picked.then_some(self.t3_project), true);
            } else {
                o.set_threads(self.t3_threads.iter().map(apps::T3Thread::label).collect(), self.t3_picked.then_some(self.t3_choice), false);
            }
            o.update(phase, levels, &self.live_text);
        }
        if phase == Phase::Listening {
            self.maybe_start_chunk();
            self.maybe_start_early();
            self.maybe_start_partial();
        }
    }

    /// Stops a tap-started dictation after the chosen seconds of silence, and sets the
    /// countdown shown in the pill during the last seconds. Runs on the frame tick.
    fn check_auto_stop(&mut self) {
        let level = self.active.silence_level;
        if self.reply_to.is_some() {
            // A spoken reply: stop 1.5 s after you finish, or when you say nothing at all.
            if let State::Recording { rec, .. } = &self.state {
                let done = match rec.silent_for(level) {
                    Some(quiet) => quiet.as_secs_f32() >= 1.5,
                    None => rec.seconds() >= self.settings.voice.answer_wait_seconds as f32,
                };
                if done {
                    log::write("reply: stopped listening");
                    self.stop_recording();
                }
            }
            return;
        }
        let limit = self.active.auto_stop_seconds as f32;
        let State::Recording { rec, latched: true, .. } = &self.state else {
            self.countdown = None;
            return;
        };
        let (left, quiet) = match rec.silent_for(level) {
            Some(quiet) if limit > 0.0 => (limit - quiet.as_secs_f32(), quiet.as_secs_f32()),
            _ => (f32::MAX, 0.0),
        };
        if left <= 0.0 {
            log::write("stopped after silence");
            self.stop_recording();
            return;
        }
        // Only once you have actually gone quiet for a moment, so the words stay visible
        // while you talk (also when the limit is no longer than the countdown).
        self.countdown = (left <= overlay::COUNTDOWN_SECONDS && quiet >= 0.5).then_some(left);
    }

    /// Live transcription: re-transcribe what was said so far, one run at a time.
    fn maybe_start_partial(&mut self) {
        let State::Recording { rec, .. } = &self.state else { return };
        let seconds = rec.seconds();
        if self.partial_running || seconds - self.partial_seconds < self.partial_interval {
            return;
        }
        // The piece that ends up in the text goes first; the preview waits for it.
        if self.chunk_job.as_ref().is_some_and(|j| !j.is_finished()) || self.early.as_ref().is_some_and(Early::is_running) {
            return;
        }
        // Nothing new to recognise while you're silent: skip the work.
        if !rec.has_sound(self.active.silence_level) {
            return;
        }
        // Only what came after the pieces already done, and only the last few seconds of
        // that: enough for the newest words, and fast even when you talk long.
        let window = if self.active.low_power { PARTIAL_WINDOW_SECONDS_LOW_POWER } else { PARTIAL_WINDOW_SECONDS };
        let total = (seconds * SAMPLE_RATE as f32) as usize;
        let from = self.chunk_start.max(total.saturating_sub(SAMPLE_RATE * window));
        let samples = rec.snapshot_from(from);
        let min_clip = SAMPLE_RATE * MIN_CLIP.as_millis() as usize / 1000;
        if samples.len() < min_clip {
            return;
        }
        self.partial_running = true;
        self.partial_count += 1;
        self.partial_seconds = seconds;
        let abort = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.partial_abort = abort.clone();
        let settings = self.active.clone();
        let recording = self.recording_id;
        let transcriber = self.transcriber.clone();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let samples = if settings.trim_silence {
                audio::trim_silence(&samples, settings.silence_level)
            } else {
                samples
            };
            // Just after a piece was cut off it's only silence: nothing new to show (and
            // Whisper would make up words).
            if samples.len() < min_clip || !audio::has_sound_at(&samples, SAMPLE_RATE as u32, settings.silence_level.min(audio::DEFAULT_SILENCE_LEVEL)) {
                let _ = proxy.send_event(UserEvent::Partial { recording, text: String::new(), took: Duration::ZERO });
                return;
            }
            power::set_priority(power::Priority::AboveNormal);
            let started = Instant::now();
            let text = match transcribe(&settings, &transcriber, &samples, true, Some(abort.clone())) {
                Ok(text) => text,
                Err(e) => {
                    log::write(&format!("live preview: {e}"));
                    String::new()
                }
            };
            if !abort.load(std::sync::atomic::Ordering::Relaxed) {
                power::set_priority(power::Priority::Normal);
            }
            let _ = proxy.send_event(UserEvent::Partial { recording, text, took: started.elapsed() });
        });
    }

    fn on_partial(&mut self, recording: u64, text: String, took: Duration) {
        if !finish_preview(self.recording_id, recording, &mut self.partial_running) {
            return;
        }
        // Never keep the computer busy non-stop: wait at least twice as long as a run took.
        let base = if self.active.low_power { PARTIAL_EVERY_SECONDS_LOW_POWER } else { PARTIAL_EVERY_SECONDS };
        self.partial_interval = base.max(took.as_secs_f32() * 2.0);
        // Show the pieces already done before the live words.
        let committed = self.committed_text();
        let join = |rest: String| match (committed.is_empty(), rest.is_empty()) {
            (true, _) => rest,
            (false, true) => committed.clone(),
            (false, false) => format!("{committed} {rest}"),
        };
        if !matches!(self.state, State::Recording { .. }) {
            return;
        }
        let command = cleanup::voice_command(&text, &self.active).filter(|(c, _)| *c != cleanup::VoiceCommand::Scratch);
        if let Some((command, rest)) = command {
            log::write(&format!("voice command: {command:?}"));
            self.live_text = join(rest);
            self.stop_recording();
        } else if !text.trim().is_empty() {
            self.live_text = join(text);
        }
    }

    fn next_wake(&self) -> ControlFlow {
        if matches!(self.state, State::Recording { .. } | State::Transcribing) || self.t3_waiting.is_some() || self.t3_sending.is_some() {
            return ControlFlow::WaitUntil(Instant::now() + FRAME);
        }
        if let Some(until) = self.show_result_until {
            return ControlFlow::WaitUntil(until.max(Instant::now()));
        }
        let update = self.settings.auto_update.then_some(self.next_update_check);
        match self.unload_deadline().into_iter().chain(update).min() {
            Some(deadline) => ControlFlow::WaitUntil(deadline.max(Instant::now())),
            None => ControlFlow::Wait,
        }
    }

    /// Checks GitHub for a newer release and downloads it, on a worker thread.
    fn check_for_update(&mut self, manual: bool) {
        self.next_update_check = Instant::now() + UPDATE_EVERY;
        if self.update_running || self.pending_install.is_some() {
            return;
        }
        self.update_running = true;
        self.update_manual = manual;
        self.tray.set_updating(true);
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = match update::check() {
                Ok(None) => UpdateResult::UpToDate,
                Ok(Some(release)) if update::can_install(&release) => match update::download(&release) {
                    Ok(installer) => UpdateResult::Ready { version: release.version, installer },
                    Err(e) => UpdateResult::Failed(format!("{e:#}")),
                },
                Ok(Some(release)) => UpdateResult::Available { version: release.version },
                Err(e) => UpdateResult::Failed(format!("{e:#}")),
            };
            let _ = proxy.send_event(UserEvent::Update(result));
        });
    }

    fn on_update(&mut self, result: UpdateResult) {
        self.update_running = false;
        self.tray.set_updating(false);
        let current = update::CURRENT;
        match result {
            UpdateResult::UpToDate => {
                log::write("update: up to date");
                if self.update_manual {
                    notify("You're up to date", &format!("me-voice {current} is the latest version."));
                }
            }
            UpdateResult::Ready { version, installer } => {
                log::write(&format!("update: {version} downloaded"));
                notify(&format!("Updating to me-voice {version}"), "me-voice restarts in a moment. Your settings are kept.");
                self.pending_install = Some(installer);
            }
            UpdateResult::Available { version } => {
                log::write(&format!("update: {version} available"));
                notify(&format!("me-voice {version} is available"), &format!("Download it from {}", update::releases_page()));
            }
            UpdateResult::Failed(e) => {
                log::write(&format!("update check failed: {e}"));
                if self.update_manual {
                    notify("Couldn't check for updates", &e);
                }
            }
        }
    }

    /// Runs the downloaded installer, which closes this app and starts the new version.
    fn install_update(&mut self) {
        let Some(installer) = self.pending_install.take() else { return };
        match update::install(&installer) {
            Ok(()) => {
                log::write("update: installing");
                self.quit_requested = true;
            }
            Err(e) => {
                log::write(&format!("update install failed: {e:#}"));
                notify("Update failed", &format!("{e:#}"));
            }
        }
    }
}

/// A desktop notification; failures only go to the log.
/// Switches do not disturb from the shortcut and says so in a notification (never out loud).
fn toggle_dnd() {
    match crate::speech::dnd::toggle() {
        Ok(on) => {
            crate::speech::tts::stop();
            log::write(&format!("do not disturb {}", if on { "on" } else { "off" }));
            if on {
                notify("Do not disturb on", "me-voice stays quiet until you switch it off.");
            } else {
                notify("Do not disturb off", "me-voice talks again.");
            }
        }
        Err(e) => notify("Could not switch do not disturb", &e.to_string()),
    }
}

/// Lab "Read selection aloud": copies the selected text and reads it with the Kokoro voice.
fn read_selection(voice: crate::settings::VoiceSettings) {
    use crate::speech::tts;
    if !tts::installed() {
        notify("The voice isn't downloaded yet", "Download Kokoro on the Voice page first.");
        return;
    }
    if crate::speech::dnd::is_on() {
        notify("Do not disturb is on", "Switch it off to have text read aloud.");
        return;
    }
    std::thread::spawn(move || {
        use crate::text::speakable::{chunks, speakable};
        let result = insert::copy_selection().and_then(|text| {
            let pieces = chunks(&speakable(&text), 250);
            if pieces.is_empty() {
                notify("Nothing to read", "Select some text first, then press the shortcut.");
                return Ok(());
            }
            tts::read_aloud(pieces, &voice)
        });
        if let Err(e) = result {
            log::write(&format!("read aloud: {e:#}"));
            notify("Couldn't read the text", &format!("{e:#}"));
        }
    });
}

fn notify(title: &str, body: &str) {
    if let Err(e) = notify_rust::Notification::new().summary(title).body(body).appname("me-voice").show() {
        log::write(&format!("notification failed: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAP: Duration = Duration::from_millis(100);
    const HOLD: Duration = Duration::from_millis(500);
    const THRESHOLD: Duration = Duration::from_millis(300);

    fn recording(latched: bool, held_for: Duration) -> Stage {
        Stage::Recording { latched, held_for }
    }

    #[test]
    fn late_preview_cannot_complete_a_new_recordings_preview() {
        let mut running = true;
        assert!(!finish_preview(2, 1, &mut running));
        assert!(running);
        assert!(finish_preview(2, 2, &mut running));
        assert!(!running);
    }

    #[test]
    fn hold_or_tap_tap_latches_and_next_press_stops() {
        let mode = HotkeyMode::HoldOrTap;
        assert_eq!(decide(mode, Stage::Idle, HotKeyState::Pressed, THRESHOLD), Step::Start);
        assert_eq!(decide(mode, recording(false, TAP), HotKeyState::Released, THRESHOLD), Step::Latch);
        assert_eq!(decide(mode, recording(true, TAP), HotKeyState::Pressed, THRESHOLD), Step::Stop);
        assert_eq!(decide(mode, recording(true, TAP), HotKeyState::Released, THRESHOLD), Step::Nothing);
    }

    #[test]
    fn hold_or_tap_holding_then_releasing_stops() {
        assert_eq!(decide(HotkeyMode::HoldOrTap, recording(false, HOLD), HotKeyState::Released, THRESHOLD), Step::Stop);
    }

    #[test]
    fn hold_only_release_always_stops_and_never_latches() {
        let mode = HotkeyMode::HoldOnly;
        assert_eq!(decide(mode, Stage::Idle, HotKeyState::Pressed, THRESHOLD), Step::Start);
        assert_eq!(decide(mode, recording(false, TAP), HotKeyState::Released, THRESHOLD), Step::Stop);
        assert_eq!(decide(mode, recording(false, HOLD), HotKeyState::Released, THRESHOLD), Step::Stop);
    }

    #[test]
    fn tap_only_press_toggles_and_release_is_ignored() {
        let mode = HotkeyMode::TapOnly;
        assert_eq!(decide(mode, Stage::Idle, HotKeyState::Pressed, THRESHOLD), Step::Start);
        assert_eq!(decide(mode, recording(true, HOLD), HotKeyState::Pressed, THRESHOLD), Step::Stop);
        assert_eq!(decide(mode, recording(true, HOLD), HotKeyState::Released, THRESHOLD), Step::Nothing);
        assert_eq!(decide(mode, recording(false, HOLD), HotKeyState::Released, THRESHOLD), Step::Nothing);
    }

    #[test]
    fn presses_while_busy_do_nothing() {
        for mode in [HotkeyMode::HoldOrTap, HotkeyMode::HoldOnly, HotkeyMode::TapOnly] {
            assert_eq!(decide(mode, Stage::Busy, HotKeyState::Pressed, THRESHOLD), Step::Nothing);
            assert_eq!(decide(mode, Stage::Busy, HotKeyState::Released, THRESHOLD), Step::Nothing);
        }
    }
}

/// Minutes between "still working" lines, read by the T3 watcher thread.
static STILL_EVERY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(2);

/// Inserts the text on its own thread: pasting waits for keys to be released and for the
/// target app, and the event loop (the card) must keep running meanwhile.
/// ME_VOICE_NO_INSERT=1: don't paste (stress tests must not type into other windows).
fn send_text(text: String, mode: InsertMode, press_enter: bool) {
    if std::env::var("ME_VOICE_NO_INSERT").as_deref() == Ok("1") {
        return;
    }
    std::thread::spawn(move || {
        if let Err(e) = insert::insert(&text, mode, press_enter) {
            log::write(&e.to_string());
        }
    });
}
