//! What happens to a dictation for T3 Code once the text is there: work out where it goes, wait
//! for a pick or for the cancel key, send it, and answer an agent's questions.

use super::*;
use crate::app::apps::{Message, T3Target, T3Thread};
use crate::app::t3_watch::{Ask, Part};
use crate::settings::VoiceSettings;
use crate::speech::tts::{self, Line};
use crate::text::t3_route::{self, Route, To};

/// How long a finished T3 dictation waits for a thread to be picked before it is dropped.
const PICK_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the cancel key can still stop a message.
const CANCEL_WINDOW: Duration = Duration::from_secs(3);
/// Rows on the card: one per number key.
const MAX_ROWS: usize = 9;

/// A question being answered, part by part.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Asking {
    pub thread: T3Thread,
    pub ask: Ask,
    /// (part id, answer) so far.
    pub answers: Vec<(String, String)>,
}

/// On its way to T3 Code, but the cancel key can still stop it.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Outgoing {
    Message(Message),
    Answer(Asking),
}

/// What a spoken answer does to the question.
#[derive(Debug, PartialEq)]
enum Heard {
    Answer(String),
    Repeat,
    Quiet,
    /// Leave the question for later.
    Leave,
    NotAnOption,
}

/// The part as it is spoken, with its options when they are read out.
fn spoken_part(part: &Part, with_options: bool) -> String {
    const NUMBERS: [&str; 9] = ["One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine"];
    let mut text = crate::text::speakable::speakable(&part.question);
    if with_options {
        for (number, option) in NUMBERS.iter().zip(&part.options) {
            text.push_str(&format!(" {number}: {}.", crate::text::speakable::speakable(option).trim_end_matches('.')));
        }
        if part.several && !part.options.is_empty() {
            text.push_str(" You can pick more than one.");
        }
    }
    text
}

fn hear(text: &str, part: &Part, options_on: bool, v: &VoiceSettings) -> Heard {
    use crate::text::speakable::{parse_reply, Reply};
    if options_on {
        let chosen = t3_route::choose(text, &part.options, part.several);
        if !chosen.is_empty() {
            return Heard::Answer(chosen.iter().map(|i| part.options[*i].as_str()).collect::<Vec<_>>().join(", "));
        }
    }
    match parse_reply(text, v) {
        Reply::Repeat => Heard::Repeat,
        Reply::Stop => Heard::Quiet,
        // Without options "no" can be the answer itself.
        Reply::End if !part.options.is_empty() => Heard::Leave,
        _ if part.own_words || part.options.is_empty() => Heard::Answer(text.trim().to_string()),
        _ => Heard::NotAnOption,
    }
}

/// The message with the selected text under it, in a code fence the text can't close.
fn with_selection(text: &str, selection: &str) -> String {
    let mut fence = "```".to_string();
    while selection.contains(&fence) {
        fence.push('`');
    }
    format!("{text}\n\nSelected text:\n{fence}\n{selection}\n{fence}")
}

/// The message for a route, with `picked` as the thread or project chosen on the card.
fn message_for(route: Route, picked: Option<T3Target>) -> Option<Message> {
    let to = match (route.to, picked) {
        (To::Thread(t), _) => T3Target::Thread(t),
        (To::New(Some(p)), _) => T3Target::NewThread(p),
        // "New chat": in the project of the picked thread.
        (To::New(None), Some(T3Target::Thread(t))) => {
            T3Target::NewThread(apps::T3Project { id: t.project, title: t.project_title, machine: t.machine })
        }
        (To::New(None) | To::Picked, Some(target)) => target,
        (To::All, _) | (_, None) => return None,
    };
    Some(Message { text: route.text, to, worktree: route.worktree, model: route.model, steer: route.steer })
}

