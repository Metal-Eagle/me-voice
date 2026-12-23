//! User settings, stored as `settings.json` in the OS config folder.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InsertMode {
    Paste,
    Type,
    /// Sends the text to the T3 Code thread opened last, as its next message.
    T3,
}

/// How the dictation shortcut starts and stops listening.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HotkeyMode {
    /// Tap to latch on, or hold and release to stop.
    #[default]
    HoldOrTap,
    /// Hold to talk; releasing always stops.
    HoldOnly,
    /// Press to start, press again to stop; releasing does nothing.
    TapOnly,
}

/// Where AI clean-up and Command Mode send the text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AiProvider {
    #[default]
    Off,
    /// An OpenAI-compatible server such as Ollama or LM Studio (localhost unless allowed).
    Local,
    /// The Claude CLI (`claude -p`): the text goes to Anthropic.
    ClaudeCli,
}

/// How much of the screen is read as context for a dictation. Never stored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContextLevel {
    #[default]
    Off,
    /// The program name and the window title.
    Window,
    /// Also the selected text, or the text of the field you type in.
    Text,
}

/// What an extra shortcut does when pressed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ShortcutAction {
    /// Dictate using the named profile, like the dictation shortcut.
    Dictate { profile: String },
    /// Dictate and send the text to T3 Code, whatever program is in front.
    DictateToT3,
    PasteLast,
    FixLast,
    /// Opens the paragraph window; pressed again it locks in the line and starts the next.
    Paragraph,
    /// Copies the selected text, listens for an instruction and replaces the selection
    /// with the AI's answer.
    Command,
    /// Switches do not disturb on or off: me-voice stops talking until it's switched off.
    DoNotDisturb,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtraShortcut {
    pub hotkey: String,
    pub action: ShortcutAction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub hotkey: String,
    pub hotkey_mode: HotkeyMode,
    /// Shortcuts for other actions (profiles, paste last, fix last).
    pub extra_shortcuts: Vec<ExtraShortcut>,
    pub cancel_key: String,
    pub hold_threshold_ms: u64,
    pub model_id: String,
    /// Model for the live preview while you talk; empty = same as `model_id`.
    pub preview_model_id: String,
    pub language: String,
    /// Microphone name; `None` = system default.
    pub microphone: Option<String>,
    pub insert_mode: InsertMode,
    /// Minutes of idle time before the model is unloaded. 0 = right away, negative = never.
    pub unload_after_minutes: i64,
    /// For slower computers: keeps the model loaded, updates the live text less often,
    /// skips the AI polish and doesn't prepare the voice while you talk.
    pub low_power: bool,
    /// Transcribe finished sentences during pauses while you talk, so only the last
    /// bit is left when you stop.
    pub transcribe_while_talking: bool,
    /// CPU threads for speech recognition; 0 = automatic.
    pub threads: u32,
    pub sounds: bool,
    /// Talk back: the Kokoro voice, what it says and what you can say back (Voice page).
    pub voice: VoiceSettings,
    /// Save the text of each dictation in the History page (numbers are always kept).
    pub keep_history: bool,
    /// Your typing speed, used for "time saved" on the dashboard.
    pub typing_wpm: u32,
    pub start_at_login: bool,
    /// Download and install new releases from GitHub by itself.
    pub auto_update: bool,
    pub remove_fillers: bool,
    pub spoken_formatting: bool,
    /// Voice commands at the end of a dictation: stop words stop listening, send words
    /// also press Enter after pasting. Comma-separated.
    pub voice_commands: bool,
    pub stop_words: String,
    pub send_words: String,
    /// Press Enter after pasting, for every dictation (the send word does it once).
    pub press_enter_after_paste: bool,
    /// Remove the full stop at the end of a dictation ("..." is kept).
    pub drop_final_period: bool,
    /// Per-app profiles: each changes only the settings it lists.
    pub profiles: Vec<Profile>,
    /// Cut quiet parts from the start and end, and shorten long pauses, before transcribing.
    pub trim_silence: bool,
    /// Stop by itself after this many seconds of silence (only after a tap to start). 0 = off.
    pub auto_stop_seconds: u32,
    /// Quieter than this counts as silence (0.0 to 1.0, same scale as the sound wave).
    pub silence_level: f32,
    /// Paragraph window: start a new line after this many seconds of silence. 0 = off.
    pub paragraph_pause_seconds: f32,
    pub ai_provider: AiProvider,
    /// Polish every dictation with the AI (when a provider is set).
    pub ai_polish: bool,
    /// What the AI should do with a dictation, e.g. "fix grammar, keep my words".
    pub ai_style: String,
    /// Base URL of the local server, e.g. `http://localhost:11434/v1`.
    pub ai_url: String,
    pub ai_model: String,
    /// Allow an `ai_url` that is not on this computer.
    pub ai_allow_remote: bool,
    /// Model alias passed to `claude --model`, e.g. `haiku`.
    pub claude_model: String,
    /// Give up on the AI after this many seconds and paste the text without it.
    pub ai_timeout_seconds: u32,
    pub context: ContextLevel,
    /// Also use the clipboard text as context.
    pub context_clipboard: bool,
    /// Send the context to Claude too (local servers always get it).
    pub context_to_claude: bool,
    /// Start text sent to T3 Code with `$me `, so T3 doesn't tell the agent the message came
    /// through its tools instead of from you (T3 skips that note for `$word` messages).
    pub t3_send_as_me: bool,
    /// Experiments on the Lab page.
    #[serde(deserialize_with = "lab_or_default")]
    pub lab: LabSettings,
}

