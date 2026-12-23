//! Watches the T3 Code threads the user sent a message to by voice, and reports what they are
//! doing, so the app can speak it: started, still working, waiting for an OK, a question,
//! finished or failed.
//!
//! T3's state database is read-only and polled every 2 s, but only while something is watched.
//! With nothing watched the watcher thread sleeps on a condition variable, so it costs no CPU.
//! With "all my threads" on, it looks for running threads every 5 s. Threads on other machines
//! are asked about every 10 s, each on its own thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, Once, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::app::apps::{self, T3Thread};

/// How often the database is read while something is watched.
const POLL: Duration = Duration::from_secs(2);
/// A thread that hasn't started a run this long after it was sent to is forgotten.
const START_TIMEOUT: Duration = Duration::from_secs(120);
/// How often running threads are looked for with "all my threads".
const FIND_ALL: Duration = Duration::from_secs(5);
/// How often a thread on another machine is asked about, and for how long at most.
const POLL_ELSEWHERE: Duration = Duration::from_secs(10);
const FOLLOW_ELSEWHERE: Duration = Duration::from_secs(6 * 60 * 60);

/// A question an agent asks, with everything needed to answer it.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub request: String,
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub id: String,
    pub question: String,
    pub options: Vec<String>,
    /// More than one option may be picked.
    pub several: bool,
    /// Your own words are fine too.
    pub own_words: bool,
}

impl Part {
    pub fn from_json(q: &serde_json::Value) -> Part {
        let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().trim().to_string();
        Part {
            id: text(&q["id"]),
            question: text(&q["question"]),
            options: q["options"].as_array().into_iter().flatten().map(|o| text(&o["label"])).filter(|l| !l.is_empty()).collect(),
            several: q["multiSelect"].as_bool().unwrap_or(false),
            own_words: q["allowCustomAnswer"].as_bool().unwrap_or(true),
        }
    }
}

/// What a thread is doing, for the T3 Code page, "status" and the briefing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doing {
    Question,
    NeedsOk,
    Working,
    Failed,
    Finished,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Overview {
    pub thread: T3Thread,
    pub doing: Doing,
    /// When it started (working, waiting) or ended (finished, failed), Unix ms.
    pub at_ms: i64,
}

impl Overview {
    fn name(&self) -> String {
        spoken_name(&self.thread.project_title, &self.thread.title)
    }
}

/// A watched thread, as spoken: its id and its short spoken name.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadInfo {
    pub id: String,
    pub name: String,
}

/// Something that happened to a watched thread.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
pub enum WatchEvent {
    Working(ThreadInfo),
    StillWorking(Vec<ThreadInfo>),
    NeedsOk(ThreadInfo),
    /// With the thread to answer, when it was found.
    Question(ThreadInfo, Ask, Option<T3Thread>),
    Finished(ThreadInfo),
    Failed(ThreadInfo),
}

/// One thread (or one project's next thread) being followed.
struct Watch {
    /// `None` until the new thread in `project` has appeared.
    id: Option<String>,
    project: Option<String>,
    /// Empty until the thread is found in T3's database.
    name: String,
    /// Runs requested at or after this (Unix ms) belong to this watch; so does a run already running.
    since_ms: i64,
    since: Instant,
    /// Open requests already announced (or already open when the watch began).
    announced: Vec<String>,
    baselined: bool,
    /// Ordinal of the run being followed.
    run: Option<i64>,
    said_working: bool,
    running_since: Option<Instant>,
    /// Still-working lines already spoken.
    reminders: u32,
    /// The state from the last poll: "working", "waiting for your OK", "has a question", or "".
    label: &'static str,
    /// Found by "all my threads", not sent to by voice: only what matters is told.
    found: bool,
}

impl Watch {
    fn new(id: Option<String>, project: Option<String>, since_ms: i64) -> Watch {
        Watch {
            id,
            project,
            name: String::new(),
            since_ms,
            since: Instant::now(),
            announced: Vec::new(),
            baselined: false,
            run: None,
            said_working: false,
            running_since: None,
            reminders: 0,
            label: "",
            found: false,
        }
    }
}