/// The rows on the card for a message, and whether it starts a new thread.
fn rows(message: &Message) -> (Vec<String>, bool) {
    match &message.to {
        T3Target::Thread(t) => (vec![t.label()], false),
        T3Target::Many(threads) => (threads.iter().take(MAX_ROWS).map(T3Thread::label).collect(), false),
        T3Target::NewThread(p) => {
            let mut row = p.title.clone();
            if message.worktree {
                row.push_str(" · worktree");
            }
            if let Some(m) = &message.model {
                row.push_str(&format!(" · {}", m.model));
            }
            (vec![row], true)
        }
    }
}

impl App {
    /// Follows what the settings ask for; nothing at all while T3 Code is switched off.
    pub(super) fn sync_t3(&mut self) {
        let t3 = &self.settings.lab.t3;
        if t3.is_on() {
            t3_watch::follow_all(t3.follow_all && self.settings.voice.talk_back);
        } else {
            t3_watch::stop();
            self.asking.clear();
        }
    }

    /// A number key while dictating to T3: 0 toggles a new thread, 1 and up pick a row.
    pub(super) fn pick_t3(&mut self, n: usize) {
        if n == 0 {
            self.t3_new = !self.t3_new && !self.t3_projects.is_empty();
            if self.t3_new {
                // Start in the project of the thread that was picked.
                let project = self.t3_threads.get(self.t3_choice).map(|t| t.project.as_str());
                self.t3_project = self.t3_projects.iter().position(|p| Some(p.id.as_str()) == project).unwrap_or(0);
            }
        } else if self.t3_new && n <= self.t3_projects.len() {
            self.t3_project = n - 1;
            self.t3_picked = true;
        } else if !self.t3_new && n <= self.t3_threads.len() {
            self.t3_choice = n - 1;
            self.t3_picked = true;
        }
        if self.t3_picked {
            if let Some((route, _)) = self.t3_waiting.take() {
                log::write("T3 thread picked");
                if let Some(message) = message_for(route, self.t3_target()) {
                    self.hold(Outgoing::Message(message));
                }
            }
        }
    }

    /// Whether the card offers threads to pick, so a finished dictation waits for a pick.
    pub(super) fn t3_offers_choice(&self) -> bool {
        self.active.insert_mode == InsertMode::T3 && (self.t3_pending || !(self.t3_threads.is_empty() && self.t3_projects.is_empty()))
    }

    /// Done with picking: the number and Escape keys go back, and waiting text is dropped.
    pub(super) fn end_t3_choice(&mut self) {
        self.t3_waiting = None;
        self.t3_pending = false;
        self.t3_held = None;
        self.set_cancel_key(false);
        self.set_digit_keys(false);
    }

    /// Drops a finished T3 dictation nobody picked a thread for in time, and sends the one whose
    /// cancel window is over. Runs on the frame tick.
    pub(super) fn check_t3_timeout(&mut self) {
        if self.t3_waiting.as_ref().is_some_and(|(_, deadline)| Instant::now() >= *deadline) {
            log::write("no T3 thread picked: dropped the dictation");
            self.end_t3_choice();
        }
        if self.t3_sending.as_ref().is_some_and(|(_, deadline)| Instant::now() >= *deadline) {
            self.flush_t3();
        }
    }

    /// Where the current T3 dictation goes, as picked on the card.
    fn t3_target(&self) -> Option<T3Target> {
        if self.t3_new {
            self.t3_projects.get(self.t3_project).cloned().map(T3Target::NewThread)
        } else {
            self.t3_threads.get(self.t3_choice).cloned().map(T3Target::Thread)
        }
    }

    /// The threads on other machines are known: they go under the ones here, never picked by themselves.
    pub(super) fn on_t3_elsewhere(&mut self, recording: u64, threads: Vec<T3Thread>) {
        let offering = !matches!(self.state, State::Idle) || self.t3_waiting.is_some();
        if recording != self.recording_id || threads.is_empty() || !offering || !self.t3_offers_choice() {
            return;
        }
        let room = MAX_ROWS.saturating_sub(self.t3_threads.len());
        self.t3_threads.extend(threads.iter().take(room).cloned());
        self.t3_places.threads.extend(threads);
        self.set_digit_keys(true);
    }

