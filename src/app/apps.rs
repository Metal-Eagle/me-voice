//! T3 Code: whether it's installed, and sending dictation to it through its CLI.

/// Whether a program name is T3 Code: `t3 code (beta).exe`, `t3 code.exe` or `t3code.exe`,
/// in any case. Not its uninstaller, and not other programs that merely start with "t3code".
pub fn is_t3_code_exe(name: &str) -> bool {
    let name = name.to_lowercase().replace(' ', "");
    name.strip_prefix("t3code").is_some_and(|rest| rest.ends_with(".exe") && (rest.starts_with('.') || rest.starts_with('(')))
}

/// Whether T3 Code is installed: its beta build lives in `%LOCALAPPDATA%\Programs\t3code`.
#[cfg(windows)]
pub fn t3_code_installed() -> bool {
    let Some(local) = std::env::var_os("LOCALAPPDATA") else { return false };
    let dir = std::path::PathBuf::from(local).join("Programs").join("t3code");
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    entries.flatten().any(|entry| is_t3_code_exe(&entry.file_name().to_string_lossy()))
}

#[cfg(not(windows))]
pub fn t3_code_installed() -> bool {
    false
}

/// T3 Code's data folder: `T3CODE_HOME` when set, else `%USERPROFILE%\.t3`.
#[cfg(windows)]
pub(crate) fn t3_home() -> Option<std::path::PathBuf> {
    match std::env::var_os("T3CODE_HOME") {
        Some(home) if !home.is_empty() => Some(home.into()),
        _ => std::env::var_os("USERPROFILE").map(|home| std::path::PathBuf::from(home).join(".t3")),
    }
}

/// A thread id ends up on a command line, so only accept what a UUID is made of, with the
/// `mcp:` prefix T3 gives threads started through its tools.
fn is_thread_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == ':')
}

/// Project ids are a UUID with a prefix, e.g. `mcp:1c5fb07e-…`.
fn is_project_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == ':')
}

/// Spoken at the start of a dictation, these start a new T3 chat with the rest as its first
/// message. A new chat in T3 doesn't exist until its first message, so there's nothing to send to.
const NEW_CHAT_WORDS: [&str; 2] = ["new chat", "nieuwe chat"];

/// The first message when the dictation starts with "new chat", without those words.
pub fn new_chat_message(text: &str) -> Option<&str> {
    let start = text.trim_start();
    NEW_CHAT_WORDS.iter().find_map(|words| {
        let head = start.get(..words.len())?;
        let rest = &start[words.len()..];
        // A whole word only: "new chats are…" is an ordinary dictation.
        let whole = rest.chars().next().is_none_or(|c| !c.is_alphanumeric());
        (head.eq_ignore_ascii_case(words) && whole).then(|| rest.trim_start_matches(|c: char| c.is_whitespace() || ",.:;!?".contains(c)))
    })
}

/// Another machine whose T3 Code is linked to the one here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub id: String,
    pub name: String,
}

/// A model T3 Code has used before, with the provider it runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct T3Model {
    pub instance: String,
    pub model: String,
}

/// A T3 Code thread the dictation can go to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct T3Thread {
    pub id: String,
    pub project: String,
    /// The name of the project, as in T3's project list.
    pub project_title: String,
    pub title: String,
    /// `None` = this machine.
    pub machine: Option<Machine>,
}

impl T3Thread {
    /// The title without the "$me" of a first message sent by me-voice.
    pub fn plain_title(&self) -> &str {
        plain_title(&self.title)
    }

    /// The row on the card: the machine when it's another one, the project's name, the thread's title.
    pub fn label(&self) -> String {
        let label = match (self.project_title.trim(), self.plain_title()) {
            ("", title) => title.to_string(),
            (project, "") => format!("{project} · Untitled thread"),
            (project, title) => format!("{project} · {title}"),
        };
        match &self.machine {
            Some(machine) => format!("{} · {label}", machine.name),
            None => label,
        }
    }

    /// Opens this thread in T3 Code.
    pub fn link(&self) -> Option<String> {
        let machine = self.machine.as_ref().map(|m| m.id.clone()).or_else(local_machine)?;
        let part = crate::app::update::url_encode;
        Some(format!("t3code://threads/{}/{}", part(&machine), part(&self.id)))
    }
}

/// A T3 Code project a new thread can start in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct T3Project {
    pub id: String,
    pub title: String,
    pub machine: Option<Machine>,
}

/// Where a dictation to T3 goes: an existing thread, or a new thread in a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum T3Target {
    Thread(T3Thread),
    NewThread(T3Project),
    /// "To all": every one of these.
    Many(Vec<T3Thread>),
}

/// A message on its way to T3 Code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub text: String,
    pub to: T3Target,
    /// A new thread gets its own git worktree.
    pub worktree: bool,
    /// For a new thread; `None` = the project's default.
    pub model: Option<T3Model>,
    /// Reach a running agent now instead of as its next turn.
    pub steer: bool,
}