struct Inner {
    watches: Vec<Watch>,
    status: Vec<(ThreadInfo, &'static str)>,
    /// Events from threads on other machines, waiting to be told.
    elsewhere: Vec<WatchEvent>,
    /// How often everything was forgotten: what a poll had in hand then is forgotten too.
    stops: u32,
}

static STATE: Mutex<Inner> = Mutex::new(Inner { watches: Vec::new(), status: Vec::new(), elsewhere: Vec::new(), stops: 0 });
static WAKE: Condvar = Condvar::new();
static ALL: AtomicBool = AtomicBool::new(false);

/// Follow every thread that runs, not only the ones sent to by voice.
pub fn follow_all(on: bool) {
    // Under the lock, so the watcher can't miss it between its check and its wait.
    let mut s = state();
    ALL.store(on, Ordering::Relaxed);
    if !on {
        s.watches.retain(|w| !w.found);
    }
    WAKE.notify_all();
}

/// Forgets everything that is being followed (T3 Code was switched off).
pub fn stop() {
    let mut s = state();
    ALL.store(false, Ordering::Relaxed);
    s.watches.clear();
    s.status.clear();
    s.elsewhere.clear();
    s.stops = s.stops.wrapping_add(1);
}

/// Follows a thread on another machine that was just sent to. `before` is its last run before that.
pub fn watch_elsewhere(thread: T3Thread, before: String) {
    std::thread::spawn(move || {
        let info = ThreadInfo { id: thread.id.clone(), name: spoken_name(&thread.project_title, &thread.title) };
        let started = Instant::now();
        let (mut told, mut asked) = (false, String::new());
        while started.elapsed() < FOLLOW_ELSEWHERE {
            std::thread::sleep(POLL_ELSEWHERE);
            let now = match crate::app::t3_mcp::status(&thread) {
                Ok(now) => now,
                Err(e) => {
                    crate::app::log::write(&format!("T3 watch elsewhere: {e:#}"));
                    if !crate::app::t3_mcp::connected() {
                        return;
                    }
                    continue;
                }
            };
            let mut events = Vec::new();
            if now.waiting {
                match crate::app::t3_mcp::question(&thread) {
                    Ok(Some(ask)) if ask.request != asked => {
                        asked = ask.request.clone();
                        events.push(WatchEvent::Question(info.clone(), ask, Some(thread.clone())));
                    }
                    Ok(None) if asked != "ok" => {
                        asked = "ok".into();
                        events.push(WatchEvent::NeedsOk(info.clone()));
                    }
                    Ok(_) => {}
                    Err(e) => crate::app::log::write(&format!("T3 watch elsewhere: {e:#}")),
                }
            } else if now.run != before {
                match now.status.as_str() {
                    "completed" => events.push(WatchEvent::Finished(info.clone())),
                    "failed" => events.push(WatchEvent::Failed(info.clone())),
                    "interrupted" | "cancelled" | "rolled_back" => return,
                    _ if !told => {
                        told = true;
                        events.push(WatchEvent::Working(info.clone()));
                    }
                    _ => {}
                }
            }
            let done = events.iter().any(|e| matches!(e, WatchEvent::Finished(_) | WatchEvent::Failed(_)));
            if !events.is_empty() {
                state().elsewhere.extend(events);
                WAKE.notify_all();
            }
            if done {
                return;
            }
        }
    });
}

/// What the threads on this machine are doing: everything that runs or waits for you, and what
/// ended since `since_ms`. Waiting first, then working, then the newest that ended.
pub fn overview(since_ms: i64) -> anyhow::Result<Vec<Overview>> {
    Db::open().ok_or_else(|| anyhow::anyhow!("can't read T3 Code's data"))?.overview(since_ms)
}

/// "Status": what runs or waits now, in one or a few sentences.
pub fn status_text() -> String {
    let active: Vec<Overview> = overview(i64::MAX).unwrap_or_default();
    if active.is_empty() {
        return "Nothing is running right now.".into();
    }
    active
        .iter()
        .map(|o| {
            let doing = match o.doing {
                Doing::Question => "has a question",
                Doing::NeedsOk => "needs your OK",
                _ => "working",
            };
            format!("{}: {doing}.", o.name())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// "What did I miss": what ended since the last briefing (or today), what waits and what runs.
pub fn briefing() -> String {
    let marker = crate::settings::data_dir().join("t3-briefing.txt");
    let today = chrono::Local::now().date_naive().and_hms_opt(0, 0, 0).and_then(|t| t.and_local_timezone(chrono::Local).earliest());
    let today = today.map_or(0, |t| t.timestamp_millis());
    let last = std::fs::read_to_string(&marker).ok().and_then(|t| t.trim().parse::<i64>().ok()).unwrap_or(0);
    let now = now_ms();
    match overview(last.max(today)) {
        Ok(list) => {
            if let Err(e) = std::fs::write(&marker, now.to_string()) {
                crate::app::log::write(&format!("T3 briefing: {e}"));
            }
            briefing_text(&list, last > today)
        }
        Err(e) => {
            crate::app::log::write(&format!("T3 briefing: {e:#}"));
            "I can't read T3 Code right now.".into()
        }
    }
}

fn briefing_text(list: &[Overview], since_last: bool) -> String {
    let names = |doing: Doing| -> Vec<String> { list.iter().filter(|o| o.doing == doing).map(Overview::name).collect() };
    let mut said = Vec::new();
    for (doing, one, more) in [
        (Doing::Question, "has a question", "have a question"),
        (Doing::NeedsOk, "needs your OK", "need your OK"),
        (Doing::Failed, "failed", "failed"),
        (Doing::Finished, "is finished", "are finished"),
        (Doing::Working, "is still working", "are still working"),
    ] {
        let names = names(doing);
        // More than four names is a list nobody remembers.
        let rest = names.len().saturating_sub(4);
        let shown = &names[..names.len() - rest];
        match shown {
            [] => {}
            [name] => said.push(format!("{name} {one}.")),
            [..] if rest > 0 => said.push(format!("{} {more}: {}, and {rest} more.", names.len(), shown.join("; "))),
            [head @ .., last] => said.push(format!("{} {more}: {}, and {last}.", names.len(), head.join("; "))),
        }
    }
    if said.is_empty() {
        return if since_last { "Nothing new since the last briefing.".into() } else { "Nothing happened yet today.".into() };
    }
    said.join(" ")
}

/// Whether this question still waits for an answer. Afterwards an answer would be a new message.
pub fn still_open(thread: &str, request: &str) -> bool {
    Db::open().and_then(|db| db.open_requests(thread).ok()).is_some_and(|open| open.iter().any(|r| r.id == request))
}

/// Local threads that are working now (not the ones that wait for you): for "to all".
pub fn working_threads() -> Vec<T3Thread> {
    let all = overview(i64::MAX).unwrap_or_default();
    all.into_iter().filter(|o| o.doing == Doing::Working).map(|o| o.thread).collect()
}

fn state() -> MutexGuard<'static, Inner> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Start watching this thread (the user just sent to it by voice). `sent_ms` is from just before
/// sending: what an agent asks while the message is still being delivered is news.
pub fn watch_thread(id: &str, sent_ms: i64) {
    let mut s = state();
    if let Some(w) = s.watches.iter_mut().find(|w| w.id.as_deref() == Some(id)) {
        // Found by "all my threads" and now sent to: from here on everything is told.
        w.found = false;
        return;
    }
    s.watches.push(Watch::new(Some(id.to_string()), None, sent_ms));
    WAKE.notify_all();
}

/// A new thread was started in this project: watch the newest thread created in it since `sent_ms`.
pub fn watch_new_thread_in(project_id: &str, sent_ms: i64) {
    let mut s = state();
    s.watches.push(Watch::new(None, Some(project_id.to_string()), sent_ms));
    WAKE.notify_all();
}

/// Starts the background watcher once (later calls do nothing). `on_event` is called from the
/// watcher thread. `still_every` returns the current `say_still_working_minutes` (0 = never).
#[allow(dead_code)]
pub fn start(on_event: impl Fn(WatchEvent) + Send + 'static, still_every: impl Fn() -> u32 + Send + 'static) {
    static ONCE: Once = Once::new();
    ONCE.call_once(move || {
        let spawned = std::thread::Builder::new().name("t3-watch".into()).spawn(move || run(on_event, still_every));
        if let Err(e) = spawned {
            crate::app::log::write(&format!("T3 watch: can't start the watcher thread: {e}"));
        }
    });
}

/// Watched threads that aren't idle, with a short state: "working", "waiting for your OK", "has a question".
pub fn status() -> Vec<(ThreadInfo, &'static str)> {
    state().status.clone()
}

/// Newest assistant message of the thread (raw markdown), if any.
#[allow(dead_code)]
pub fn last_message(thread_id: &str) -> Option<String> {
    let db = Db::open()?;
    match db.last_message(thread_id) {
        Ok(text) => text,
        Err(e) => {
            crate::app::log::write(&format!("T3 watch: last message: {e:#}"));
            None
        }
    }
}

/// Short spoken name: project title + first 4 words of the thread title, e.g. "me-voice, plan text to speech".
/// Generic titles ("New thread", empty) use just the project.
#[allow(dead_code)]
pub fn spoken_name(project_title: &str, thread_title: &str) -> String {
    let project = speakable(project_title, usize::MAX);
    let title = crate::app::apps::plain_title(thread_title);
    let generic = title.is_empty() || title.eq_ignore_ascii_case("new thread") || title.eq_ignore_ascii_case("untitled thread");
    let thread = if generic { String::new() } else { speakable(title, 4) };
    match (project.is_empty(), thread.is_empty()) {
        (false, false) => format!("{project}, {thread}"),
        (false, true) => project,
        (true, false) => thread,
        (true, true) => "T3 thread".to_string(),
    }
}

/// The first `words` words of `text`, with punctuation that sounds bad when spoken removed.
fn speakable(text: &str, words: usize) -> String {
    let cleaned: String = text
        .chars()
        .filter(|c| !matches!(c, '\'' | '\u{2019}'))
        .map(|c| if c.is_alphanumeric() || c == '-' { c } else { ' ' })
        .collect();
    cleaned
        .split_whitespace()
        .map(|w| w.trim_matches('-'))
        .filter(|w| !w.is_empty())
        .take(words)
        .collect::<Vec<_>>()
        .join(" ")
}

/// How long after the last reminder (or after running began) the next still-working line is due.
/// First after `every_minutes`, then 5 minutes later, then every 10 minutes.
fn still_working_gap(every_minutes: u32, reminders: u32) -> Duration {
    let first = Duration::from_secs(u64::from(every_minutes) * 60);
    match reminders {
        0 => first,
        1 => first + Duration::from_secs(5 * 60),
        n => first + Duration::from_secs(5 * 60) + Duration::from_secs(10 * 60) * (n - 1),
    }
}

fn run(on_event: impl Fn(WatchEvent), still_every: impl Fn() -> u32) {
    // The first look at "all my threads" only learns what is there already.
    let mut looked: Option<Instant> = None;
    loop {
        let elsewhere = {
            let mut s = state();
            while s.watches.is_empty() && s.elsewhere.is_empty() && !ALL.load(Ordering::Relaxed) {
                s = WAKE.wait(s).unwrap_or_else(PoisonError::into_inner);
            }
            std::mem::take(&mut s.elsewhere)
        };
        elsewhere.into_iter().for_each(&on_event);
        std::thread::sleep(POLL);
        if !ALL.load(Ordering::Relaxed) {
            looked = None;
        } else if looked.is_none_or(|at| at.elapsed() >= FIND_ALL) {
            find_all(looked.is_none());
            looked = Some(Instant::now());
        }
        let every = still_every();
        // T3's database and window can take seconds to answer. The app itself needs the lock too,
        // so it is only held to take the watches out and to put them back.
        let mut polled = {
            let mut s = state();
            if s.watches.is_empty() {
                continue;
            }
            Inner { watches: std::mem::take(&mut s.watches), status: Vec::new(), elsewhere: Vec::new(), stops: s.stops }
        };
        let events = poll(&mut polled, every, Instant::now());
        if put_back(&mut state(), polled, ALL.load(Ordering::Relaxed)) {
            events.into_iter().for_each(&on_event);
        }
    }
}

/// Puts the watches back after a poll, next to what was added meanwhile. Returns false when
/// everything was forgotten during the poll.
fn put_back(s: &mut Inner, polled: Inner, all: bool) -> bool {
    if s.stops != polled.stops {
        return false;
    }
    s.status = polled.status;
    let added = std::mem::replace(&mut s.watches, polled.watches);
    for w in added {
        match s.watches.iter_mut().find(|known| known.id.is_some() && known.id == w.id) {
            // Sent to while it was already followed: from here on everything is told.
            Some(known) => known.found = false,
            None => s.watches.push(w),
        }
    }
    if !all {
        s.watches.retain(|w| !w.found);
    }
    true
}

/// Starts following every thread that runs and isn't followed yet.
fn find_all(first: bool) {
    let running = match overview(i64::MAX) {
        Ok(list) => list,
        Err(e) => {
            crate::app::log::write(&format!("T3 watch, all threads: {e:#}"));
            return;
        }
    };
    let mut s = state();
    if !ALL.load(Ordering::Relaxed) {
        return;
    }
    for o in running {
        if s.watches.iter().any(|w| w.id.as_deref() == Some(o.thread.id.as_str())) {
            continue;
        }
        let mut w = Watch::new(Some(o.thread.id), None, now_ms());
        w.found = true;
        w.said_working = true;
        // A question that is already there is only old news at the first look.
        w.baselined = !first;
        s.watches.push(w);
    }
}

/// One poll over every watch, taken out of the shared state. The events are delivered afterwards.
fn poll(s: &mut Inner, still_every: u32, now: Instant) -> Vec<WatchEvent> {
    let mut events = Vec::new();
    let Some(db) = Db::open() else {
        // No database (T3 not installed or unreadable): give up on watches that never started.
        s.watches.retain(|w| w.run.is_some() || now.duration_since(w.since) <= START_TIMEOUT);
        return events;
    };

    let mut kept: Vec<Watch> = Vec::new();
    let mut statuses = Vec::new();
    for mut w in std::mem::take(&mut s.watches) {
        let mut news = Vec::new();
        let step = check(&db, &mut w, now, &mut news);
        // What you didn't ask for isn't told about the thread you're looking at.
        if w.found && !news.is_empty() && apps::shown_thread() == w.id {
            news.clear();
        }
        events.append(&mut news);
        match step {
            Ok(Step::Gone) => {}
            Ok(Step::Keep(label)) => {
                w.label = label;
                if let (Some(id), false) = (&w.id, label.is_empty()) {
                    statuses.push((ThreadInfo { id: id.clone(), name: w.name.clone() }, label));
                }
                kept.push(w);
            }
            Err(e) => {
                crate::app::log::write(&format!("T3 watch: {e:#}"));
                kept.push(w);
            }
        }
    }
    s.status = statuses;
    drop_doubles(&mut kept);

    // Still-working lines: every thread due in this poll goes into one event. The shown thread is
    // skipped (and stays due until it's not shown), so shown_thread() is only asked when something is due.
    let due: Vec<usize> = if still_every == 0 {
        Vec::new()
    } else {
        kept.iter()
            .enumerate()
            .filter(|(_, w)| {
                w.label == "working"
                    && !w.found
                    && w.id.is_some()
                    && w.running_since.is_some_and(|since| now.duration_since(since) >= still_working_gap(still_every, w.reminders))
            })
            .map(|(i, _)| i)
            .collect()
    };
    if !due.is_empty() {
        let shown = apps::shown_thread();
        let mut threads = Vec::new();
        for i in due {
            let w = &mut kept[i];
            let Some(id) = w.id.clone() else { continue };
            if shown.as_deref() == Some(id.as_str()) {
                continue;
            }
            w.reminders += 1;
            threads.push(ThreadInfo { id, name: w.name.clone() });
        }
        if !threads.is_empty() {
            events.push(WatchEvent::StillWorking(threads));
        }
    }

    s.watches = kept;
    events
}

/// A new chat started by voice can be found by "all my threads" before its own watch knows which
/// thread it became. Yours stays, so nothing is told twice.
fn drop_doubles(watches: &mut Vec<Watch>) {
    let mine: Vec<String> = watches.iter().filter(|w| !w.found).filter_map(|w| w.id.clone()).collect();
    watches.retain(|w| !w.found || !w.id.as_ref().is_some_and(|id| mine.contains(id)));
}

enum Step {
    /// The watch is over: finished, failed, cancelled, or it never started.
    Gone,
    /// Still watching, in this state ("" = not shown on the status list yet).
    Keep(&'static str),
}

/// Looks at one watch, pushes the events it has for this poll and says what state it is in.
fn check(db: &Db, w: &mut Watch, now: Instant, events: &mut Vec<WatchEvent>) -> anyhow::Result<Step> {
    if w.id.is_none() {
        let Some(project) = w.project.clone() else { return Ok(Step::Gone) };
        match db.newest_thread_in(&project, w.since_ms)? {
            Some(id) => w.id = Some(id),
            None if now.duration_since(w.since) > START_TIMEOUT => {
                crate::app::log::write(&format!("T3 watch: no new thread appeared in project {project}"));
                return Ok(Step::Gone);
            }
            None => return Ok(Step::Keep("")),
        }
    }
    let Some(id) = w.id.clone() else { return Ok(Step::Gone) };
    if w.name.is_empty() {
        match apps::thread(&id) {
            Some(t) => w.name = spoken_name(&t.project_title, &t.title),
            None => {
                crate::app::log::write(&format!("T3 watch: thread {id} not found, not watching it"));
                return Ok(Step::Gone);
            }
        }
    }
    let info = ThreadInfo { id: id.clone(), name: w.name.clone() };

    let open = db.open_requests(&id)?;
    if !w.baselined {
        // Whatever was already waiting before the watch began is not news.
        w.baselined = true;
        w.announced = open.iter().filter(|r| r.created_ms < w.since_ms).map(|r| r.id.clone()).collect();
    }

    if let Some(run) = db.latest_run(&id)? {
        let ours = w.run == Some(run.ordinal) || run.requested_ms >= w.since_ms || run.status == "running";
        if ours {
            w.run = Some(run.ordinal);
            match run.status.as_str() {
                "running" => {
                    if !w.said_working {
                        w.said_working = true;
                        events.push(WatchEvent::Working(info.clone()));
                    }
                    w.running_since.get_or_insert(now);
                }
                "completed" => {
                    events.push(WatchEvent::Finished(info));
                    return Ok(Step::Gone);
                }
                "failed" => {
                    events.push(WatchEvent::Failed(info));
                    return Ok(Step::Gone);
                }
                "interrupted" | "cancelled" => return Ok(Step::Gone),
                _ => {}
            }
        }
    }
    if w.run.is_none() && now.duration_since(w.since) > START_TIMEOUT {
        crate::app::log::write(&format!("T3 watch: thread {id} never started, forgotten"));
        return Ok(Step::Gone);
    }

    let mut has_question = false;
    let mut has_approval = false;
    for Request { id: request, kind, .. } in &open {
        let is_question = kind.as_str() == "user_input";
        if is_question {
            has_question = true;
        } else {
            has_approval = true;
        }
        if w.announced.iter().any(|a| a == request) {
            continue;
        }
        w.announced.push(request.clone());
        let event = if is_question {
            let parts = db.question_parts(request).unwrap_or_else(|e| {
                crate::app::log::write(&format!("T3 watch: question: {e:#}"));
                Vec::new()
            });
            WatchEvent::Question(info.clone(), Ask { request: request.clone(), parts }, crate::app::t3_mcp::find(&id))
        } else {
            WatchEvent::NeedsOk(info.clone())
        };
        events.push(event);
    }
    Ok(Step::Keep(if has_question {
        "has a question"
    } else if has_approval {
        "waiting for your OK"
    } else {
        "working"
    }))
}

/// A request that waits on the user.
struct Request {
    id: String,
    kind: String,
    created_ms: i64,
}

/// A run of a thread, as T3 records it.
struct Run {
    ordinal: i64,
    status: String,
    requested_ms: i64,
}

/// T3's state database, opened read-only for one poll.
#[cfg(windows)]
struct Db(rusqlite::Connection);

#[cfg(windows)]
impl Db {
    fn open() -> Option<Db> {
        let home = apps::t3_home()?;
        match apps::open_state(&home) {
            Ok(conn) => Some(Db(conn)),
            Err(e) => {
                crate::app::log::write(&format!("T3 watch: {e:#}"));
                None
            }
        }
    }

    /// The newest thread of the project created at or after `since_ms`.
    fn newest_thread_in(&self, project: &str, since_ms: i64) -> anyhow::Result<Option<String>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .0
            .query_row(
                "SELECT thread_id FROM orchestration_v2_projection_threads
                 WHERE project_id = ?1 AND archived_at IS NULL AND deleted_at IS NULL
                   AND CAST((julianday(created_at) - 2440587.5) * 86400000 AS INTEGER) >= ?2
                 ORDER BY created_at DESC LIMIT 1",
                rusqlite::params![project, since_ms],
                |r| r.get::<_, String>(0),
            )
            .optional()?)
    }

    fn latest_run(&self, thread: &str) -> anyhow::Result<Option<Run>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .0
            .query_row(
                "SELECT ordinal, status,
                        CAST((julianday(requested_at) - 2440587.5) * 86400000 AS INTEGER)
                 FROM orchestration_v2_projection_runs WHERE thread_id = ?1
                 ORDER BY ordinal DESC LIMIT 1",
                [thread],
                |r| {
                    Ok(Run {
                        ordinal: r.get(0)?,
                        status: r.get(1)?,
                        requested_ms: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    })
                },
            )
            .optional()?)
    }

    /// The requests still waiting on the user.
    fn open_requests(&self, thread: &str) -> anyhow::Result<Vec<Request>> {
        let mut stmt = self.0.prepare(
            "SELECT runtime_request_id, kind, CAST((julianday(created_at) - 2440587.5) * 86400000 AS INTEGER)
             FROM orchestration_v2_projection_runtime_requests
             WHERE thread_id = ?1 AND status NOT IN ('resolved', 'cancelled') ORDER BY created_at",
        )?;
        let rows = stmt.query_map([thread], |r| {
            Ok(Request { id: r.get(0)?, kind: r.get(1)?, created_ms: r.get::<_, Option<i64>>(2)?.unwrap_or(0) })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// The questions of a `user_input` request: they're in the turn item, not the request.
    fn question_parts(&self, request: &str) -> anyhow::Result<Vec<Part>> {
        use rusqlite::OptionalExtension;
        let json = self
            .0
            .query_row(
                "SELECT json_extract(payload_json, '$.questions') FROM orchestration_v2_projection_turn_items
                 WHERE type = 'user_input_request' AND json_extract(payload_json, '$.requestId') = ?1 LIMIT 1",
                [request],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        let questions: Vec<serde_json::Value> = json.map(|j| serde_json::from_str(&j)).transpose()?.unwrap_or_default();
        Ok(questions.iter().map(Part::from_json).collect())
    }

    /// See `overview`. Threads an agent started are left out, like in T3's own list.
    fn overview(&self, since_ms: i64) -> anyhow::Result<Vec<Overview>> {
        let mut query = self.0.prepare(
            "SELECT t.thread_id, t.project_id, COALESCE(p.title, ''), COALESCE(t.title, ''), r.status,
                    CAST((julianday(r.requested_at) - 2440587.5) * 86400000 AS INTEGER),
                    CAST((julianday(r.completed_at) - 2440587.5) * 86400000 AS INTEGER) AS ended,
                    (SELECT MAX(q.kind = 'user_input') FROM orchestration_v2_projection_runtime_requests q
                      WHERE q.thread_id = t.thread_id AND q.status NOT IN ('resolved', 'cancelled')) AS asks
             FROM orchestration_v2_projection_threads t
             JOIN projection_projects p ON p.project_id = t.project_id
             JOIN orchestration_v2_projection_runs r ON r.thread_id = t.thread_id
              AND r.ordinal = (SELECT MAX(ordinal) FROM orchestration_v2_projection_runs WHERE thread_id = t.thread_id)
             WHERE t.archived_at IS NULL AND t.deleted_at IS NULL AND p.deleted_at IS NULL
               AND t.thread_id NOT LIKE 'thread:subagent:%'
               AND json_extract(t.payload_json, '$.lineage.parentThreadId') IS NULL
               AND (r.completed_at IS NULL OR ended >= ?1)",
        )?;
        let rows = query.query_map([since_ms], |r| {
            let thread = T3Thread { id: r.get(0)?, project: r.get(1)?, project_title: r.get(2)?, title: r.get(3)?, machine: None };
            Ok((thread, r.get::<_, String>(4)?, r.get::<_, Option<i64>>(5)?, r.get::<_, Option<i64>>(6)?, r.get::<_, Option<bool>>(7)?))
        })?;
        let mut list = Vec::new();
        for row in rows {
            let (thread, status, started, ended, asks) = row?;
            let doing = match (status.as_str(), asks) {
                ("completed", _) => Doing::Finished,
                ("failed", _) => Doing::Failed,
                ("interrupted" | "cancelled" | "rolled_back", _) => continue,
                (_, Some(true)) => Doing::Question,
                (_, Some(false)) => Doing::NeedsOk,
                (_, None) => Doing::Working,
            };
            list.push(Overview { thread, doing, at_ms: ended.or(started).unwrap_or(0) });
        }
        let group = |d: Doing| match d {
            Doing::Question | Doing::NeedsOk => 0,
            Doing::Working => 1,
            Doing::Failed | Doing::Finished => 2,
        };
        list.sort_by_key(|o| (group(o.doing), -o.at_ms));
        Ok(list)
    }

    fn last_message(&self, thread: &str) -> anyhow::Result<Option<String>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .0
            .query_row(
                "SELECT json_extract(payload_json, '$.text') FROM orchestration_v2_projection_messages
                 WHERE thread_id = ?1 AND role = 'assistant' AND trim(json_extract(payload_json, '$.text')) <> ''
                 ORDER BY created_at DESC LIMIT 1",
                [thread],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }
}

/// Non-Windows builds have no T3 database: `open` never succeeds, so the other methods are never reached.
#[cfg(not(windows))]
struct Db;

#[cfg(not(windows))]
impl Db {
    fn open() -> Option<Db> {
        None
    }

    fn newest_thread_in(&self, _project: &str, _since_ms: i64) -> anyhow::Result<Option<String>> {
        Ok(None)
    }

    fn latest_run(&self, _thread: &str) -> anyhow::Result<Option<Run>> {
        Ok(None)
    }

    fn open_requests(&self, _thread: &str) -> anyhow::Result<Vec<Request>> {
        Ok(Vec::new())
    }

    fn question_parts(&self, _request: &str) -> anyhow::Result<Vec<Part>> {
        Ok(Vec::new())
    }

    fn overview(&self, _since_ms: i64) -> anyhow::Result<Vec<Overview>> {
        Ok(Vec::new())
    }

    fn last_message(&self, _thread: &str) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_name_is_project_and_first_four_title_words() {
        assert_eq!(spoken_name("me-voice", "Plan text to speech for the app"), "me-voice, Plan text to speech");
        assert_eq!(spoken_name("me-voice", "Plan"), "me-voice, Plan");
    }

    #[test]
    fn spoken_name_drops_generic_and_empty_titles() {
        assert_eq!(spoken_name("me-voice", "New thread"), "me-voice");
        assert_eq!(spoken_name("me-voice", "  new THREAD "), "me-voice");
        assert_eq!(spoken_name("me-voice", ""), "me-voice");
        assert_eq!(spoken_name("", "Fix it"), "Fix it");
        assert_eq!(spoken_name("", ""), "T3 thread");
    }

    #[test]
    fn spoken_name_strips_punctuation() {
        assert_eq!(spoken_name("My App: v2", "What's next? (really) - ok!"), "My App v2, Whats next really ok");
        assert_eq!(spoken_name("a_b", "x/y.z"), "a b, x y z");
    }

    #[test]
    fn a_question_is_read_with_its_options() {
        let q = serde_json::json!({"id": "Which colour?", "question": "Which colour?", "multiSelect": true,
            "options": [{"label": "Red", "description": "x"}, {"label": "Green"}, {"label": " "}]});
        let part = Part::from_json(&q);
        assert_eq!((part.id.as_str(), part.options.len(), part.several, part.own_words), ("Which colour?", 2, true, true));
        assert!(!Part::from_json(&serde_json::json!({"allowCustomAnswer": false})).own_words);
    }

    fn doing(project: &str, doing: Doing) -> Overview {
        let thread = T3Thread { id: project.into(), project: "p".into(), project_title: project.into(), title: String::new(), machine: None };
        Overview { thread, doing, at_ms: 0 }
    }

    #[test]
    fn the_briefing_starts_with_what_waits_for_you() {
        let list = [doing("A", Doing::Finished), doing("B", Doing::Question), doing("C", Doing::Finished), doing("D", Doing::Working)];
        assert_eq!(briefing_text(&list, true), "B has a question. 2 are finished: A, and C. D is still working.");
        assert_eq!(briefing_text(&[], true), "Nothing new since the last briefing.");
        assert_eq!(briefing_text(&[], false), "Nothing happened yet today.");
        let many: Vec<Overview> = ["A", "B", "C", "D", "E", "F"].map(|p| doing(p, Doing::Finished)).to_vec();
        assert_eq!(briefing_text(&many, true), "6 are finished: A; B; C; D, and 2 more.");
    }

    #[cfg(windows)]
    #[test]
    fn overview_shows_what_runs_waits_and_ended() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE projection_projects (project_id TEXT, title TEXT, deleted_at TEXT);
             CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT, project_id TEXT, title TEXT, archived_at TEXT, deleted_at TEXT, payload_json TEXT);
             CREATE TABLE orchestration_v2_projection_runs (thread_id TEXT, ordinal INTEGER, status TEXT, requested_at TEXT, completed_at TEXT);
             CREATE TABLE orchestration_v2_projection_runtime_requests (thread_id TEXT, kind TEXT, status TEXT);
             INSERT INTO projection_projects VALUES ('p', 'One', NULL);
             INSERT INTO orchestration_v2_projection_threads VALUES
               ('works', 'p', 'W', NULL, NULL, '{}'), ('asks', 'p', 'Q', NULL, NULL, '{}'), ('ok', 'p', 'O', NULL, NULL, '{}'),
               ('done', 'p', 'D', NULL, NULL, '{}'), ('old', 'p', 'X', NULL, NULL, '{}'), ('gone', 'p', 'G', '2026', NULL, '{}'),
               ('child', 'p', 'C', NULL, NULL, '{\"lineage\":{\"parentThreadId\":\"works\"}}'), ('thread:subagent:a', 'p', 'S', NULL, NULL, '{}');
             INSERT INTO orchestration_v2_projection_runs VALUES
               ('works', 1, 'failed', '2026-12-22T08:00:00Z', '2026-12-22T08:01:00Z'), ('works', 2, 'running', '2026-12-22T09:00:00Z', NULL),
               ('asks', 1, 'running', '2026-12-22T09:00:00Z', NULL), ('ok', 1, 'running', '2026-12-22T09:30:00Z', NULL),
               ('done', 1, 'completed', '2026-12-22T09:00:00Z', '2026-12-22T10:00:00Z'), ('old', 1, 'completed', '2026-12-21T09:00:00Z', '2026-12-21T10:00:00Z'),
               ('gone', 1, 'running', '2026-12-22T09:00:00Z', NULL), ('child', 1, 'running', '2026-12-22T09:00:00Z', NULL),
               ('thread:subagent:a', 1, 'running', '2026-12-22T09:00:00Z', NULL);
             INSERT INTO orchestration_v2_projection_runtime_requests VALUES
               ('asks', 'user_input', 'pending'), ('ok', 'command', 'pending'), ('works', 'user_input', 'resolved');",
        )
        .unwrap();
        let since = chrono::DateTime::parse_from_rfc3339("2026-12-22T00:00:00Z").unwrap().timestamp_millis();
        let db = Db(conn);
        let seen: Vec<_> = db.overview(since).unwrap().into_iter().map(|o| (o.thread.id, o.doing)).collect();
        let want = [("ok", Doing::NeedsOk), ("asks", Doing::Question), ("works", Doing::Working), ("done", Doing::Finished)];
        assert_eq!(seen, want.map(|(id, d)| (id.to_string(), d)));
        // Without "since", only what is going on now.
        assert_eq!(db.overview(i64::MAX).unwrap().len(), 3);
    }

    #[cfg(windows)]
    #[test]
    fn a_question_asked_while_sending_is_news() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_runs (thread_id TEXT, ordinal INTEGER, status TEXT, requested_at TEXT);
             CREATE TABLE orchestration_v2_projection_runtime_requests (runtime_request_id TEXT, thread_id TEXT, kind TEXT, status TEXT, created_at TEXT);
             CREATE TABLE orchestration_v2_projection_turn_items (type TEXT, payload_json TEXT);
             INSERT INTO orchestration_v2_projection_runs VALUES ('t', 1, 'running', '2026-12-22T09:00:01Z');
             INSERT INTO orchestration_v2_projection_runtime_requests VALUES
               ('before', 't', 'user_input', 'pending', '2026-12-22T08:59:00Z'), ('after', 't', 'user_input', 'pending', '2026-12-22T09:00:02Z');",
        )
        .unwrap();
        let sent = chrono::DateTime::parse_from_rfc3339("2026-12-22T09:00:00Z").unwrap().timestamp_millis();
        let mut w = Watch::new(Some("t".into()), None, sent);
        w.name = "T".into();
        let mut events = Vec::new();
        check(&Db(conn), &mut w, Instant::now(), &mut events).unwrap();
        let asked: Vec<_> = events.iter().filter_map(|e| if let WatchEvent::Question(_, ask, _) = e { Some(ask.request.as_str()) } else { None }).collect();
        assert_eq!(asked, ["after"]);
    }