    /// The text of a dictation to T3 Code is done.
    pub(super) fn on_t3_text(&mut self, text: String) {
        let on = self.active.lab.t3.clone();
        if on.briefing && t3_route::is_briefing(&text) {
            self.end_t3_choice();
            self.t3_rows = Some(Default::default());
            self.t3_selection.clear();
            self.done_label = "BRIEFING";
            self.show_result_until = Some(Instant::now() + SHOW_RESULT);
            let v = self.settings.voice.clone();
            std::thread::spawn(move || tell(t3_watch::briefing(), v));
            return;
        }
        let mut route = t3_route::parse(&text, &on, &self.t3_places);
        if route.text.trim().is_empty() {
            log::write("T3: no message after the first words");
            self.end_t3_choice();
            notify("Nothing to send", "Say your message right after \"new chat\".");
            return;
        }
        if !self.t3_selection.is_empty() {
            route.text = with_selection(&route.text, &self.t3_selection);
        }
        if route.to == To::All {
            self.end_t3_choice();
            let (proxy, recording) = (self.proxy.clone(), self.recording_id);
            std::thread::spawn(move || {
                let threads = t3_watch::working_threads();
                if threads.is_empty() {
                    notify("Not sent", "No thread is working now. \"Paste last dictation\" still has the text.");
                    return;
                }
                let message = Message { text: route.text, to: T3Target::Many(threads), worktree: false, model: None, steer: route.steer };
                let _ = proxy.send_event(UserEvent::T3Send { recording, message });
            });
            return;
        }
        let picked = if self.t3_picked { self.t3_target() } else { None };
        match message_for(route.clone(), picked) {
            Some(message) => self.hold(Outgoing::Message(message)),
            None if !self.t3_offers_choice() => {
                // T3 Code's data can't be read, or it has no threads and projects yet.
                self.end_t3_choice();
                if self.target_app.as_deref().is_some_and(apps::is_t3_code_exe) {
                    send_text(text, InsertMode::Type, false);
                } else {
                    notify("Not sent", "No threads found in T3 Code. \"Paste last dictation\" still has the text.");
                }
            }
            None => {
                // No thread picked yet: nothing is sent until one is, or it is dropped.
                log::write("waiting for a T3 thread to be picked");
                self.t3_waiting = Some((route, Instant::now() + PICK_TIMEOUT));
            }
        }
    }

    /// The threads for a message are looked up. When a new dictation started meanwhile it goes
    /// out right away, like any message that still waits for the cancel key then.
    pub(super) fn on_t3_send(&mut self, recording: u64, message: Message) {
        if recording == self.recording_id {
            self.hold(Outgoing::Message(message));
        } else {
            self.send_now(Outgoing::Message(message));
        }
    }

    /// Sends it, or first waits a moment in which the cancel key stops it.
    fn hold(&mut self, out: Outgoing) {
        self.flush_t3();
        self.end_t3_choice();
        self.t3_rows = Some(match &out {
            Outgoing::Message(m) => rows(m),
            Outgoing::Answer(a) => (vec![a.thread.label()], false),
        });
        let wait = if self.settings.lab.t3.cancel_window { CANCEL_WINDOW } else { Duration::ZERO };
        self.t3_sending = Some((out, Instant::now() + wait));
        if wait.is_zero() {
            self.flush_t3();
        } else {
            self.set_cancel_key(true);
        }
    }

    /// Sends what was waiting for the cancel key, if anything.
    pub(super) fn flush_t3(&mut self) {
        let Some((out, _)) = self.t3_sending.take() else { return };
        self.set_cancel_key(false);
        self.done_label = "SENT";
        self.show_result_until = Some(Instant::now() + SHOW_RESULT);
        self.send_now(out);
    }