/// The Lab page: experiments, all off until you switch them on. They come and go, so this
/// section is read on its own: whatever is in it can never reset the other settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LabSettings {
    /// "camel case user name" becomes `userName`.
    pub code_words: bool,
    /// Boost soft speech before it is transcribed.
    pub quiet_voice: bool,
    /// Find the pauses in the sound of a noisy or soft microphone.
    pub weak_mic: bool,
    /// End with "as an email", "as a list" or "in English" and the AI rewrites the text.
    pub say_format: bool,
    /// Pause what other apps play while you dictate.
    pub pause_music: bool,
    pub voice_notes: bool,
    pub voice_notes_hotkey: String,
    /// Markdown file for voice notes; empty = "me-voice notes.md" in Documents.
    pub notes_file: String,
    pub read_aloud: bool,
    pub read_aloud_hotkey: String,
    pub try_again: bool,
    pub try_again_hotkey: String,
    /// Model for "try again"; empty = the largest downloaded one.
    pub try_again_model: String,
    /// The AI page: clean-up, commands on selected text and screen context. `None` = never
    /// chosen: `Settings::load` then switches it on when the AI is already in use.
    pub ai: Option<bool>,
    pub t3: T3Settings,
}

/// The T3 Code page, behind its own switch on the Lab page. Every extra can be switched off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct T3Settings {
    /// `None` = never chosen: `Settings::load` then switches it on when T3 Code is already in use.
    pub on: Option<bool>,
    /// Report on every thread, not only the ones you sent something to. Reads T3's database all day.
    pub follow_all: bool,
    /// Read out the options of a question and take "option two" as the answer.
    pub read_options: bool,
    /// "To Webshop: ..." picks the project or thread by name.
    pub say_where: bool,
    /// Send the selected text along.
    pub take_selection: bool,
    /// "New chat in a worktree", "new chat with opus", "new chat in Webshop".
    pub chat_options: bool,
    /// "What did I miss" is answered instead of sent.
    pub briefing: bool,
    /// Wait three seconds before sending; the cancel key stops it.
    pub cancel_window: bool,
    /// Show the usage limits and warn when one is nearly used up.
    pub usage: bool,
    /// "Hold on, ..." reaches a running agent right away instead of as its next turn.
    pub steer: bool,
    /// "To all: ..." goes to every thread that is working.
    pub send_to_all: bool,
    /// Offer threads on linked machines (needs the connection to T3 Code).
    pub machines: bool,
}

impl Default for T3Settings {
    fn default() -> Self {
        Self {
            on: None,
            follow_all: false,
            read_options: true,
            say_where: true,
            take_selection: true,
            chat_options: true,
            briefing: true,
            cancel_window: true,
            usage: true,
            steer: true,
            send_to_all: true,
            machines: true,
        }
    }
}