/// How many recent threads (and projects) the card offers, picked with the number keys 1 to this.
pub const RECENT_THREADS: usize = 6;

/// SQL condition for the events T3 Code logs when a thread is visited, on `orchestration_events e`.
/// Newer T3 builds (since 2026-11-19) log `thread.visit-recorded` instead of `thread.visited`.
/// Subagent threads get visits too when their parent opens; they aren't threads you dictate to.
#[cfg(windows)]
const VISITS: &str = "e.event_type IN ('thread.visited', 'thread.visit-recorded') AND e.stream_id NOT LIKE 'thread:subagent:%'";

/// T3's state database, read-only, not immutable, so visits still sitting in the WAL file are seen too.
#[cfg(windows)]
pub(crate) fn open_state(home: &std::path::Path) -> anyhow::Result<rusqlite::Connection> {
    use rusqlite::{Connection, OpenFlags};
    let db = home.join("userdata").join("statev2.sqlite");
    let conn = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(std::time::Duration::from_secs(2))?;
    Ok(conn)
}

/// The threads and the projects the user opened most recently, newest first: the first thread
/// is where a dictation goes by default. Empty when T3 Code or its database isn't there.
#[cfg(windows)]
pub fn recent() -> (Vec<T3Thread>, Vec<T3Project>) {
    let result = t3_home().ok_or_else(|| anyhow::anyhow!("T3 Code folder not found")).and_then(|home| {
        let conn = open_state(&home)?;
        Ok((recent_threads_in(&conn, RECENT_THREADS)?, recent_projects_in(&conn, RECENT_THREADS)?))
    });
    result.unwrap_or_else(|e: anyhow::Error| {
        crate::app::log::write(&format!("T3 recent threads: {e:#}"));
        (Vec::new(), Vec::new())
    })
}

#[cfg(not(windows))]
pub fn recent() -> (Vec<T3Thread>, Vec<T3Project>) {
    (Vec::new(), Vec::new())
}

/// Everything here that can be named in "To Webshop: ..." or "new chat with opus".
#[cfg(windows)]
pub fn places() -> crate::text::t3_route::Places {
    let read = || -> anyhow::Result<crate::text::t3_route::Places> {
        let conn = open_state(&t3_home().ok_or_else(|| anyhow::anyhow!("T3 Code folder not found"))?)?;
        places_in(&conn)
    };
    read().unwrap_or_else(|e| {
        crate::app::log::write(&format!("T3 names: {e:#}"));
        Default::default()
    })
}

#[cfg(not(windows))]
pub fn places() -> crate::text::t3_route::Places {
    Default::default()
}

/// The threads and projects opened last come first, then the ones never opened in T3 Code's
/// window: a new chat started by voice is one of those.
#[cfg(windows)]
fn places_in(conn: &rusqlite::Connection) -> anyhow::Result<crate::text::t3_route::Places> {
    let (mut threads, mut projects) = (recent_threads_in(conn, 100)?, recent_projects_in(conn, 200)?);
    let mut query = conn.prepare(
        "SELECT t.thread_id, t.project_id, COALESCE(p.title, ''), COALESCE(t.title, '')
         FROM orchestration_v2_projection_threads t JOIN projection_projects p ON p.project_id = t.project_id
         WHERE t.archived_at IS NULL AND t.deleted_at IS NULL AND p.deleted_at IS NULL AND t.thread_id NOT LIKE 'thread:subagent:%'
           AND json_extract(t.payload_json, '$.lineage.parentThreadId') IS NULL
         ORDER BY t.updated_at DESC LIMIT 300",
    )?;
    let rows = query.query_map([], |row| {
        Ok(T3Thread { id: row.get(0)?, project: row.get(1)?, project_title: row.get(2)?, title: row.get(3)?, machine: None })
    })?;
    for t in rows.flatten().filter(|t| is_thread_id(&t.id) && is_project_id(&t.project)) {
        if !threads.iter().any(|known| known.id == t.id) {
            threads.push(t);
        }
    }
    let mut query = conn.prepare("SELECT project_id, COALESCE(title, '') FROM projection_projects WHERE deleted_at IS NULL")?;
    let rows = query.query_map([], |row| Ok(T3Project { id: row.get(0)?, title: row.get(1)?, machine: None }))?;
    for p in rows.flatten().filter(|p| is_project_id(&p.id)) {
        if !projects.iter().any(|known| known.id == p.id) {
            projects.push(p);
        }
    }
    Ok(crate::text::t3_route::Places { threads, projects, models: models_in(conn)? })
}