    fn send_now(&self, out: Outgoing) {
        if std::env::var("ME_VOICE_NO_INSERT").as_deref() == Ok("1") {
            log::write("T3: not sent (ME_VOICE_NO_INSERT)");
            return;
        }
        let (v, t3, as_me) = (self.settings.voice.clone(), self.settings.lab.t3.clone(), self.settings.t3_send_as_me);
        std::thread::spawn(move || {
            match out {
                Outgoing::Message(m) => send_message(&m, as_me, &v),
                Outgoing::Answer(a) => send_answer(&a, &v),
            }
            if t3.usage {
                if let Some(warning) = t3_usage::warning() {
                    tell(warning, v);
                }
            }
        });
    }

    /// The cancel key while a message waits. Returns whether there was one.
    pub(super) fn cancel_t3(&mut self) -> bool {
        let Some((out, _)) = self.t3_sending.take() else { return false };
        log::write("T3: stopped before sending");
        self.set_cancel_key(false);
        self.t3_rows = Some(Default::default());
        if let Outgoing::Answer(mut a) = out {
            // The question is still open: ask it again from the first part.
            a.answers.clear();
            let id = a.thread.id.clone();
            let text = a.ask.parts.first().map(|p| format!("Not sent. {}", spoken_part(p, self.settings.lab.t3.read_options)));
            self.asking.insert(id.clone(), a);
            self.reply_and_listen(text.unwrap_or_default(), &id);
        }
        self.done_label = "NOT SENT";
        self.show_result_until = Some(Instant::now() + SHOW_RESULT);
        true
    }

    /// An agent asks something. Returns what to say, and whether to listen for the answer.
    pub(super) fn on_question(&mut self, info: &t3_watch::ThreadInfo, ask: &Ask, thread: Option<&T3Thread>) -> (String, bool) {
        let (Some(first), Some(thread)) = (ask.parts.first(), thread.cloned()) else {
            return (format!("{} has a question. Please answer it in T3 Code.", info.name), false);
        };
        // T3's CLI only answers a question with one part.
        if (ask.parts.len() > 1 || thread.machine.is_some()) && !t3_mcp::connected() {
            return (format!("{} has more than one question. Please answer them in T3 Code.", info.name), false);
        }
        let count = if ask.parts.len() > 1 { format!(" {} questions. First", ask.parts.len()) } else { String::new() };
        let text = format!("{} asks{count}: {}", info.name, spoken_part(first, self.settings.lab.t3.read_options));
        self.asking.insert(info.id.clone(), Asking { thread, ask: ask.clone(), answers: Vec::new() });
        (text, true)
    }

    /// A spoken reply to a thread on this machine that asked something: first looks up, next to
    /// the event loop, whether the question is still open. Returns whether it was one.
    pub(super) fn check_question(&self, thread: &str, text: &str) -> bool {
        let Some(asking) = self.asking.get(thread).filter(|a| a.thread.machine.is_none()) else { return false };
        let (proxy, thread, text, request) = (self.proxy.clone(), thread.to_string(), text.to_string(), asking.ask.request.clone());
        std::thread::spawn(move || {
            let open = t3_watch::still_open(&thread, &request);
            let _ = proxy.send_event(UserEvent::T3Reply { thread, text, open });
        });
        true
    }

    /// It is known whether the question is still open.
    pub(super) fn on_checked_reply(&mut self, thread: String, text: String, open: bool) {
        if !open || !self.on_answer(&thread, &text) {
            // Answered in T3 Code meanwhile: what was said may not become a new message.
            self.asking.remove(&thread);
            self.reply_and_listen("That question isn't open any more.".into(), &thread);
        }
    }

