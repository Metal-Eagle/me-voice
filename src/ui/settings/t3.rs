//! T3 Code page: everything about T3 Code in one place. In the menu while its Lab switch is on.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::PoisonError;
use std::time::{Duration, Instant};

use super::lab::hint;
use super::voice::line_row;
use super::*;
use crate::app::apps::Machine;
use crate::app::t3_usage::Limit;
use crate::app::t3_watch::{Doing, Overview};
use crate::app::{apps, t3_mcp, t3_usage, t3_watch};
use crate::settings::T3Settings;
use crate::speech::tts::Line;

/// How often the list is read again while the page is open.
const REFRESH: Duration = Duration::from_secs(2);
/// The usage limits come from T3's CLI, which takes most of a second.
const REFRESH_USAGE: Duration = Duration::from_secs(5 * 60);
const MAX_THREADS: usize = 5;

/// The moments in T3 Code that can be spoken.
const LINES: [(Line, &str); 8] = [
    (Line::Sent, "Sent to T3 Code"),
    (Line::NewChat, "New chat started"),
    (Line::Working, "Agent is working"),
    (Line::StillWorking, "Still working"),
    (Line::NeedsOk, "Needs your OK"),
    (Line::Question, "Has a question"),
    (Line::Finished, "Finished"),
    (Line::Error, "Something went wrong"),
];

/// What the page knows about T3 Code, read on other threads.
#[derive(Default)]
pub(super) struct Live {
    data: Arc<Mutex<Data>>,
    read_at: Option<Instant>,
    usage_at: Option<Instant>,
    /// Set while waiting for the approval in the browser; `true` stops the wait.
    connecting: Option<Arc<AtomicBool>>,
}

#[derive(Default)]
struct Data {
    reading: bool,
    reading_usage: bool,
    threads: Option<Result<Vec<Overview>, String>>,
    machines: Vec<(Machine, Option<String>)>,
    version: String,
    connected: bool,
    until: Option<chrono::DateTime<chrono::Local>>,
    usage: Option<Result<Vec<Limit>, String>>,
    /// The approval is done (or failed, with why).
    approval: Option<Result<(), String>>,
}

fn lock(data: &Mutex<Data>) -> std::sync::MutexGuard<'_, Data> {
    data.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Live {
    /// Whether everything on the page has arrived (for the screenshot test switch).
    pub(super) fn ready(&self) -> bool {
        let d = lock(&self.data);
        d.threads.is_some() && !d.reading_usage
    }

    fn refresh(&mut self, ctx: &egui::Context, usage: bool) {
        let due = |at: Option<Instant>, every: Duration| at.is_none_or(|at| at.elapsed() >= every);
        if due(self.read_at, REFRESH) && !std::mem::replace(&mut lock(&self.data).reading, true) {
            self.read_at = Some(Instant::now());
            let (data, ctx) = (self.data.clone(), ctx.clone());
            std::thread::spawn(move || {
                let today = chrono::Local::now().date_naive().and_hms_opt(0, 0, 0).and_then(|t| t.and_local_timezone(chrono::Local).earliest());
                let threads = t3_watch::overview(today.map_or(0, |t| t.timestamp_millis())).map_err(|e| format!("{e:#}"));
                let machines = apps::machines().unwrap_or_default();
                let (version, connected, until) = (t3_mcp::version(), t3_mcp::connected(), t3_mcp::connected_until());
                let mut d = lock(&data);
                (d.threads, d.machines, d.version, d.connected, d.until, d.reading) = (Some(threads), machines, version, connected, until, false);
                ctx.request_repaint();
            });
        }
        if usage && due(self.usage_at, REFRESH_USAGE) && !std::mem::replace(&mut lock(&self.data).reading_usage, true) {
            self.usage_at = Some(Instant::now());
            let (data, ctx) = (self.data.clone(), ctx.clone());
            std::thread::spawn(move || {
                let limits = t3_usage::read().map_err(|e| format!("{e:#}"));
                let mut d = lock(&data);
                (d.usage, d.reading_usage) = (Some(limits), false);
                ctx.request_repaint();
            });
        }
        ctx.request_repaint_after(REFRESH);
    }

    fn connect(&mut self, ctx: &egui::Context) {
        let cancelled = Arc::new(AtomicBool::new(false));
        self.connecting = Some(cancelled.clone());
        lock(&self.data).approval = None;
        let (data, ctx) = (self.data.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = t3_mcp::connect(open_url, &cancelled).map_err(|e| format!("{e:#}"));
            // Stopped by hand: a new try may already be running.
            if !cancelled.load(Ordering::Relaxed) {
                let mut d = lock(&data);
                d.connected |= result.is_ok();
                d.approval = Some(result);
            }
            ctx.request_repaint();
        });
    }
}