/// The models threads have used, the last one used first.
#[cfg(windows)]
fn models_in(conn: &rusqlite::Connection) -> anyhow::Result<Vec<T3Model>> {
    let mut query = conn.prepare(
        "SELECT json_extract(payload_json, '$.modelSelection.instanceId') AS instance, json_extract(payload_json, '$.modelSelection.model') AS model
         FROM orchestration_v2_projection_threads WHERE instance IS NOT NULL AND model IS NOT NULL
         GROUP BY instance, model ORDER BY MAX(updated_at) DESC",
    )?;
    let rows = query.query_map([], |row| Ok(T3Model { instance: row.get(0)?, model: row.get(1)? }))?;
    Ok(rows.flatten().filter(|m| is_model_name(&m.instance) && is_model_name(&m.model)).collect())
}

/// Model and provider names end up on a command line too.
#[cfg(any(windows, test))]
fn is_model_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 100 && !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:".contains(c))
}

/// The machines linked to this T3 Code, with why one can't be used (if so).
#[cfg(windows)]
pub fn machines() -> anyhow::Result<Vec<(Machine, Option<String>)>> {
    let conn = open_state(&t3_home().ok_or_else(|| anyhow::anyhow!("T3 Code folder not found"))?)?;
    let mut query = conn.prepare("SELECT environment_id, COALESCE(label, ''), last_error FROM peer_environment_links ORDER BY label")?;
    let rows = query.query_map([], |row| {
        let id: String = row.get(0)?;
        let name: String = row.get(1)?;
        let name = if name.trim().is_empty() { "Other machine".to_string() } else { name };
        Ok((Machine { id, name }, row.get::<_, Option<String>>(2)?))
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

#[cfg(not(windows))]
pub fn machines() -> anyhow::Result<Vec<(Machine, Option<String>)>> {
    Ok(Vec::new())
}

/// The id of this machine's T3 Code.
#[cfg(windows)]
fn local_machine() -> Option<String> {
    let id = std::fs::read_to_string(t3_home()?.join("userdata").join("environment-id")).ok()?;
    Some(id.trim().to_string()).filter(|id| !id.is_empty())
}

#[cfg(not(windows))]
fn local_machine() -> Option<String> {
    None
}

/// Projects ordered by when the user last opened one of their threads; deleted ones are left out.
#[cfg(windows)]
fn recent_projects_in(conn: &rusqlite::Connection, limit: usize) -> anyhow::Result<Vec<T3Project>> {
    let mut query = conn.prepare(&format!(
        "SELECT t.project_id, COALESCE(p.title, ''), MAX(json_extract(e.payload_json, '$.opens.openedAt')) AS opened
         FROM orchestration_events e JOIN orchestration_v2_projection_threads t ON t.thread_id = e.stream_id
         JOIN projection_projects p ON p.project_id = t.project_id
         WHERE {VISITS} AND p.deleted_at IS NULL
         GROUP BY t.project_id HAVING opened IS NOT NULL ORDER BY opened DESC LIMIT ?1"
    ))?;
    let rows = query.query_map([limit as i64], |row| Ok(T3Project { id: row.get(0)?, title: row.get(1)?, machine: None }))?;
    Ok(rows.flatten().filter(|p| is_project_id(&p.id)).collect())
}

/// Like `last_opened_thread_in`, ordered by when the user opened each thread, with its title;
/// archived and deleted threads, and threads of deleted projects, are left out.
#[cfg(windows)]
fn recent_threads_in(conn: &rusqlite::Connection, limit: usize) -> anyhow::Result<Vec<T3Thread>> {
    let mut query = conn.prepare(&format!(
        "SELECT e.stream_id, t.project_id, COALESCE(p.title, ''), COALESCE(t.title, ''), MAX(json_extract(e.payload_json, '$.opens.openedAt')) AS opened
         FROM orchestration_events e JOIN orchestration_v2_projection_threads t ON t.thread_id = e.stream_id
         JOIN projection_projects p ON p.project_id = t.project_id
         WHERE {VISITS} AND t.archived_at IS NULL AND t.deleted_at IS NULL AND p.deleted_at IS NULL
         GROUP BY e.stream_id HAVING opened IS NOT NULL ORDER BY opened DESC LIMIT ?1"
    ))?;
    let rows = query.query_map([limit as i64], |row| {
        Ok(T3Thread { id: row.get(0)?, project: row.get(1)?, project_title: row.get(2)?, title: row.get(3)?, machine: None })
    })?;
    Ok(rows.flatten().filter(|t| is_thread_id(&t.id) && is_project_id(&t.project)).collect())
}

/// The thread T3 Code's window in front is showing, read from its address
/// (`t3code://app/#/<environment>/<thread>`) through UI Automation. `None` when the window in
/// front isn't T3 Code, it shows no thread, or Windows won't tell.
#[cfg(windows)]
pub fn shown_thread() -> Option<String> {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    unsafe {
        // Only uninitialise if this call did the initialising (S_OK or S_FALSE both count as success).
        let initialised = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        // Chromium builds its accessibility tree only once asked, so the first read can be empty.
        let read = || std::panic::catch_unwind(|| read_shown_url()).ok().flatten();
        let url = read().or_else(|| {
            std::thread::sleep(std::time::Duration::from_millis(150));
            read()
        });
        if initialised {
            CoUninitialize();
        }
        let id = thread_in_url(&url?)?;
        is_thread_id(&id).then_some(id)
    }
}

#[cfg(not(windows))]
pub fn shown_thread() -> Option<String> {
    None
}

/// The address of the page in the window in front: the value of its document element.
/// Must run on a COM-initialised thread.
#[cfg(windows)]
unsafe fn read_shown_url() -> Option<String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationValuePattern, TreeScope_Descendants, UIA_ControlTypePropertyId,
        UIA_DocumentControlTypeId, UIA_ValuePatternId,
    };
    unsafe {
        let hwnd = windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None::<&windows::core::IUnknown>, CLSCTX_INPROC_SERVER).ok()?;
        let window = automation.ElementFromHandle(HWND(hwnd)).ok()?;
        let condition = automation
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &windows::Win32::System::Variant::VARIANT::from(UIA_DocumentControlTypeId.0))
            .ok()?;
        let document = window.FindFirst(TreeScope_Descendants, &condition).ok()?;
        let pattern = document.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).ok()?;
        Some(pattern.CurrentValue().ok()?.to_string())
    }
}