    /// A spoken reply to a thread whose question is open. Returns whether it was one.
    pub(super) fn on_answer(&mut self, thread: &str, text: &str) -> bool {
        let Some(mut asking) = self.asking.remove(thread) else { return false };
        let options_on = self.settings.lab.t3.read_options;
        let Some(part) = asking.ask.parts.get(asking.answers.len()).cloned() else { return false };
        let again = |app: &mut App, asking: Asking, text: String| {
            app.asking.insert(thread.to_string(), asking);
            app.reply_and_listen(text, thread);
        };
        if text.trim().is_empty() {
            self.asking.insert(thread.to_string(), asking);
            return true;
        }
        match hear(text, &part, options_on, &self.settings.voice) {
            Heard::Answer(answer) => {
                asking.answers.push((part.id, answer));
                match asking.ask.parts.get(asking.answers.len()) {
                    Some(next) => {
                        let text = format!("Next: {}", spoken_part(next, options_on));
                        again(self, asking, text);
                    }
                    None => {
                        self.live_text = asking.answers.iter().map(|(_, a)| a.as_str()).collect::<Vec<_>>().join(" · ");
                        self.hold(Outgoing::Answer(asking));
                    }
                }
            }
            Heard::Repeat => again(self, asking, spoken_part(&part, options_on)),
            Heard::NotAnOption => again(self, asking, format!("That isn't one of the options. {}", spoken_part(&part, true))),
            Heard::Quiet => {
                tts::stop();
                self.asking.insert(thread.to_string(), asking);
            }
            Heard::Leave => {
                let v = self.settings.voice.clone();
                tts::say(tts::fill("Very good{a}. The question stays open.", &v.address), v);
            }
        }
        true
    }

    /// "Read it": the agent's last message, looked up off the event loop.
    pub(super) fn fetch_answer(&self, thread: String) {
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let text = match t3_mcp::find(&thread).filter(|t| t.machine.is_some()) {
                Some(t) => t3_mcp::last_message(&t).unwrap_or_else(|e| {
                    log::write(&format!("T3 answer elsewhere: {e:#}"));
                    None
                }),
                None => t3_watch::last_message(&thread),
            };
            let _ = proxy.send_event(UserEvent::T3Answer { thread, text });
        });
    }

    /// A spoken reply that is a message for the same thread.
    pub(super) fn reply_to_thread(&mut self, thread: &str, message: String) {
        self.live_text = message.clone();
        // When it can't be sent, "Paste last dictation" has it.
        self.last_text = message.clone();
        self.tray.set_last(&message);
        let (proxy, recording, thread) = (self.proxy.clone(), self.recording_id, thread.to_string());
        std::thread::spawn(move || {
            let Some(t) = t3_mcp::find(&thread) else {
                log::write("T3: the thread of this reply wasn't found");
                notify("Not sent to T3 Code", "The thread wasn't found. \"Paste last dictation\" still has the text.");
                return;
            };
            let message = Message { text: message, to: T3Target::Thread(t), worktree: false, model: None, steer: false };
            let _ = proxy.send_event(UserEvent::T3Send { recording, message });
        });
    }
}

/// Says it with the voice, or shows it when the voice is off, missing or on do not disturb.
pub(super) fn tell(text: String, v: VoiceSettings) {
    if v.talk_back && tts::installed() && !crate::speech::dnd::is_on() && !crate::speech::busy::in_call() {
        tts::say(text, v);
    } else {
        notify("T3 Code", &text);
    }
}

fn send_message(message: &Message, as_me: bool, v: &VoiceSettings) {
    // The last run there before this message, to tell the new one apart.
    let elsewhere = match &message.to {
        T3Target::Thread(t) if t.machine.is_some() => Some((t.clone(), t3_mcp::status(t).map(|s| s.run).unwrap_or_default())),
        _ => None,
    };
    let sent = t3_watch::now_ms();
    if let Err(e) = apps::deliver(message, as_me) {
        log::write(&format!("T3: not sent: {e:#}"));
        let in_t3 = crate::text::foreground::app_name().is_some_and(|a| apps::is_t3_code_exe(&a));
        let here = matches!(&message.to, T3Target::Thread(t) if t.machine.is_none());
        // In T3 Code itself the text can still go into its message box; anywhere else it would end up in the wrong place.
        if in_t3 && here {
            if let Err(e) = insert::insert(&message.text, InsertMode::Type, false) {
                log::write(&e.to_string());
            }
        } else {
            notify("Not sent to T3 Code", &format!("{e:#}. \"Paste last dictation\" still has the text."));
        }
        tts::announce(Line::Error, v);
        return;
    }
    if v.talk_back {
        match (&message.to, elsewhere) {
            (_, Some((thread, before))) => t3_watch::watch_elsewhere(thread, before),
            (T3Target::Thread(t), None) => t3_watch::watch_thread(&t.id, sent),
            (T3Target::Many(threads), None) => threads.iter().for_each(|t| t3_watch::watch_thread(&t.id, sent)),
            (T3Target::NewThread(p), None) => t3_watch::watch_new_thread_in(&p.id, sent),
        }
    }
    // Plays after the stop line: lines wait for each other.
    tts::announce(if matches!(message.to, T3Target::NewThread(_)) { Line::NewChat } else { Line::Sent }, v);
}