/// "working 4 min", "has a question", "finished 10:42".
fn doing_text(o: &Overview, now_ms: i64) -> String {
    let minutes = (now_ms - o.at_ms).max(0) / 60_000;
    let time = || chrono::DateTime::from_timestamp_millis(o.at_ms).map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string()).unwrap_or_default();
    match o.doing {
        Doing::Question => "has a question".into(),
        Doing::NeedsOk => "needs your OK".into(),
        Doing::Working if minutes == 0 => "working".into(),
        Doing::Working if minutes >= 60 => format!("working {} h {} min", minutes / 60, minutes % 60),
        Doing::Working => format!("working {minutes} min"),
        Doing::Failed => format!("failed {}", time()),
        Doing::Finished => format!("finished {}", time()),
    }
}

/// The profile that is only for T3 Code: its insert mode is "When I dictate inside T3 Code".
fn t3_profile(profiles: &[Profile]) -> Option<usize> {
    profiles.iter().position(|p| !p.apps.is_empty() && p.apps.iter().all(|a| apps::is_t3_code_exe(a)))
}

/// Changes how text goes into T3 Code itself, and makes the profile for it when there is none.
fn set_inside_mode(profiles: &mut Vec<Profile>, mode: Option<InsertMode>) {
    if let Some(i) = t3_profile(profiles) {
        profiles[i].overrides.insert_mode = mode;
    } else if mode.is_some() {
        let names = ["t3 code (nightly).exe", "t3 code (beta).exe", "t3 code.exe"];
        let mut profile = Profile { name: "T3 Code".into(), apps: names.map(String::from).to_vec(), ..Default::default() };
        profile.overrides.insert_mode = mode;
        // First, so it wins from a profile that lists T3 Code next to other programs.
        profiles.insert(0, profile);
    }
}

fn inside_label(mode: Option<InsertMode>) -> &'static str {
    match mode {
        None => "Same as elsewhere",
        Some(InsertMode::Paste) => "Paste",
        Some(InsertMode::Type) => "Type",
        Some(InsertMode::T3) => "Send to the thread",
    }
}

impl SettingsApp {
    pub(super) fn t3_page(&mut self, ui: &mut egui::Ui) {
        self.t3.refresh(ui.ctx(), self.edit.lab.t3.usage);
        page_header(ui, "T3 Code", "Talk to your agents: what they are doing, where your words go, and what you hear back.");
        if !self.t3_installed {
            hint(ui, "T3 Code isn't installed on this PC, so nothing here does anything.");
        }

        theme::section_label(ui, "NOW");
        self.t3_now(ui);
        theme::section_label(ui, "SENDING");
        self.t3_sending(ui);
        theme::section_label(ui, "EXTRAS");
        group(ui, |ui| extras(ui, &mut self.edit.lab.t3));

        let talk_back = self.edit.voice.talk_back;
        theme::section_label(ui, "SAY OUT LOUD WHEN…");
        if !talk_back {
            hint(ui, "The voice is off. Switch on Talk back on the Voice page to hear these.");
        } else if !self.kokoro_installed {
            hint(ui, "Download the Kokoro voice on the Voice page to hear these.");
        }
        ui.add_enabled_ui(talk_back, |ui| {
            group(ui, |ui| {
                setting_row(ui, "Follow", "\"All my threads\" also reports on threads you started by hand. me-voice then keeps an eye on T3 Code all day.", |ui| {
                    let follow = &mut self.edit.lab.t3.follow_all;
                    egui::ComboBox::from_id_salt("t3-follow").selected_text(if *follow { "All my threads" } else { "Threads I sent to" }).show_ui(ui, |ui| {
                        ui.selectable_value(follow, false, "Threads I sent to");
                        ui.selectable_value(follow, true, "All my threads");
                    });
                });
                for (line, title) in LINES {
                    line_row(ui, &mut self.edit.voice, line, title, self.kokoro_installed);
                }
            });
            theme::section_label(ui, "YOU CAN ANSWER");
            group(ui, |ui| self.t3_answers(ui));
        });

        theme::section_label(ui, "CONNECTION AND OTHER MACHINES");
        self.t3_machines(ui);
        theme::section_label(ui, "USAGE");
        self.t3_usage(ui);

        let version = lock(&self.t3.data).version.clone();
        if !version.is_empty() {
            ui.add_space(8.0);
            ui.label(egui::RichText::new(format!("T3 Code {version}")).size(12.0).weak());
        }
    }

