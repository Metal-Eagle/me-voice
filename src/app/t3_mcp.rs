//! The connection to T3 Code's own server on this machine, for what its CLI can't do: threads on
//! linked machines, questions with several parts, and reaching an agent in the middle of a turn.
//!
//! You approve me-voice once, in T3 Code's page in the browser (OAuth with PKCE, so there is no
//! secret in the app). The token is kept in Windows Credential Manager, never in a file or the
//! log, and only ever goes to 127.0.0.1. me-voice only sends messages and answers.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::app::apps::{Machine, T3Thread};
use crate::app::t3_watch::{Ask, Part};
use crate::app::update::url_encode;

const SCOPE: &str = "orchestration:read orchestration:operate";
const PROTOCOL: &str = "2025-06-18";
/// How long the approval page may stay open.
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);
/// Threads on other machines are looked up again after this long.
const THREADS_KEEP: Duration = Duration::from_secs(60);

#[derive(Clone, Serialize, Deserialize)]
struct Token {
    access: String,
    /// Unix seconds; 0 = not told.
    expires: i64,
}

impl Token {
    fn valid(&self) -> bool {
        self.expires == 0 || self.expires > chrono::Utc::now().timestamp() + 30
    }
}

/// Whether me-voice was approved and that approval hasn't run out.
pub fn connected() -> bool {
    store::load().is_some_and(|t| t.valid())
}

/// The day the approval runs out, when T3 Code told.
pub fn connected_until() -> Option<chrono::DateTime<chrono::Local>> {
    let token = store::load().filter(Token::valid)?;
    if token.expires == 0 {
        return None;
    }
    chrono::DateTime::from_timestamp(token.expires, 0).map(Into::into)
}

/// Forgets the token here. T3 Code lists me-voice under Authorized clients until it's revoked there.
pub fn disconnect() -> Result<()> {
    *SESSION.lock().unwrap_or_else(PoisonError::into_inner) = None;
    store::delete()
}

/// The version of the running T3 Code, empty when it isn't running.
pub fn version() -> String {
    #[cfg(windows)]
    let version = crate::app::apps::t3_home()
        .and_then(|home| std::fs::read_to_string(home.join("userdata").join("server-runtime.json")).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v["serverVersion"].as_str().map(String::from));
    #[cfg(not(windows))]
    let version = None::<String>;
    version.unwrap_or_default()
}

/// Where T3 Code's server answers. Only ever this computer: the token must not leave it.
fn origin() -> Result<String> {
    #[cfg(windows)]
    {
        let home = crate::app::apps::t3_home().ok_or_else(|| anyhow!("T3 Code folder not found"))?;
        let text = std::fs::read_to_string(home.join("userdata").join("server-runtime.json")).context("T3 Code isn't running")?;
        let value: Value = serde_json::from_str(&text)?;
        let origin = value["origin"].as_str().unwrap_or_default().trim_end_matches('/').to_string();
        ensure!(is_local(&origin), "T3 Code's server isn't on this computer");
        Ok(origin)
    }
    #[cfg(not(windows))]
    bail!("T3 Code is only supported on Windows")
}

fn is_local(origin: &str) -> bool {
    let Some(host) = origin.strip_prefix("http://") else { return false };
    let (name, port) = host.split_once(':').unwrap_or((host, "80"));
    matches!(name, "127.0.0.1" | "localhost") && port.parse::<u16>().is_ok()
}

fn agent(timeout: Duration) -> ureq::Agent {
    let config = ureq::Agent::config_builder().timeout_global(Some(timeout)).http_status_as_error(false).max_redirects(0).build();
    ureq::Agent::new_with_config(config)
}

// ---- Approval ----