impl T3Settings {
    pub fn is_on(&self) -> bool {
        self.on == Some(true)
    }
}

/// What a Lab shortcut does. Not a `ShortcutAction`: an action this version doesn't know would
/// make the whole settings file unreadable, and experiments get removed again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabAction {
    VoiceNote,
    ReadAloud,
    TryAgain,
}

impl LabAction {
    pub const ALL: [LabAction; 3] = [LabAction::VoiceNote, LabAction::ReadAloud, LabAction::TryAgain];
}

impl LabSettings {
    pub fn ai_on(&self) -> bool {
        self.ai == Some(true)
    }

    pub fn hotkey(&self, action: LabAction) -> &str {
        match action {
            LabAction::VoiceNote => &self.voice_notes_hotkey,
            LabAction::ReadAloud => &self.read_aloud_hotkey,
            LabAction::TryAgain => &self.try_again_hotkey,
        }
    }

    pub fn set_hotkey(&mut self, action: LabAction, hotkey: String) {
        match action {
            LabAction::VoiceNote => self.voice_notes_hotkey = hotkey,
            LabAction::ReadAloud => self.read_aloud_hotkey = hotkey,
            LabAction::TryAgain => self.try_again_hotkey = hotkey,
        }
    }

    /// The shortcuts of the experiments that are on and have one.
    pub fn shortcuts(&self) -> Vec<(String, LabAction)> {
        let on = |action| match action {
            LabAction::VoiceNote => self.voice_notes,
            LabAction::ReadAloud => self.read_aloud,
            LabAction::TryAgain => self.try_again,
        };
        let used = LabAction::ALL.into_iter().filter(|a| on(*a) && !self.hotkey(*a).is_empty());
        used.map(|a| (self.hotkey(a).to_string(), a)).collect()
    }
}

fn lab_or_default<'de, D: serde::Deserializer<'de>>(d: D) -> Result<LabSettings, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// A named set of setting changes for some apps (see `profiles::effective`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Profile {
    pub name: String,
    /// Lower-case program names, e.g. `ms-teams.exe`.
    pub apps: Vec<String>,
    pub overrides: ProfileOverrides,
}

/// Settings a profile changes. `None` means "same as Default".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProfileOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insert_mode: Option<InsertMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub press_enter_after_paste: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drop_final_period: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remove_fillers: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spoken_formatting: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_polish: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_style: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey: "F5".into(),
            hotkey_mode: HotkeyMode::default(),
            extra_shortcuts: Vec::new(),
            cancel_key: "Escape".into(),
            hold_threshold_ms: 300,
            model_id: "futo-en-244".into(),
            preview_model_id: "futo-en-39".into(),
            language: "en".into(),
            microphone: None,
            insert_mode: InsertMode::Paste,
            unload_after_minutes: 5,
            low_power: false,
            transcribe_while_talking: true,
            threads: 0,
            sounds: true,
            voice: VoiceSettings::default(),
            keep_history: true,
            typing_wpm: 40,
            start_at_login: false,
            auto_update: true,
            remove_fillers: true,
            spoken_formatting: true,
            voice_commands: true,
            stop_words: "stop".into(),
            send_words: "enter, send".into(),
            press_enter_after_paste: false,
            drop_final_period: false,
            profiles: Vec::new(),
            trim_silence: true,
            auto_stop_seconds: 2,
            silence_level: crate::speech::audio::DEFAULT_SILENCE_LEVEL,
            paragraph_pause_seconds: 1.5,
            ai_provider: AiProvider::Off,
            ai_polish: true,
            ai_style: "Fix grammar, punctuation and capitalisation. Keep my words and meaning.".into(),
            ai_url: "http://localhost:11434/v1".into(),
            ai_model: "qwen2.5:3b".into(),
            ai_allow_remote: false,
            claude_model: "haiku".into(),
            ai_timeout_seconds: 10,
            context: ContextLevel::Off,
            context_clipboard: false,
            context_to_claude: false,
            t3_send_as_me: true,
            lab: LabSettings::default(),
        }
    }
}

fn dirs() -> ProjectDirs {
    ProjectDirs::from("", "", "me-voice").expect("no home directory found")
}