    fn t3_now(&mut self, ui: &mut egui::Ui) {
        let data = lock(&self.t3.data);
        group(ui, |ui| {
            let message = |ui: &mut egui::Ui, text: &str| {
                ui.add_space(10.0);
                ui.weak(text);
                ui.add_space(10.0);
            };
            match &data.threads {
                None => message(ui, "Looking…"),
                Some(Err(e)) => {
                    hint(ui, "Can't read T3 Code. An update of T3 Code may have changed how it stores its threads.");
                    message(ui, e);
                }
                Some(Ok(threads)) if threads.is_empty() => message(ui, "Nothing is running, and nothing finished today."),
                Some(Ok(threads)) => {
                    let now = chrono::Local::now().timestamp_millis();
                    for o in threads.iter().take(MAX_THREADS) {
                        setting_row(ui, o.thread.plain_title(), &o.thread.project_title, |ui| {
                            if let Some(link) = o.thread.link() {
                                if ui.button("Open").on_hover_text("Shows this thread in T3 Code").clicked() {
                                    open_url(&link);
                                }
                            }
                            ui.add_space(6.0);
                            let colour = match o.doing {
                                Doing::Question | Doing::NeedsOk => ORANGE,
                                Doing::Working => ACCENT,
                                Doing::Failed => ERROR,
                                Doing::Finished => OK,
                            };
                            ui.label(egui::RichText::new(doing_text(o, now)).size(13.0).color(colour));
                        });
                    }
                    if threads.len() > MAX_THREADS {
                        message(ui, &format!("And {} more.", threads.len() - MAX_THREADS));
                    }
                }
            }
        });
    }

    fn t3_sending(&mut self, ui: &mut egui::Ui) {
        group(ui, |ui| {
            let keys: Vec<usize> = (0..self.edit.extra_shortcuts.len()).filter(|i| self.edit.extra_shortcuts[*i].action == ShortcutAction::DictateToT3).collect();
            let description = "Works from any program. The card then lists your threads; press a number to pick one, 0 for a new one.";
            if keys.is_empty() {
                setting_row(ui, "Dictate to T3 Code", description, |ui| {
                    if ui.button("Add a shortcut").clicked() {
                        self.edit.extra_shortcuts.push(ExtraShortcut { hotkey: String::new(), action: ShortcutAction::DictateToT3 });
                    }
                });
            }
            let mut remove = None;
            for i in keys {
                setting_row(ui, "Dictate to T3 Code", description, |ui| {
                    if theme::remove_button(ui).clicked() {
                        remove = Some(i);
                    }
                    self.key_button(ui, Capture::Extra(i));
                });
                if let Some(warning) = self.shortcut_conflict(i) {
                    ui.colored_label(ERROR, warning);
                }
            }
            if let Some(i) = remove {
                self.cancel_capture();
                self.edit.extra_shortcuts.remove(i);
            }
            setting_row(ui, "When I dictate inside T3 Code", "With your normal shortcut. \"Send to the thread\" sends it to the thread on the screen; the others put it in the message box.", |ui| {
                let current = t3_profile(&self.edit.profiles).and_then(|i| self.edit.profiles[i].overrides.insert_mode);
                egui::ComboBox::from_id_salt("t3-inside").selected_text(inside_label(current)).show_ui(ui, |ui| {
                    for mode in [None, Some(InsertMode::Paste), Some(InsertMode::Type), Some(InsertMode::T3)] {
                        if ui.selectable_label(mode == current, inside_label(mode)).clicked() && mode != current {
                            set_inside_mode(&mut self.edit.profiles, mode);
                        }
                    }
                });
            });
            setting_row(ui, "Send as me", "Starts messages with \"$me\", so the agent reads them as yours, not as sent by a tool.", |ui| {
                toggle(ui, &mut self.edit.t3_send_as_me);
            });
        });
    }