    #[test]
    fn what_changes_during_a_poll_is_kept() {
        let watch = |id: &str, found: bool| Watch { found, ..Watch::new(Some(id.into()), None, 0) };
        let inner = |watches: Vec<Watch>, stops: u32| Inner { watches, status: Vec::new(), elsewhere: Vec::new(), stops };
        let left = |s: &Inner| -> Vec<(String, bool)> { s.watches.iter().map(|w| (w.id.clone().unwrap(), w.found)).collect() };
        // Meanwhile "a" was sent to and "c" is new.
        let mut s = inner(vec![watch("a", false), watch("c", false)], 0);
        assert!(put_back(&mut s, inner(vec![watch("a", true), watch("b", true)], 0), true));
        assert_eq!(left(&s), [("a".into(), false), ("b".into(), true), ("c".into(), false)]);
        // "All my threads" was switched off meanwhile.
        let mut s = inner(Vec::new(), 0);
        assert!(put_back(&mut s, inner(vec![watch("a", false), watch("b", true)], 0), false));
        assert_eq!(left(&s), [("a".into(), false)]);
        // T3 Code was switched off meanwhile.
        let mut s = inner(Vec::new(), 1);
        assert!(!put_back(&mut s, inner(vec![watch("a", false)], 0), true));
        assert!(s.watches.is_empty());
    }

    #[test]
    fn a_new_chat_is_not_followed_twice() {
        let watch = |id: &str, found: bool| Watch { found, ..Watch::new(Some(id.into()), None, 0) };
        let mut list = vec![watch("new", true), watch("other", true), watch("new", false)];
        drop_doubles(&mut list);
        let left: Vec<_> = list.iter().map(|w| (w.id.as_deref().unwrap(), w.found)).collect();
        assert_eq!(left, [("other", true), ("new", false)]);
    }

    #[test]
    fn still_working_schedule_backs_off() {
        let min = |m: u64| Duration::from_secs(m * 60);
        assert_eq!(still_working_gap(2, 0), min(2));
        assert_eq!(still_working_gap(2, 1), min(7));
        assert_eq!(still_working_gap(2, 2), min(17));
        assert_eq!(still_working_gap(2, 3), min(27));
        assert_eq!(still_working_gap(1, 0), min(1));
        assert_eq!(still_working_gap(1, 1), min(6));
    }
}