/// The app used to be called mc-voice. Moves its settings, history and models folders
/// to the me-voice names (once, when the new ones don't exist yet). The tray app also
/// swaps the old start-at-login entry (`login::replace_old_entry`). A move fails harmlessly while the old app is
/// still running; it is tried again on the next start.
pub fn migrate_from_mc_voice() {
    if home_override().is_some() {
        return;
    }
    let Some(old) = ProjectDirs::from("", "", "mc-voice") else { return };
    let new = dirs();
    // The app's own folder, e.g. %APPDATA%\mc-voice, which also holds the -dev variants.
    let root = |p: &Path, name: &str| p.ancestors().find(|a| a.file_name().is_some_and(|n| n == name)).map(Path::to_path_buf);
    let mut notes = Vec::new();
    for (from, to) in [(old.config_dir(), new.config_dir()), (old.data_local_dir(), new.data_local_dir())] {
        let (Some(from), Some(to)) = (root(from, "mc-voice"), root(to, "me-voice")) else { continue };
        if from.exists() && !to.exists() {
            match fs::rename(&from, &to) {
                Ok(()) => notes.push(format!("moved {} to {}", from.display(), to.display())),
                Err(e) => notes.push(format!("could not move {}: {e}", from.display())),
            }
        }
    }
    // Log only after the moves: writing the log first would create the new folder.
    notes.iter().for_each(|n| crate::app::log::write(n));
}

/// Optional override: `ME_VOICE_HOME` puts settings, models, history and the log in one
/// folder (portable install, or testing without touching your real settings).
fn home_override() -> Option<PathBuf> {
    std::env::var_os("ME_VOICE_HOME").filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Development mode: a separate instance with its own settings, history, log, lock and
/// sockets, so it can run next to the normal app. On for debug builds and with `--dev`;
/// `ME_VOICE_DEV=0` turns it off, `ME_VOICE_DEV=1` turns it on.
pub fn is_dev() -> bool {
    static DEV: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DEV.get_or_init(|| match std::env::var("ME_VOICE_DEV").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => cfg!(debug_assertions) || std::env::args().any(|a| a == "--dev"),
    })
}

/// Added to folder, lock and socket names in development mode.
pub fn instance_suffix() -> &'static str {
    if is_dev() { "-dev" } else { "" }
}

fn with_suffix(dir: PathBuf) -> PathBuf {
    let name = format!("{}{}", dir.file_name().unwrap_or_default().to_string_lossy(), instance_suffix());
    dir.with_file_name(name)
}

pub fn config_dir() -> PathBuf {
    with_suffix(home_override().map(|h| h.join("config")).unwrap_or_else(|| dirs().config_dir().to_path_buf()))
}

/// History, log and lock files.
pub fn data_dir() -> PathBuf {
    with_suffix(base_data_dir())
}

fn base_data_dir() -> PathBuf {
    home_override().map(|h| h.join("data")).unwrap_or_else(|| dirs().data_local_dir().to_path_buf())
}

/// Shared by the normal and the development instance, so models download only once.
pub fn models_dir() -> PathBuf {
    base_data_dir().join("models")
}

fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

impl Settings {
    /// Loads settings, falling back to defaults when the file is missing or broken.
    pub fn load() -> Self {
        fs::read_to_string(settings_path())
            .ok()
            .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
            .unwrap_or_default()
            .with_t3_choice()
            .with_ai_choice()
    }

    /// Whoever already sends dictations to T3 Code keeps that after the update that put T3 Code
    /// behind a switch.
    fn with_t3_choice(mut self) -> Self {
        let in_use = cfg!(windows)
            && (self.extra_shortcuts.iter().any(|e| e.action == ShortcutAction::DictateToT3)
                || self.profiles.iter().any(|p| p.overrides.insert_mode == Some(InsertMode::T3)));
        self.lab.t3.on.get_or_insert(in_use);
        self
    }

    /// Whoever already uses the AI or the screen context keeps it after the update that moved
    /// them to the Lab.
    fn with_ai_choice(mut self) -> Self {
        let in_use = self.ai_provider != AiProvider::Off || self.context != ContextLevel::Off || self.context_clipboard;
        self.lab.ai.get_or_insert(in_use);
        self
    }

    pub fn save(&self) -> Result<()> {
        write_json(&settings_path(), self)
    }
}