/// Asks for approval in the browser and waits for it. `open` shows a page; `cancelled` stops the wait.
pub fn connect(open: impl Fn(&str), cancelled: &AtomicBool) -> Result<()> {
    let origin = origin()?;
    let http = agent(Duration::from_secs(15));
    let listener = TcpListener::bind(("127.0.0.1", 0)).context("waiting for the approval")?;
    let redirect = format!("http://127.0.0.1:{}/callback", listener.local_addr()?.port());

    let client = json!({
        "client_name": "me-voice",
        "redirect_uris": [redirect],
        "grant_types": ["authorization_code"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    let mut response = http.post(format!("{origin}/oauth/mcp/register")).header("Content-Type", "application/json").send(client.to_string())?;
    let body = response.body_mut().read_to_string()?;
    ensure!(response.status().is_success(), "T3 Code refused to register me-voice ({})", response.status());
    let client_id = serde_json::from_str::<Value>(&body)?["client_id"].as_str().map(String::from).ok_or_else(|| anyhow!("T3 Code gave no client id"))?;

    let (verifier, state) = (base64url(&random()?), base64url(&random()?));
    let resource = format!("{origin}/mcp");
    let query = [
        ("response_type", "code"),
        ("client_id", &client_id),
        ("redirect_uri", &redirect),
        ("state", &state),
        ("code_challenge", &challenge(&verifier)),
        ("code_challenge_method", "S256"),
        ("scope", SCOPE),
        ("resource", &resource),
    ];
    open(&format!("{origin}/oauth/mcp/authorize?{}", form(&query)));
    let code = wait_for_code(&listener, &state, cancelled)?;

    let fields = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", &redirect),
        ("client_id", &client_id),
        ("code_verifier", &verifier),
        ("resource", &resource),
    ];
    let mut response = http.post(format!("{origin}/oauth/mcp/token")).header("Content-Type", "application/x-www-form-urlencoded").send(form(&fields))?;
    let body = response.body_mut().read_to_string()?;
    ensure!(response.status().is_success(), "T3 Code gave no access ({})", response.status());
    let value: Value = serde_json::from_str(&body)?;
    let access = value["access_token"].as_str().ok_or_else(|| anyhow!("T3 Code gave no access"))?.to_string();
    let expires = value["expires_in"].as_i64().map_or(0, |s| chrono::Utc::now().timestamp() + s);
    store::save(&Token { access, expires })
}

/// Waits for the browser to come back with the code. Anything without our `state` is ignored.
fn wait_for_code(listener: &TcpListener, state: &str, cancelled: &AtomicBool) -> Result<String> {
    listener.set_nonblocking(true)?;
    let started = Instant::now();
    loop {
        ensure!(!cancelled.load(Ordering::Relaxed), "stopped");
        ensure!(started.elapsed() < APPROVAL_TIMEOUT, "not approved within 5 minutes");
        let Ok((mut stream, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut buffer = [0u8; 8192];
        let n = stream.read(&mut buffer).unwrap_or(0);
        let request = String::from_utf8_lossy(&buffer[..n]).into_owned();
        let answer = read_callback(&request, state);
        let (status, text) = match &answer {
            None => ("404 Not Found", "Nothing here."),
            Some(Ok(_)) => ("200 OK", "me-voice is connected. You can close this tab."),
            Some(Err(_)) => ("200 OK", "me-voice was not connected. You can close this tab."),
        };
        let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
        if let Some(answer) = answer {
            return answer;
        }
    }
}

/// The code in "GET /callback?code=...&state=... HTTP/1.1"; `None` when it isn't our callback.
fn read_callback(request: &str, state: &str) -> Option<Result<String>> {
    let target = request.lines().next()?.strip_prefix("GET ")?.split(' ').next()?;
    let query: HashMap<String, String> = target
        .strip_prefix("/callback?")?
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (k.to_string(), url_decode(v)))
        .collect();
    if query.get("state").map(String::as_str) != Some(state) {
        return None;
    }
    Some(match (query.get("code"), query.get("error")) {
        (Some(code), None) => Ok(code.clone()),
        (_, Some(e)) if e == "access_denied" => Err(anyhow!("you didn't approve it")),
        _ => Err(anyhow!("T3 Code didn't approve it")),
    })
}

fn form(fields: &[(&str, &str)]) -> String {
    fields.iter().map(|(k, v)| format!("{k}={}", url_encode(v))).collect::<Vec<_>>().join("&")
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn challenge(verifier: &str) -> String {
    use sha2::{Digest, Sha256};
    base64url(&Sha256::digest(verifier.as_bytes()))
}

fn base64url(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

#[cfg(windows)]
fn random() -> Result<[u8; 32]> {
    use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    let mut bytes = [0u8; 32];
    let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(), 32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    ensure!(status == 0, "Windows gave no random numbers");
    Ok(bytes)
}

#[cfg(not(windows))]
fn random() -> Result<[u8; 32]> {
    bail!("T3 Code is only supported on Windows")
}

// ---- Calls ----

struct Session {
    id: Option<String>,
}

/// The open session with the server; made on the first call.
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

/// Calls one of T3 Code's tools and returns its answer.
fn call(tool: &str, arguments: Value) -> Result<Value> {
    let token = store::load().filter(Token::valid).ok_or_else(|| anyhow!("me-voice isn't connected to T3 Code (T3 Code page)"))?;
    let url = format!("{}/mcp", origin()?);
    let http = agent(Duration::from_secs(20));
    let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
    let request = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool, "arguments": arguments}});
    // An old session (T3 Code restarted) is refused before anything happens, so then once more.
    for fresh in [false, true] {
        if fresh || session.is_none() {
            let hello = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": {"name": "me-voice", "version": crate::app::update::CURRENT}}});
            let reply = post(&http, &url, &token, None, &hello)?;
            check_status(reply.status)?;
            message_in(&reply.body, 1)?;
            *session = Some(Session { id: reply.session.clone() });
            post(&http, &url, &token, reply.session.as_deref(), &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
        }
        let reply = post(&http, &url, &token, session.as_ref().and_then(|s| s.id.as_deref()), &request)?;
        if reply.status == 404 && !fresh {
            continue;
        }
        check_status(reply.status)?;
        return tool_answer(&message_in(&reply.body, 2)?);
    }
    bail!("T3 Code doesn't answer")
}

struct Reply {
    status: u16,
    session: Option<String>,
    body: String,
}

fn post(http: &ureq::Agent, url: &str, token: &Token, session: Option<&str>, message: &Value) -> Result<Reply> {
    let mut request = http
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", PROTOCOL)
        .header("Authorization", format!("Bearer {}", token.access));
    if let Some(id) = session {
        request = request.header("Mcp-Session-Id", id);
    }
    let mut response = request.send(message.to_string()).context("T3 Code doesn't answer")?;
    let session = response.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()).map(String::from);
    Ok(Reply { status: response.status().as_u16(), session, body: response.body_mut().read_to_string()? })
}

fn check_status(status: u16) -> Result<()> {
    match status {
        200..=299 => Ok(()),
        401 | 403 => bail!("T3 Code no longer accepts me-voice: connect again on the T3 Code page"),
        _ => bail!("T3 Code answered {status}"),
    }
}

/// The JSON-RPC message with this id, from a plain body or an event stream.
fn message_in(body: &str, id: i64) -> Result<Value> {
    let ours = |v: &Value| v["id"].as_i64() == Some(id);
    if let Some(v) = serde_json::from_str::<Value>(body).ok().filter(|v| ours(v)) {
        return Ok(v);
    }
    let events = body.replace("\r\n", "\n");
    events
        .split("\n\n")
        .filter_map(|event| {
            let data: Vec<&str> = event.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim_start).collect();
            serde_json::from_str::<Value>(&data.join("\n")).ok()
        })
        .find(ours)
        .ok_or_else(|| anyhow!("T3 Code gave an answer me-voice doesn't understand"))
}

/// What a tool returned: its structured answer, else the JSON in its text.
fn tool_answer(message: &Value) -> Result<Value> {
    if let Some(e) = message["error"]["message"].as_str() {
        bail!("T3 Code: {e}");
    }
    let result = &message["result"];
    let text = result["content"].as_array().into_iter().flatten().find_map(|c| c["text"].as_str()).unwrap_or_default();
    if result["isError"].as_bool() == Some(true) {
        bail!("T3 Code: {}", text.chars().take(300).collect::<String>());
    }
    if result["structuredContent"].is_object() {
        return Ok(result["structuredContent"].clone());
    }
    serde_json::from_str(text).map_err(|_| anyhow!("T3 Code gave an answer me-voice doesn't understand"))
}

/// The arguments with the thread's machine added when it isn't this one.
fn on_machine(machine: Option<&Machine>, mut arguments: Value) -> Value {
    if let Some(m) = machine {
        arguments["environmentId"] = json!(m.id);
    }
    arguments
}

/// Sends a message to a thread: as its next turn, or right into the running one with `steer`.
pub fn send(thread: &T3Thread, text: &str, steer: bool) -> Result<()> {
    let mode = if steer { "auto" } else { "queue" };
    call("t3_thread_send", on_machine(thread.machine.as_ref(), json!({"threadId": thread.id, "message": text, "mode": mode}))).map(drop)
}

/// Answers every part of a question: (part id, answer).
pub fn answer(thread: &T3Thread, request: &str, answers: &[(String, String)]) -> Result<()> {
    let answers: serde_json::Map<String, Value> = answers.iter().map(|(id, a)| (id.clone(), json!(a))).collect();
    let arguments = json!({"action": "respond", "threadId": thread.id, "requestId": request, "answers": answers});
    call("t3_pending_request", on_machine(thread.machine.as_ref(), arguments)).map(drop)
}

/// How a thread on another machine is doing.
pub struct Remote {
    pub status: String,
    pub run: String,
    pub waiting: bool,
}

pub fn status(thread: &T3Thread) -> Result<Remote> {
    let value = call("t3_thread_read", on_machine(thread.machine.as_ref(), json!({"threadId": thread.id, "limit": 1, "maxCharsPerItem": 1})))?;
    let t = &value["thread"];
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    Ok(Remote { status: text(&t["status"]), run: text(&t["latestRunId"]), waiting: t["pendingRequestCount"].as_i64().unwrap_or(0) > 0 })
}

/// The newest thing the agent said in the thread.
pub fn last_message(thread: &T3Thread) -> Result<Option<String>> {
    let value = call("t3_thread_read", on_machine(thread.machine.as_ref(), json!({"threadId": thread.id, "limit": 20, "maxCharsPerItem": 20000})))?;
    let items = value["items"].as_array().cloned().unwrap_or_default();
    let newest = items.iter().filter(|i| i["type"] == "assistant_message").max_by_key(|i| i["position"].as_i64());
    Ok(newest.and_then(|i| i["text"].as_str()).filter(|t| !t.trim().is_empty()).map(String::from))
}

/// The question a thread is waiting on, if it is one (approvals aren't listed).
pub fn question(thread: &T3Thread) -> Result<Option<Ask>> {
    let machine = thread.machine.as_ref();
    let list = call("t3_pending_request", on_machine(machine, json!({"action": "list", "threadId": thread.id})))?;
    let Some(request) = list["requestIds"].get(0).and_then(Value::as_str) else { return Ok(None) };
    let value = call("t3_pending_request", on_machine(machine, json!({"action": "read", "threadId": thread.id, "requestId": request})))?;
    // The questions sit in the answer itself or one level down.
    let questions = std::iter::once(&value).chain(value.as_object().into_iter().flat_map(|o| o.values())).find_map(|v| v["questions"].as_array());
    Ok(questions.map(|q| Ask { request: request.to_string(), parts: q.iter().map(Part::from_json).collect() }).filter(|a| !a.parts.is_empty()))
}

/// Recent threads on every linked machine. Empty without a connection.
pub fn threads_elsewhere(per_machine: usize) -> Vec<T3Thread> {
    static CACHE: Mutex<Option<(Instant, Vec<T3Thread>)>> = Mutex::new(None);
    if !connected() {
        return Vec::new();
    }
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, threads)) = cache.as_ref().filter(|(at, _)| at.elapsed() < THREADS_KEEP) {
        return threads.clone();
    }
    let machines = crate::app::apps::machines().unwrap_or_else(|e| {
        crate::app::log::write(&format!("T3 machines: {e:#}"));
        Vec::new()
    });
    let mut found = Vec::new();
    for (machine, _) in machines {
        match threads_on(&machine, per_machine) {
            Ok(threads) => found.extend(threads),
            Err(e) => crate::app::log::write(&format!("T3 threads on another machine: {e:#}")),
        }
    }
    remember(&found);
    *cache = Some((Instant::now(), found.clone()));
    found
}