/// The thread id in a T3 Code address: the last part of the `#/…` route, `%3A` decoded.
#[cfg(any(windows, test))]
fn thread_in_url(url: &str) -> Option<String> {
    let route = url.split_once("#/")?.1;
    let route = route.split(['?', '#']).next()?;
    let mut parts = route.split('/').filter(|p| !p.is_empty());
    let (_environment, thread) = (parts.next()?, parts.next()?);
    Some(thread.replace("%3A", ":").replace("%3a", ":"))
}

/// One thread, by id, as on the card; `None` when it is unknown, archived or deleted.
#[cfg(windows)]
pub fn thread(id: &str) -> Option<T3Thread> {
    let home = t3_home()?;
    let conn = open_state(&home).ok()?;
    conn.query_row(
        "SELECT t.thread_id, t.project_id, COALESCE(p.title, ''), COALESCE(t.title, '')
         FROM orchestration_v2_projection_threads t JOIN projection_projects p ON p.project_id = t.project_id
         WHERE t.thread_id = ?1 AND t.archived_at IS NULL AND t.deleted_at IS NULL AND p.deleted_at IS NULL",
        [id],
        |row| Ok(T3Thread { id: row.get(0)?, project: row.get(1)?, project_title: row.get(2)?, title: row.get(3)?, machine: None }),
    )
    .ok()
    .filter(|t| is_thread_id(&t.id) && is_project_id(&t.project))
}

#[cfg(not(windows))]
pub fn thread(_id: &str) -> Option<T3Thread> {
    None
}