    fn t3_answers(&mut self, ui: &mut egui::Ui) {
        let v = &mut self.edit.voice;
        setting_row(ui, "Listen after speaking", "After a question or \"Finished\", it listens for your answer.", |ui| {
            toggle(ui, &mut v.listen_after_speaking);
        });
        setting_row(ui, "Wait for an answer", "", |ui| {
            ui.add(egui::Slider::new(&mut v.answer_wait_seconds, 2..=20).suffix(" s"));
        });
        setting_row(ui, "Wait for quiet", "While another app plays sound (music, a call), updates wait until it stops.", |ui| {
            toggle(ui, &mut v.wait_for_quiet);
        });
        for (say, what, on) in [
            ("yes / read it", "Read the answer (short)", &mut v.cmd_read),
            ("more", "Keep reading", &mut v.cmd_more),
            ("repeat", "Say the last line again", &mut v.cmd_repeat),
            ("stop / quiet", "Stop talking now", &mut v.cmd_stop),
            ("status", "Everything that runs or waits for you", &mut v.cmd_status),
            ("no / that's all", "End the conversation", &mut v.cmd_end),
            ("Anything else", "Is sent as your next message to the same thread.", &mut v.cmd_other),
        ] {
            setting_row(ui, say, what, |ui| {
                toggle(ui, on);
            });
        }
    }

    fn t3_machines(&mut self, ui: &mut egui::Ui) {
        let (connected, until, machines, approval) = {
            let d = lock(&self.t3.data);
            (d.connected, d.until, d.machines.clone(), d.approval.clone())
        };
        if approval.is_some() {
            self.t3.connecting = None;
        }
        group(ui, |ui| {
            let description = "Needed for threads on other machines, questions with several parts, and speaking up while an agent works. You approve it once in your browser.";
            setting_row(ui, "Connection", description, |ui| {
                if let Some(cancelled) = &self.t3.connecting {
                    if ui.button("Cancel").clicked() {
                        cancelled.store(true, Ordering::Relaxed);
                        self.t3.connecting = None;
                    }
                    ui.label(egui::RichText::new("Waiting for your approval…").size(13.0).color(ORANGE));
                } else if connected {
                    if ui.button("Disconnect").on_hover_text("Forgets the approval here. To withdraw it, also remove me-voice under Authorized clients in T3 Code.").clicked() {
                        match t3_mcp::disconnect() {
                            Ok(()) => lock(&self.t3.data).connected = false,
                            Err(e) => self.shortcut_error = Some(format!("Could not disconnect: {e:#}")),
                        }
                    }
                    let text = until.map_or("Connected".to_string(), |t| format!("Connected until {}", t.format("%-d %B %H:%M")));
                    ui.label(egui::RichText::new(text).size(13.0).color(OK));
                } else if ui.add_enabled(self.t3_installed, theme::primary_button("Connect")).clicked() {
                    self.t3.connect(ui.ctx());
                }
            });
            if let Some(Err(e)) = &approval {
                ui.colored_label(ERROR, e);
            }
            setting_row(ui, "Offer threads on other machines", "They come after your own on the card, with the name of the machine. Never picked by themselves.", |ui| {
                toggle(ui, &mut self.edit.lab.t3.machines);
            });
            if machines.is_empty() {
                setting_row(ui, "No other machine is linked", "Run \"t3 pair\" on the other machine, then \"t3 environment link\" here.", |_| {});
            }
            for (machine, problem) in &machines {
                setting_row(ui, &machine.name, problem.as_deref().unwrap_or_default(), |ui| {
                    let (text, colour) = if problem.is_some() { ("Can't be reached", ERROR) } else { ("Linked", OK) };
                    ui.label(egui::RichText::new(text).size(13.0).color(colour));
                });
            }
        });
    }