fn threads_on(machine: &Machine, limit: usize) -> Result<Vec<T3Thread>> {
    let projects = call("t3_project_list", on_machine(Some(machine), json!({"limit": 100})))?;
    let threads = call("t3_thread_list", on_machine(Some(machine), json!({"allProjects": true, "limit": limit})))?;
    Ok(read_threads(machine, &projects, &threads))
}

fn read_threads(machine: &Machine, projects: &Value, threads: &Value) -> Vec<T3Thread> {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let titles: HashMap<String, String> = projects["projects"].as_array().into_iter().flatten().map(|p| (text(&p["id"]), text(&p["title"]))).collect();
    let list = threads["threads"].as_array().into_iter().flatten();
    list.map(|t| {
        let project = text(&t["projectId"]);
        T3Thread { id: text(&t["threadId"]), project_title: titles.get(&project).cloned().unwrap_or_default(), project, title: text(&t["title"]), machine: Some(machine.clone()) }
    })
    .filter(|t| !t.id.is_empty())
    .collect()
}

/// Threads on other machines seen so far, by id, so an answer finds its way back.
static SEEN: Mutex<Option<HashMap<String, T3Thread>>> = Mutex::new(None);

fn remember(threads: &[T3Thread]) {
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    seen.get_or_insert_default().extend(threads.iter().map(|t| (t.id.clone(), t.clone())));
}