/// Writes a settings file in one go, so the other process never reads half of it. A file that
/// is there but can't be read (a typo made by hand) was loaded as empty: it is kept as
/// `<name>.broken` instead of being lost.
pub fn write_json<T: Serialize + serde::de::DeserializeOwned>(path: &Path, value: &T) -> Result<()> {
    let named = |extra: &str| path.with_file_name(format!("{}{extra}", path.file_name().unwrap_or_default().to_string_lossy()));
    let write = || -> Result<()> {
        fs::create_dir_all(path.parent().unwrap())?;
        let json = serde_json::to_string_pretty(value)?;
        if fs::read_to_string(path).is_ok_and(|old| !old.trim().is_empty() && serde_json::from_str::<T>(&old).is_err()) {
            fs::copy(path, named(".broken"))?;
        }
        let partial = named(&format!(".{}.tmp", std::process::id()));
        fs::write(&partial, &json)?;
        if fs::rename(&partial, path).is_err() {
            // Held open by another program, such as a virus scanner.
            let _ = fs::remove_file(&partial);
            fs::write(path, json)?;
        }
        Ok(())
    };
    write().with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t3_send_as_me_is_on_by_default_and_for_old_settings_files() {
        assert!(Settings::default().t3_send_as_me);
        assert!(serde_json::from_str::<Settings>("{\"hotkey\":\"F6\"}").unwrap().t3_send_as_me);
        assert!(!serde_json::from_str::<Settings>("{\"t3SendAsMe\":false}").unwrap().t3_send_as_me);
    }

    #[test]
    fn lab_settings_never_reset_the_others() {
        // An older file without a Lab, an experiment that is gone, and a value of the wrong type.
        for lab in ["", ",\"lab\":{\"goneExperiment\":{\"a\":1},\"codeWords\":true}", ",\"lab\":{\"codeWords\":\"maybe\"}", ",\"lab\":7"] {
            let s: Settings = serde_json::from_str(&format!("{{\"hotkey\":\"F6\"{lab}}}")).unwrap();
            assert_eq!(s.hotkey, "F6");
            assert_eq!(s.lab.code_words, lab.contains("gone"));
        }
    }

    #[test]
    fn lab_is_off_by_default_and_only_active_shortcuts_count() {
        assert_eq!(Settings::default().lab, LabSettings::default());
        let mut lab = LabSettings { read_aloud_hotkey: "F8".into(), try_again: true, ..Default::default() };
        assert!(lab.shortcuts().is_empty());
        lab.read_aloud = true;
        assert_eq!(lab.shortcuts(), vec![("F8".to_string(), LabAction::ReadAloud)]);
    }

    #[test]
    fn t3_code_is_on_only_for_who_already_uses_it() {
        let on = |json: &str| serde_json::from_str::<Settings>(json).unwrap().with_t3_choice().lab.t3.is_on();
        assert!(!on("{}"));
        let shortcut = "\"extraShortcuts\":[{\"hotkey\":\"F6\",\"action\":{\"type\":\"dictateToT3\"}}]";
        assert_eq!(on(&format!("{{{shortcut}}}")), cfg!(windows));
        assert_eq!(on("{\"profiles\":[{\"name\":\"T3\",\"overrides\":{\"insertMode\":\"t3\"}}]}"), cfg!(windows));
        // Your own choice always wins.
        assert!(!on(&format!("{{{shortcut},\"lab\":{{\"t3\":{{\"on\":false}}}}}}")));
        assert!(on("{\"lab\":{\"t3\":{\"on\":true}}}"));
    }

    #[test]
    fn ai_is_on_only_for_who_already_uses_it() {
        let on = |json: &str| serde_json::from_str::<Settings>(json).unwrap().with_ai_choice().lab.ai_on();
        assert!(!on("{}"));
        assert!(on("{\"aiProvider\":\"local\"}"));
        assert!(on("{\"context\":\"window\"}"));
        assert!(on("{\"contextClipboard\":true}"));
        // Your own choice always wins.
        assert!(!on("{\"aiProvider\":\"local\",\"lab\":{\"ai\":false}}"));
        assert!(on("{\"lab\":{\"ai\":true}}"));
    }

    #[test]
    fn t3_extras_are_on_but_following_everything_is_not() {
        let t3 = serde_json::from_str::<Settings>("{\"lab\":{\"t3\":{\"steer\":false}}}").unwrap().lab.t3;
        assert!(!t3.steer && t3.say_where && t3.briefing && t3.cancel_window);
        assert!(!t3.follow_all);
    }

    #[test]
    fn a_file_with_a_typo_is_kept_when_saving() {
        let dir = std::env::temp_dir().join(format!("me-voice-json-{}", std::process::id()));
        let path = dir.join("words.json");
        let words = |w: &str| vec![w.to_string()];
        write_json(&path, &words("one")).unwrap();
        write_json(&path, &words("two")).unwrap();
        // Only the file itself: no backup of a good file, no temporary file left behind.
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::write(&path, "[\"three\",").unwrap();
        write_json(&path, &words("four")).unwrap();
        assert_eq!(fs::read_to_string(dir.join("words.json.broken")).unwrap(), "[\"three\",");
        assert_eq!(serde_json::from_str::<Vec<String>>(&fs::read_to_string(&path).unwrap()).unwrap(), words("four"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn insert_mode_t3_round_trips_as_t3() {
        assert_eq!(serde_json::to_string(&InsertMode::T3).unwrap(), "\"t3\"");
        assert_eq!(serde_json::from_str::<InsertMode>("\"t3\"").unwrap(), InsertMode::T3);
    }

    #[test]
    fn dictate_to_t3_action_round_trips() {
        let json = serde_json::to_string(&ShortcutAction::DictateToT3).unwrap();
        assert_eq!(json, "{\"type\":\"dictateToT3\"}");
        assert_eq!(serde_json::from_str::<ShortcutAction>(&json).unwrap(), ShortcutAction::DictateToT3);
    }
}

/// What plays when listening stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StopSound {
    Beep,
    Voice,
    Off,
}

/// The Voice page: Kokoro talks back. Every spoken moment and every answer you can give has its
/// own switch. Nothing is spoken until `talk_back` is on, and the stop sound stays the beep.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VoiceSettings {
    pub talk_back: bool,
    /// Kokoro voice id, e.g. `af_heart`.
    pub voice: String,
    pub speed: f32,
    /// 0.0 to 1.0.
    pub volume: f32,
    /// How it addresses you: "sir", "ma'am", a name, or empty for nothing.
    pub address: String,
    pub stop_sound: StopSound,
    pub say_sent: bool,
    pub say_new_chat: bool,
    pub say_working: bool,
    /// Minutes between "still working" lines; 0 = never.
    pub say_still_working_minutes: u32,
    pub say_needs_ok: bool,
    pub say_question: bool,
    pub say_finished: bool,
    pub say_errors: bool,
    pub say_command_answers: bool,
    pub cmd_read: bool,
    pub cmd_more: bool,
    pub cmd_repeat: bool,
    pub cmd_stop: bool,
    pub cmd_status: bool,
    pub cmd_end: bool,
    /// Anything else you say is sent as the next message to the same T3 thread.
    pub cmd_other: bool,
    pub listen_after_speaking: bool,
    pub answer_wait_seconds: u32,
    pub interrupt_by_talking: bool,
    /// Hold T3 updates while another app plays sound (music, a call), and say them once it's quiet.
    pub wait_for_quiet: bool,
    /// How to say words the voice gets wrong, one per line: `W.O.R.D = word`.
    pub pronunciations: String,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            talk_back: false,
            voice: "af_heart".into(),
            speed: 1.0,
            volume: 0.7,
            address: "sir".into(),
            stop_sound: StopSound::Beep,
            say_sent: true,
            say_new_chat: true,
            say_working: true,
            say_still_working_minutes: 2,
            say_needs_ok: true,
            say_question: true,
            say_finished: true,
            say_errors: true,
            say_command_answers: false,
            cmd_read: true,
            cmd_more: true,
            cmd_repeat: true,
            cmd_stop: true,
            cmd_status: true,
            cmd_end: true,
            cmd_other: true,
            listen_after_speaking: true,
            answer_wait_seconds: 6,
            interrupt_by_talking: true,
            wait_for_quiet: false,
            pronunciations: String::new(),
        }
    }
}