fn send_answer(asking: &Asking, v: &VoiceSettings) {
    match apps::answer(&asking.thread, &asking.ask.request, &asking.answers) {
        Ok(()) => {
            tts::announce(Line::Sent, v);
        }
        Err(e) => {
            log::write(&format!("T3: answer not sent: {e:#}"));
            notify("Answer not sent to T3 Code", &format!("{e:#}"));
            tts::announce(Line::Error, v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(options: &[&str], own_words: bool) -> Part {
        Part { id: "q".into(), question: "Which way?".into(), options: options.iter().map(|o| o.to_string()).collect(), several: false, own_words }
    }

    fn hears(text: &str, p: &Part) -> Heard {
        hear(text, p, true, &VoiceSettings::default())
    }

    #[test]
    fn a_question_is_spoken_with_numbered_options() {
        let p = part(&["Small fix.", "Rewrite"], true);
        assert_eq!(spoken_part(&p, true), "Which way? One: Small fix. Two: Rewrite.");
        assert_eq!(spoken_part(&p, false), "Which way?");
    }

    #[test]
    fn answers_are_options_first_then_commands_then_own_words() {
        let p = part(&["Yes", "No"], true);
        // Without a question "yes" reads the answer and "no" ends the conversation.
        assert_eq!(hears("Yes.", &p), Heard::Answer("Yes".into()));
        assert_eq!(hears("no", &p), Heard::Answer("No".into()));
        assert_eq!(hears("say again", &p), Heard::Repeat);
        assert_eq!(hears("never mind", &p), Heard::Leave);
        assert_eq!(hears("Only on Fridays", &p), Heard::Answer("Only on Fridays".into()));
        assert_eq!(hears("Only on Fridays", &part(&["Yes", "No"], false)), Heard::NotAnOption);
        assert_eq!(hears("no", &part(&[], true)), Heard::Answer("no".into()));
        assert_eq!(hear("two", &p, false, &VoiceSettings::default()), Heard::Answer("two".into()));
    }

    #[test]
    fn the_selection_cannot_close_its_own_fence() {
        assert_eq!(with_selection("Fix", "a"), "Fix\n\nSelected text:\n```\na\n```");
        assert!(with_selection("Fix", "```\na\n```").contains("\n````\n```\na\n```\n````"));
    }

    fn route(to: To) -> Route {
        Route { to, text: "go".into(), worktree: true, model: None, steer: false }
    }

    #[test]
    fn a_new_chat_starts_in_the_project_of_the_picked_thread() {
        let t = T3Thread { id: "t".into(), project: "p".into(), project_title: "One".into(), title: "T".into(), machine: None };
        let m = message_for(route(To::New(None)), Some(T3Target::Thread(t.clone()))).unwrap();
        assert!(matches!(&m.to, T3Target::NewThread(p) if p.id == "p"));
        assert_eq!(rows(&m), (vec!["One · worktree".to_string()], true));
        // Nothing picked and nothing said: it has to wait.
        assert!(message_for(route(To::New(None)), None).is_none());
        assert!(message_for(route(To::Picked), None).is_none());
        // A name wins over the pick.
        let other = T3Thread { id: "x".into(), ..t.clone() };
        let m = message_for(route(To::Thread(other)), Some(T3Target::Thread(t))).unwrap();
        assert!(matches!(&m.to, T3Target::Thread(t) if t.id == "x"));
    }
}