/// T3 also logs a visit when a thread that is open somewhere gets new agent activity, so the
/// newest visit can be a busy background thread. `opens.openedAt` is set only when the user
/// opens a thread, and those visits copy it, so the newest `openedAt` is the one they opened.
/// Returns that thread's id and its project's id (from the visit, or from the thread itself:
/// `thread.visit-recorded` no longer carries `projectId`).
#[cfg(windows)]
fn last_opened_thread_in(conn: &rusqlite::Connection) -> anyhow::Result<(String, String)> {
    let (id, project): (String, String) = conn.query_row(
        &format!(
            "SELECT e.stream_id, COALESCE(json_extract(e.payload_json, '$.projectId'), t.project_id)
             FROM orchestration_events e LEFT JOIN orchestration_v2_projection_threads t ON t.thread_id = e.stream_id
             WHERE {VISITS} AND json_extract(e.payload_json, '$.opens.openedAt') IS NOT NULL
             ORDER BY json_extract(e.payload_json, '$.opens.openedAt') DESC, e.sequence DESC LIMIT 1"
        ),
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    anyhow::ensure!(is_thread_id(&id), "T3 Code thread id looks wrong");
    anyhow::ensure!(is_project_id(&project), "T3 Code project id looks wrong");
    Ok((id, project))
}

/// Windows flag: start the child process without a console window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Sends the text to the T3 Code thread opened last, for when there was nothing to pick from.
/// Starting with "new chat" starts a new thread in the same project instead.
#[cfg(windows)]
pub fn t3_send(text: &str) -> anyhow::Result<()> {
    use anyhow::bail;
    let home = t3_home().ok_or_else(|| anyhow::anyhow!("T3 Code folder not found"))?;
    let (thread, project) = last_opened_thread_in(&open_state(&home)?)?;
    let (args, text) = match new_chat_message(text) {
        Some("") => bail!("\"new chat\" without a message"),
        Some(first) => (["thread", "start", project.as_str(), "-"], first),
        None => (["thread", "send", thread.as_str(), "-"], text),
    };
    run_cli(&args, &as_me(text, crate::settings::Settings::load().t3_send_as_me)).map(drop)
}

/// Sends a message where it has to go: through T3's CLI on this machine, through the connection
/// (`t3_mcp`) for another machine and to reach an agent in the middle of its turn.
pub fn deliver(message: &Message, sent_as_me: bool) -> anyhow::Result<()> {
    use anyhow::{bail, ensure};
    ensure!(!message.text.trim().is_empty(), "no message to send");
    let text = as_me(&message.text, sent_as_me);
    let to_thread = |t: &T3Thread| -> anyhow::Result<()> {
        ensure!(is_thread_id(&t.id), "T3 Code thread id looks wrong");
        if t.machine.is_some() || (message.steer && crate::app::t3_mcp::connected()) {
            return crate::app::t3_mcp::send(t, &text, message.steer);
        }
        run_cli(&["thread", "send", &t.id, "-"], &text).map(drop)
    };
    match &message.to {
        T3Target::Thread(t) => to_thread(t),
        T3Target::Many(threads) => {
            let failed: Vec<String> = threads.iter().filter_map(|t| to_thread(t).err().map(|e| format!("{}: {e:#}", t.label()))).collect();
            ensure!(failed.is_empty(), "{} of {} not sent: {}", failed.len(), threads.len(), failed.join("; "));
            Ok(())
        }
        T3Target::NewThread(p) if p.machine.is_some() => bail!("a new thread can only start on this machine"),
        T3Target::NewThread(p) => {
            ensure!(is_project_id(&p.id), "T3 Code project id looks wrong");
            run_cli(&start_args(p, message.worktree, message.model.as_ref()), &text).map(drop)
        }
    }
}

/// Answers a question an agent waits on: (part id, answer) for every part. T3's CLI can answer
/// a question with one part; the connection (`t3_mcp`) does the rest.
pub fn answer(thread: &T3Thread, request: &str, answers: &[(String, String)]) -> anyhow::Result<()> {
    use anyhow::ensure;
    if thread.machine.is_none() {
        ensure!(is_thread_id(&thread.id), "T3 Code thread id looks wrong");
        // Once it's answered, the CLI would send this as a new message.
        ensure!(crate::app::t3_watch::still_open(&thread.id, request), "the question isn't open any more");
        if let [(_, answer)] = answers {
            return run_cli(&["thread", "send", &thread.id, "-"], answer).map(drop);
        }
    }
    crate::app::t3_mcp::answer(thread, request, answers)
}

fn start_args<'a>(project: &'a T3Project, worktree: bool, model: Option<&'a T3Model>) -> Vec<&'a str> {
    let mut args = vec!["thread", "start", project.id.as_str(), "-"];
    if worktree {
        // From what the project folder has checked out now.
        args.extend(["--worktree", "HEAD"]);
    }
    if let Some(m) = model {
        args.extend(["--provider", m.instance.as_str(), "--model", m.model.as_str()]);
    }
    args
}

/// Runs T3's CLI with `input` on its standard input and returns what it prints.
#[cfg(windows)]
pub(crate) fn run_cli(args: &[&str], input: &str) -> anyhow::Result<String> {
    use anyhow::{anyhow, bail};
    use std::io::{Read, Write};
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    let home = t3_home().ok_or_else(|| anyhow!("T3 Code folder not found"))?;
    let cli = home.join("bin").join("t3.cmd");
    if !cli.is_file() {
        bail!("T3 CLI not found at {}", cli.display());
    }
    let mut child = Command::new(&cli)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;

    // The message goes in on its own thread, so a full pipe can't block the wait below.
    let mut stdin = child.stdin.take().ok_or_else(|| anyhow!("T3 CLI: no stdin"))?;
    let message = input.to_string();
    thread::spawn(move || {
        let _ = stdin.write_all(message.as_bytes());
    });
    let mut stderr = child.stderr.take().ok_or_else(|| anyhow!("T3 CLI: no stderr"))?;
    let errors = thread::spawn(move || {
        let mut out = String::new();
        let _ = stderr.read_to_string(&mut out);
        out
    });

    let mut stdout = child.stdout.take().ok_or_else(|| anyhow!("T3 CLI: no stdout"))?;
    let output = thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    });

    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(15) {
            // Kill the whole tree: the .cmd runs node, which could otherwise still send the
            // message after we've given up and typed it instead.
            let _ = Command::new("taskkill")
                .args(["/PID", &child.id().to_string(), "/T", "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
            let _ = child.kill();
            let _ = child.wait();
            bail!("T3 CLI did not finish within 15 seconds");
        }
        thread::sleep(Duration::from_millis(50));
    };
    if !status.success() {
        let errors = errors.join().unwrap_or_default();
        let first = errors.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("no error output");
        bail!("T3 CLI failed ({status}): {first}");
    }
    Ok(output.join().unwrap_or_default())
}