/// A thread by id, here or on another machine.
pub fn find(id: &str) -> Option<T3Thread> {
    let elsewhere = SEEN.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|s| s.get(id).cloned());
    elsewhere.or_else(|| crate::app::apps::thread(id))
}

// ---- The token ----

#[cfg(windows)]
mod store {
    use super::Token;
    use anyhow::{ensure, Result};
    use windows_sys::Win32::Security::Credentials::{CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn name() -> Vec<u16> {
        wide(&format!("me-voice{}/t3-code", crate::settings::instance_suffix()))
    }

    pub fn load() -> Option<Token> {
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        unsafe {
            if CredReadW(name().as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) == 0 || found.is_null() {
                return None;
            }
            let c = &*found;
            let token = (!c.CredentialBlob.is_null())
                .then(|| std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize))
                .and_then(|bytes| serde_json::from_slice(bytes).ok());
            CredFree(found.cast());
            token
        }
    }

    pub fn save(token: &Token) -> Result<()> {
        let mut blob = serde_json::to_vec(token)?;
        let (mut target, mut user) = (name(), wide("me-voice"));
        let mut c: CREDENTIALW = unsafe { std::mem::zeroed() };
        c.Type = CRED_TYPE_GENERIC;
        c.TargetName = target.as_mut_ptr();
        c.UserName = user.as_mut_ptr();
        c.CredentialBlob = blob.as_mut_ptr();
        c.CredentialBlobSize = blob.len() as u32;
        c.Persist = CRED_PERSIST_LOCAL_MACHINE;
        ensure!(unsafe { CredWriteW(&c, 0) } != 0, "Windows didn't store the approval: {}", std::io::Error::last_os_error());
        Ok(())
    }