    fn t3_usage(&mut self, ui: &mut egui::Ui) {
        group(ui, |ui| {
            setting_row(ui, "Show and warn", "Shows your limits here and warns once when one is 90% used.", |ui| {
                toggle(ui, &mut self.edit.lab.t3.usage);
            });
            if !self.edit.lab.t3.usage {
                return;
            }
            match &lock(&self.t3.data).usage {
                None => {
                    ui.weak("Looking…");
                }
                Some(Err(e)) => {
                    ui.colored_label(ERROR, format!("Can't read the limits: {e}"));
                }
                Some(Ok(limits)) => {
                    for limit in limits {
                        let resets = limit.resets.map(|t| format!("Resets {}", t.format("%-d %B %H:%M"))).unwrap_or_default();
                        setting_row(ui, &format!("{} · {}", limit.account, limit.label), &resets, |ui| {
                            let colour = if limit.used >= 90.0 { ORANGE } else { ACCENT };
                            let bar = egui::ProgressBar::new((limit.used / 100.0) as f32).desired_width(200.0).fill(colour);
                            ui.add(bar.text(format!("{:.0}%", limit.used)));
                        });
                    }
                }
            }
        });
    }
}

fn extras(ui: &mut egui::Ui, t3: &mut T3Settings) {
    for (title, description, on) in [
        ("Say where it goes", "\"To Webshop: fix the rounding test\" picks the project or thread by name.", &mut t3.say_where),
        ("Send the selection along", "Text you have selected goes with your message. The card shows \"+ selection\".", &mut t3.take_selection),
        ("Say how a new chat starts", "\"New chat in a worktree\", \"new chat with opus\" or \"new chat in Webshop\", then your message.", &mut t3.chat_options),
        ("Read out the options", "A question comes with \"One: … Two: …\". Answer \"two\", or say it in your own words.", &mut t3.read_options),
        ("What did I miss", "Say \"briefing\" or \"what did I miss\" to hear what finished, failed or waits since you last asked.", &mut t3.briefing),
        ("Three seconds to cancel", "Every message waits three seconds. The cancel key stops it.", &mut t3.cancel_window),
        ("Speak up while it works", "\"Hold on, use the other file\" reaches the agent right away instead of as its next turn. Needs the connection below.", &mut t3.steer),
        ("Tell them all", "\"To all: pull main first\" goes to every thread that is working.", &mut t3.send_to_all),
    ] {
        setting_row(ui, title, description, |ui| {
            toggle(ui, on);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(name: &str, apps: &[&str]) -> Profile {
        Profile { name: name.into(), apps: apps.iter().map(|a| a.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn only_a_profile_for_t3_code_alone_sets_how_text_goes_in() {
        assert_eq!(t3_profile(&[profile("Chat", &["ms-teams.exe"]), profile("T3", &["t3 code (beta).exe"])]), Some(1));
        assert_eq!(t3_profile(&[profile("T3", &["t3code.exe"])]), Some(0));
        assert_eq!(t3_profile(&[profile("Mixed", &["t3code.exe", "ms-teams.exe"])]), None);
        assert_eq!(t3_profile(&[profile("Empty", &[])]), None);
    }

    #[test]
    fn the_mode_inside_t3_code_makes_a_profile_only_when_needed() {
        let mut profiles = vec![profile("Mixed", &["t3 code (nightly).exe", "ms-teams.exe"])];
        set_inside_mode(&mut profiles, None);
        assert_eq!(profiles.len(), 1);
        set_inside_mode(&mut profiles, Some(InsertMode::T3));
        assert_eq!(profiles.len(), 2);
        let s = Settings { profiles: profiles.clone(), ..Default::default() };
        let mode = |app: &str| crate::text::profiles::effective(&s, Some(app), None).insert_mode;
        assert_eq!(mode("T3 Code (Nightly).exe"), InsertMode::T3);
        assert_eq!(mode("ms-teams.exe"), InsertMode::Paste);
        set_inside_mode(&mut profiles, None);
        assert_eq!((profiles.len(), profiles[0].overrides.insert_mode), (2, None));
    }

    #[test]
    fn what_a_thread_does_is_short() {
        let thread = apps::T3Thread { id: "t".into(), project: "p".into(), project_title: "P".into(), title: "T".into(), machine: None };
        let text = |doing, minutes: i64| doing_text(&Overview { thread: thread.clone(), doing, at_ms: 0 }, minutes * 60_000);
        assert_eq!(text(Doing::Working, 0), "working");
        assert_eq!(text(Doing::Working, 4), "working 4 min");
        assert_eq!(text(Doing::Working, 125), "working 2 h 5 min");
        assert_eq!(text(Doing::Question, 4), "has a question");
        assert!(text(Doing::Finished, 4).starts_with("finished "));
    }
}