/// Marks a message to T3 as typed by you. T3 tells the agent that anything sent through its CLI
/// "came through T3 Code's tools, not from the user", except for messages starting with `/` or
/// a `$word`; so `$me ` goes in front. Slash commands keep their `/` first and are left alone.
const AS_ME_PREFIX: &str = "$me ";

/// T3 Code first names a thread after its first message, which can start with that prefix.
pub fn plain_title(title: &str) -> &str {
    let title = title.trim();
    title.strip_prefix(AS_ME_PREFIX).unwrap_or(title).trim_start()
}

fn as_me(text: &str, on: bool) -> String {
    let start = text.trim_start();
    if !on || start.starts_with('/') || start.starts_with(AS_ME_PREFIX) || start == AS_ME_PREFIX.trim_end() {
        return text.to_string();
    }
    format!("{AS_ME_PREFIX}{start}")
}

/// T3 Code only exists on Windows here.
#[cfg(not(windows))]
pub fn t3_send(_text: &str) -> anyhow::Result<()> {
    Err(anyhow::anyhow!("T3 Code is only supported on Windows"))
}

#[cfg(not(windows))]
pub(crate) fn run_cli(_args: &[&str], _input: &str) -> anyhow::Result<String> {
    Err(anyhow::anyhow!("T3 Code is only supported on Windows"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_me_puts_the_prefix_in_front_once() {
        assert_eq!(as_me("Fix the build", true), "$me Fix the build");
        assert_eq!(as_me("  Fix the build", true), "$me Fix the build");
        assert_eq!(as_me("Fix the build", false), "Fix the build");
        assert_eq!(as_me("$me Fix the build", true), "$me Fix the build");
        assert_eq!(as_me("$me", true), "$me");
        assert_eq!(as_me("$media budget", true), "$me $media budget");
        assert_eq!(as_me("/compact", true), "/compact");
        assert_eq!(as_me("line one\nline two", true), "$me line one\nline two");
    }

    #[test]
    fn a_new_thread_gets_its_options_on_the_command_line() {
        let p = T3Project { id: "mcp:p1".into(), title: "One".into(), machine: None };
        let m = T3Model { instance: "claudeAgent".into(), model: "claude-opus-5-6".into() };
        assert_eq!(start_args(&p, false, None), ["thread", "start", "mcp:p1", "-"]);
        assert_eq!(
            start_args(&p, true, Some(&m)),
            ["thread", "start", "mcp:p1", "-", "--worktree", "HEAD", "--provider", "claudeAgent", "--model", "claude-opus-5-6"]
        );
        assert!(is_model_name("github-copilot/gpt-5.6-sol"));
        assert!(!is_model_name("x & del") && !is_model_name("--wait") && !is_model_name(""));
    }

    #[test]
    fn a_thread_elsewhere_shows_its_machine() {
        let mut t = T3Thread { id: "mcp:a".into(), project: "p".into(), project_title: "notes".into(), title: "Fix sync".into(), machine: None };
        assert_eq!(t.label(), "notes · Fix sync");
        t.machine = Some(Machine { id: "env-1".into(), name: "Home".into() });
        assert_eq!(t.label(), "Home · notes · Fix sync");
        assert_eq!(t.link().unwrap(), "t3code://threads/env-1/mcp%3Aa");
    }

    #[cfg(windows)]
    #[test]
    fn names_reach_threads_and_projects_that_were_never_opened() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE orchestration_events (sequence INTEGER, stream_id TEXT, event_type TEXT, payload_json TEXT);
             CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT, project_id TEXT, title TEXT, archived_at TEXT, deleted_at TEXT, updated_at TEXT, payload_json TEXT);
             CREATE TABLE projection_projects (project_id TEXT, title TEXT, deleted_at TEXT);
             INSERT INTO projection_projects VALUES ('mcp:p1', 'One', NULL), ('mcp:p2', 'Two', NULL), ('mcp:p3', 'Gone', '2026');
             INSERT INTO orchestration_v2_projection_threads VALUES
               ('aaaa', 'mcp:p1', 'Opened', NULL, NULL, '1', '{}'), ('mcp:bbbb', 'mcp:p1', 'By voice', NULL, NULL, '9', '{}'),
               ('cccc', 'mcp:p1', 'Archived', '2026', NULL, '8', '{}'), ('dddd', 'mcp:p3', 'Project gone', NULL, NULL, '7', '{}'),
               ('eeee', 'mcp:p1', 'Child', NULL, NULL, '6', '{\"lineage\":{\"parentThreadId\":\"aaaa\"}}');
             INSERT INTO orchestration_events VALUES (1, 'aaaa', 'thread.visited', '{\"opens\":{\"openedAt\":1000}}');",
        )
        .unwrap();
        let places = places_in(&conn).unwrap();
        assert_eq!(places.threads.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["Opened", "By voice"]);
        assert_eq!(places.projects.iter().map(|p| p.title.as_str()).collect::<Vec<_>>(), ["One", "Two"]);
    }

    #[cfg(windows)]
    #[test]
    fn models_come_last_used_first_without_odd_names() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_threads (payload_json TEXT, updated_at TEXT);
             INSERT INTO orchestration_v2_projection_threads VALUES
               ('{\"modelSelection\":{\"instanceId\":\"claude\",\"model\":\"opus-1\"}}', '1'),
               ('{\"modelSelection\":{\"instanceId\":\"claude\",\"model\":\"haiku-1\"}}', '2'),
               ('{\"modelSelection\":{\"instanceId\":\"claude\",\"model\":\"opus-1\"}}', '3'),
               ('{\"modelSelection\":{\"instanceId\":\"claude\",\"model\":\"x & del\"}}', '4'),
               ('{}', '5');",
        )
        .unwrap();
        let names: Vec<_> = models_in(&conn).unwrap().into_iter().map(|m| m.model).collect();
        assert_eq!(names, ["opus-1", "haiku-1"]);
    }

    #[test]
    fn t3_code_exe_matches_t3_only() {
        assert!(is_t3_code_exe("t3 code (beta).exe"));
        assert!(is_t3_code_exe("T3 Code (Beta).exe"));
        assert!(is_t3_code_exe("t3 code.exe"));
        assert!(is_t3_code_exe("t3code.exe"));
        assert!(is_t3_code_exe("T3Code.EXE"));
        assert!(!is_t3_code_exe("uninstall t3 code (beta).exe"));
        assert!(!is_t3_code_exe("t3codex.exe"));
        assert!(!is_t3_code_exe("t3code-server.exe"));
        assert!(!is_t3_code_exe("ms-teams.exe"));
        assert!(!is_t3_code_exe("t3 code (beta)"));
    }

    #[test]
    fn thread_in_url_reads_the_route() {
        assert_eq!(
            thread_in_url("t3code://app/#/1f1e7a65-23a6/f27ddbec-791a").as_deref(),
            Some("f27ddbec-791a")
        );
        assert_eq!(thread_in_url("t3code://app/#/env/mcp%3Ac022-b7").as_deref(), Some("mcp:c022-b7"));
        assert_eq!(thread_in_url("t3code://app/#/env/abc?tab=diff").as_deref(), Some("abc"));
        assert_eq!(thread_in_url("t3code://app/#/env"), None);
        assert_eq!(thread_in_url("t3code://app/"), None);
    }

    /// Reproduces the wrong-thread bug: background activity on B after the user opened A.
    #[cfg(windows)]
    #[test]
    fn last_opened_thread_ignores_activity_visits() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE orchestration_events (sequence INTEGER, stream_id TEXT, event_type TEXT, payload_json TEXT);
             CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT, project_id TEXT);
             INSERT INTO orchestration_events VALUES
               (1, 'bbbb', 'thread.visited', '{\"projectId\":\"mcp:p1\",\"opens\":{\"openedAt\":1000}}'),
               (2, 'aaaa', 'thread.visited', '{\"projectId\":\"mcp:p2\",\"opens\":{\"openedAt\":2000}}'),
               (3, 'bbbb', 'thread.visited', '{\"projectId\":\"mcp:p1\",\"opens\":{\"openedAt\":1000}}'),
               (4, 'cccc', 'thread.visited', '{\"opens\":null}'),
               (5, 'aaaa', 'run.updated', '{}');",
        )
        .unwrap();
        assert_eq!(last_opened_thread_in(&conn).unwrap(), ("aaaa".to_string(), "mcp:p2".to_string()));
    }

    #[cfg(windows)]
    #[test]
    fn recent_threads_newest_opened_first_without_archived() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE orchestration_events (sequence INTEGER, stream_id TEXT, event_type TEXT, payload_json TEXT);
             CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT, project_id TEXT, title TEXT, archived_at TEXT, deleted_at TEXT);
             CREATE TABLE projection_projects (project_id TEXT, title TEXT, deleted_at TEXT);
             INSERT INTO projection_projects VALUES ('mcp:p1', 'One', NULL), ('mcp:p2', 'Two', NULL), ('mcp:p3', 'Gone', '2026');
             INSERT INTO orchestration_v2_projection_threads VALUES
               ('aaaa', 'mcp:p1', 'First', NULL, NULL), ('mcp:bbbb', 'mcp:p2', 'Second', NULL, NULL),
               ('cccc', 'mcp:p1', 'Old', '2026', NULL), ('dddd', 'mcp:p1', 'Never opened', NULL, NULL),
               ('eeee', 'mcp:p3', 'Deleted project', NULL, NULL);
             INSERT INTO orchestration_events VALUES
               (1, 'aaaa', 'thread.visited', '{\"opens\":{\"openedAt\":1000}}'),
               (2, 'mcp:bbbb', 'thread.visited', '{\"opens\":{\"openedAt\":2000}}'),
               (3, 'aaaa', 'thread.visited', '{\"opens\":{\"openedAt\":3000}}'),
               (7, 'eeee', 'thread.visited', '{\"opens\":{\"openedAt\":5000}}'),
               (4, 'mcp:bbbb', 'thread.visited', '{\"opens\":{\"openedAt\":2000}}'),
               (5, 'cccc', 'thread.visited', '{\"opens\":{\"openedAt\":4000}}'),
               (6, 'dddd', 'thread.visited', '{\"opens\":null}');",
        )
        .unwrap();
        let titles: Vec<_> = recent_threads_in(&conn, 6).unwrap().into_iter().map(|t| (t.project_title, t.title)).collect();
        assert_eq!(titles, [("One".into(), "First".into()), ("Two".to_string(), "Second".to_string())]);
        assert_eq!(recent_threads_in(&conn, 1).unwrap().len(), 1);
        let projects: Vec<_> = recent_projects_in(&conn, 6).unwrap().into_iter().map(|p| p.title).collect();
        assert_eq!(projects, ["One", "Two"]);
    }

    /// Newer T3 builds log `thread.visit-recorded`, without `projectId`, and also visit subagent threads.
    #[cfg(windows)]
    #[test]
    fn newer_visit_events_count_and_subagents_do_not() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE orchestration_events (sequence INTEGER, stream_id TEXT, event_type TEXT, payload_json TEXT);
             CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT, project_id TEXT, title TEXT, archived_at TEXT, deleted_at TEXT);
             CREATE TABLE projection_projects (project_id TEXT, title TEXT, deleted_at TEXT);
             INSERT INTO projection_projects VALUES ('mcp:p1', 'One', NULL), ('mcp:p2', 'Two', NULL);
             INSERT INTO orchestration_v2_projection_threads VALUES
               ('old', 'mcp:p1', 'Old', NULL, NULL), ('new', 'mcp:p2', 'New', NULL, NULL),
               ('thread:subagent:abc', 'mcp:p2', 'review:aa', NULL, NULL);
             INSERT INTO orchestration_events VALUES
               (1, 'old', 'thread.visited', '{\"projectId\":\"mcp:p1\",\"opens\":{\"openedAt\":1000}}'),
               (3, 'new', 'thread.visit-recorded', '{\"lastVisitedAt\":\"x\",\"opens\":{\"openedAt\":2000}}'),
               (4, 'thread:subagent:abc', 'thread.visit-recorded', '{\"opens\":{\"openedAt\":2001}}');",
        )
        .unwrap();
        let titles: Vec<_> = recent_threads_in(&conn, 6).unwrap().into_iter().map(|t| t.title).collect();
        assert_eq!(titles, ["New", "Old"]);
        assert_eq!(last_opened_thread_in(&conn).unwrap(), ("new".to_string(), "mcp:p2".to_string()));
        let projects: Vec<_> = recent_projects_in(&conn, 6).unwrap().into_iter().map(|p| p.title).collect();
        assert_eq!(projects, ["Two", "One"]);
    }

    #[test]
    fn new_chat_words_start_a_new_chat() {
        assert_eq!(new_chat_message("New chat, fix the build."), Some("fix the build."));
        assert_eq!(new_chat_message("  new chat: kijk naar de tests"), Some("kijk naar de tests"));
        assert_eq!(new_chat_message("Nieuwe chat. Maak een plan"), Some("Maak een plan"));
        assert_eq!(new_chat_message("New chat."), Some(""));
        assert_eq!(new_chat_message("New chats are fine"), None);
        assert_eq!(new_chat_message("Open a new chat please"), None);
        assert_eq!(new_chat_message("new"), None);
    }

    #[test]
    fn project_id_accepts_t3_ids_only() {
        assert!(is_project_id("mcp:1c5fb07e-5ea9-4d6e-b0fa-d0351d948890"));
        assert!(!is_project_id(""));
        assert!(!is_project_id("mcp:x & del"));
    }

    #[test]
    fn thread_id_accepts_uuid_and_rejects_shell_text() {
        assert!(is_thread_id("37f31e6f-0151-40e9-8bc0-e62d96c6549d"));
        assert!(is_thread_id(&"a".repeat(80)));
        assert!(!is_thread_id(""));
        assert!(!is_thread_id("a b"));
        assert!(!is_thread_id("x;del"));
        assert!(!is_thread_id("../x"));
        assert!(is_thread_id("mcp:b623482d-c4e0-40ed-a9bf-9497ad681124"));
        assert!(!is_thread_id(&"a".repeat(81)));
    }
}