    pub fn delete() -> Result<()> {
        if load().is_some() {
            ensure!(unsafe { CredDeleteW(name().as_ptr(), CRED_TYPE_GENERIC, 0) } != 0, "Windows didn't remove the approval");
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod store {
    use super::Token;

    pub fn load() -> Option<Token> {
        None
    }

    pub fn save(_token: &Token) -> anyhow::Result<()> {
        anyhow::bail!("T3 Code is only supported on Windows")
    }

    pub fn delete() -> anyhow::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_only_goes_to_this_computer() {
        assert!(is_local("http://127.0.0.1:3773") && is_local("http://localhost:3773"));
        for other in ["http://127.0.0.1.evil.com:80", "https://app.t3.codes", "http://192.168.1.4:3773", "http://127.0.0.1:80@evil.com", "http://127.0.0.1:x", ""] {
            assert!(!is_local(other), "{other}");
        }
    }

    #[test]
    fn pkce_matches_the_example_in_the_standard() {
        // RFC 7636, appendix B.
        assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!((base64url(b"f"), base64url(b"fo"), base64url(b"foo")), ("Zg".into(), "Zm8".into(), "Zm9v".into()));
    }

    #[test]
    fn only_our_own_callback_counts() {
        let get = |target: &str| read_callback(&format!("GET {target} HTTP/1.1\r\nHost: x\r\n"), "s1");
        assert_eq!(get("/callback?code=a%2Bb&state=s1").unwrap().unwrap(), "a+b");
        assert!(get("/callback?error=access_denied&state=s1").unwrap().is_err());
        assert!(get("/callback?code=a&state=other").is_none());
        assert!(get("/favicon.ico").is_none());
        assert!(read_callback("", "s1").is_none());
    }

    #[test]
    fn answers_come_as_json_or_as_events() {
        let json = r#"{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"{\"a\":1}"}]}}"#;
        assert_eq!(tool_answer(&message_in(json, 2).unwrap()).unwrap()["a"], 1);
        let events = format!("event: message\r\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"x\"}}\r\n\r\nevent: message\r\ndata: {json}\r\n\r\n");
        assert_eq!(tool_answer(&message_in(&events, 2).unwrap()).unwrap()["a"], 1);
        assert!(message_in(json, 3).is_err());
        let failed = r#"{"id":2,"result":{"isError":true,"content":[{"type":"text","text":"no such thread"}]}}"#;
        assert!(tool_answer(&message_in(failed, 2).unwrap()).unwrap_err().to_string().contains("no such thread"));
    }

    #[test]
    fn threads_elsewhere_get_their_project_and_machine() {
        let home = Machine { id: "env-1".into(), name: "Home".into() };
        let projects = json!({"projects": [{"id": "p1", "title": "notes"}]});
        let threads = json!({"threads": [{"threadId": "mcp:t1", "projectId": "p1", "title": "Fix sync"}, {"projectId": "p1"}]});
        let found = read_threads(&home, &projects, &threads);
        assert_eq!(found.iter().map(T3Thread::label).collect::<Vec<_>>(), ["Home · notes · Fix sync"]);
        assert_eq!(on_machine(Some(&home), json!({"threadId": "a"}))["environmentId"], "env-1");
        assert!(on_machine(None, json!({"threadId": "a"})).get("environmentId").is_none());
    }

    /// The whole approval against a stand-in for T3 Code's page: the browser comes back with the code.
    #[test]
    fn the_wait_ends_with_the_code_or_when_stopped() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let browser = std::thread::spawn(move || {
            for target in ["/favicon.ico", "/callback?code=wrong&state=nope", "/callback?code=right&state=s1"] {
                let mut s = std::net::TcpStream::connect(address).unwrap();
                write!(s, "GET {target} HTTP/1.1\r\n\r\n").unwrap();
                let mut answer = String::new();
                let _ = s.read_to_string(&mut answer);
            }
        });
        assert_eq!(wait_for_code(&listener, "s1", &AtomicBool::new(false)).unwrap(), "right");
        browser.join().unwrap();
        assert!(wait_for_code(&listener, "s1", &AtomicBool::new(true)).is_err());
    }
}
