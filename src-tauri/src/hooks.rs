//! The local hook server. Claude's hooks (run by the app's own binary, `parti hook <event>`)
//! POST each event here; the server turns them into a status per session: working, needs you, idle
//! (done) or exited. Only requests with the session's token are accepted. Status rules follow
//! CC-Dashboard `packages/core/src/status.js` (`applyEvent`, `isIdleReminder`).

use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use uuid::Uuid;

/// Largest hook body accepted. Hooks only carry small payloads; anything bigger is refused.
const MAX_BODY: usize = 8 * 1024 * 1024;
/// How long a connection may stay silent before the server gives up on it.
const SERVER_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a finished answer waits for the client to close (see `respond`).
const LINGER_TIMEOUT: Duration = Duration::from_millis(200);
/// How long a change waits for the person's answer before it is denied.
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(600);
/// How long the hook relay waits for the app. Longer than the approval wait, so the answer arrives first.
pub const RELAY_TIMEOUT: Duration = Duration::from_secs(660);
/// How long the hook relay may take to connect to the app.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// What a chat's status light shows (sent to the screen as `working`, `needs_you`, `idle`, `exited`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Working,
    NeedsYou,
    Idle,
    Exited,
}

/// Every session's status, shared by the hook server and the chat sessions.
pub type Board = Arc<Mutex<HashMap<String, Status>>>;

/// What the person decided about one change Claude wants to make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
}

/// One change waiting for the person's answer, as the screen shows it. `tool` is Claude's tool name
/// (the screen turns it into plain words); `summary` is one plain sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AskRequest {
    pub id: String,
    pub tool: String,
    pub summary: String,
}

/// Called with each change that waits for an answer; the app puts it on screen.
pub type Asker = Box<dyn Fn(&AskRequest) + Send + Sync>;

/// Built-in tools that only read: allowed without asking.
const AUTO_ALLOWED_BUILTINS: [&str; 4] = ["ToolSearch", "Read", "Glob", "Grep"];
/// The prefix Claude puts on every tool of the arch-apps connection.
const ARCH_APPS_PREFIX: &str = "mcp__arch-apps__";
/// The read-only arch-apps tools (`readOnlyHint` in tests/snapshots/tool_surface.json of the
/// architecture-apps-mcp repo). Used only when the keeper's own list could not be fetched at startup.
pub const READ_ONLY_ARCH_TOOLS: [&str; 19] = [
    "adobe_capture",
    "adobe_info",
    "app_guide",
    "apps_status",
    "autocad_capture_view",
    "autocad_check_connection",
    "autocad_entities",
    "autocad_info",
    "autocad_layers",
    "project_history",
    "project_picture",
    "project_status",
    "project_timeline",
    "revit_capture_view",
    "revit_info",
    "revit_query",
    "rhino_capture_view",
    "rhino_info",
    "rhino_layers",
];

/// The read-only tool names the keeper reported at startup. Unset: the fallback list is used.
static KEEPER_READ_ONLY: OnceLock<Vec<String>> = OnceLock::new();

/// Remembers the keeper's read-only tool names (the first call wins; later calls are ignored).
pub fn set_read_only_tools(names: Vec<String>) {
    let _ = KEEPER_READ_ONLY.set(names);
}

/// True when `name` (an arch-apps tool without its prefix) only reads. `from_keeper` is the
/// keeper's list when it was fetched; otherwise the built-in list decides.
pub fn is_read_only_tool(name: &str, from_keeper: Option<&[String]>) -> bool {
    match from_keeper {
        Some(list) => list.iter().any(|tool| tool == name),
        None => READ_ONLY_ARCH_TOOLS.contains(&name),
    }
}

/// True when a tool may run without asking: reads only, nothing changes.
pub fn is_auto_allowed(tool: &str) -> bool {
    if AUTO_ALLOWED_BUILTINS.contains(&tool) {
        return true;
    }
    tool.strip_prefix(ARCH_APPS_PREFIX)
        .is_some_and(|name| is_read_only_tool(name, KEEPER_READ_ONLY.get().map(Vec::as_slice)))
}

/// The one plain sentence shown with a change: the model's own description when it gave one.
pub fn summary_of(input: &Value) -> String {
    input
        .get("description")
        .or_else(|| input.get("summary"))
        .and_then(Value::as_str)
        .map(|text| text.trim().chars().take(200).collect::<String>())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "Claude מבקש לעשות שינוי בפרויקט שלך.".to_string())
}

/// The answer the hook prints for Claude: allow or deny this tool use.
pub fn pre_tool_answer(decision: Decision) -> String {
    let (word, reason) = match decision {
        Decision::Allow => ("allow", "Approved in the app."),
        Decision::Deny => ("deny", "The person did not approve this change in the app."),
    };
    json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": word,
        "permissionDecisionReason": reason,
    }})
    .to_string()
}

/// Everything the hook server shares with its connection threads.
struct Shared {
    token: String,
    board: Board,
    received: AtomicUsize,
    asker: Mutex<Option<Asker>>,
    waiting: Mutex<HashMap<String, Sender<Decision>>>,
    answer_timeout: Duration,
}

impl Shared {
    /// Waits for the person's answer to one tool use. Read-only tools return `Allow` at once.
    /// No answer within the timeout is a `Deny`.
    fn ask(&self, session: &str, tool: &str, input: Value) -> Decision {
        if is_auto_allowed(tool) {
            return Decision::Allow;
        }
        let id = Uuid::new_v4().simple().to_string();
        let (tx, rx) = mpsc::channel();
        lock(&self.waiting).insert(id.clone(), tx);
        set_unless_exited(&self.board, session, Status::NeedsYou);
        let request = AskRequest {
            id: id.clone(),
            tool: tool.to_string(),
            summary: summary_of(&input),
        };
        if let Some(asker) = lock(&self.asker).as_ref() {
            asker(&request);
        }
        let decision = rx
            .recv_timeout(self.answer_timeout)
            .unwrap_or(Decision::Deny);
        lock(&self.waiting).remove(&id);
        // Only a session still waiting moves back to working: a stop that ended it stays ended.
        set_if_status(&self.board, session, Status::NeedsYou, Status::Working);
        decision
    }

    /// Gives the answer for a waiting change. `false` when nothing waits under that id.
    fn answer(&self, id: &str, decision: Decision) -> bool {
        let waiting = lock(&self.waiting).remove(id);
        match waiting {
            Some(tx) => {
                let _ = tx.send(decision);
                true
            }
            None => false,
        }
    }

    /// Denies every change still waiting (the chat was stopped).
    fn deny_pending(&self) {
        let pending: Vec<Sender<Decision>> =
            lock(&self.waiting).drain().map(|(_, tx)| tx).collect();
        for tx in pending {
            let _ = tx.send(Decision::Deny);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().expect("hook server lock")
}

/// The app's end of the hooks: an address on this computer and a secret token.
pub struct HookServer {
    pub url: String,
    pub token: String,
    shared: Arc<Shared>,
}

impl HookServer {
    /// Starts listening on a free port of 127.0.0.1 in a background thread.
    pub fn start() -> HookServer {
        HookServer::start_with_timeout(APPROVAL_TIMEOUT)
    }

    /// Like `start`, with the wait for an answer set by the caller (tests use a short one).
    pub fn start_with_timeout(answer_timeout: Duration) -> HookServer {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .expect("the hook server can listen on this computer");
        let port = listener.local_addr().expect("listening address").port();
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let shared = Arc::new(Shared {
            token: token.clone(),
            board: Arc::new(Mutex::new(HashMap::new())),
            received: AtomicUsize::new(0),
            asker: Mutex::new(None),
            waiting: Mutex::new(HashMap::new()),
            answer_timeout,
        });
        let accept = Arc::clone(&shared);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = Arc::clone(&accept);
                thread::spawn(move || handle(stream, &shared));
            }
        });
        HookServer {
            url: format!("http://127.0.0.1:{port}/hook"),
            token,
            shared,
        }
    }

    /// Sets what happens when a change waits for an answer (the app shows it on screen).
    pub fn set_asker(&self, asker: impl Fn(&AskRequest) + Send + Sync + 'static) {
        *lock(&self.shared.asker) = Some(Box::new(asker));
    }

    /// Waits for the person's answer to one tool use; see `Shared::ask`. Blocks the calling thread.
    pub fn ask(&self, session: &str, tool: &str, input: Value) -> Decision {
        self.shared.ask(session, tool, input)
    }

    /// Gives the answer for a change waiting under `id`. `false` when nothing waits under that id.
    pub fn answer(&self, id: &str, decision: Decision) -> bool {
        self.shared.answer(id, decision)
    }

    /// Denies every change still waiting (used when the chat is stopped).
    pub fn deny_pending(&self) {
        self.shared.deny_pending();
    }

    /// The status light of one session. A session no hook has reported yet is idle.
    pub fn status(&self, session: &str) -> Status {
        status_of(&self.shared.board, session)
    }

    /// How many hook requests with the right token the server has accepted. A real round-trip counts here.
    pub fn hooks_received(&self) -> usize {
        self.shared.received.load(Ordering::SeqCst)
    }

    /// The board the chat sessions write into (the reader thread reports the process's exit).
    pub fn board(&self) -> Board {
        Arc::clone(&self.shared.board)
    }
}

/// Sets one session's status on a board. Used by the hook server and by chat sessions.
pub(crate) fn set_status(board: &Board, session: &str, status: Status) {
    board
        .lock()
        .expect("status board lock")
        .insert(session.to_string(), status);
}

/// Sets a status unless the session has already ended. `Exited` is final for a session: a late hook
/// or a waiting change cannot bring the light back. A new `start` sets `Idle` directly.
pub(crate) fn set_unless_exited(board: &Board, session: &str, status: Status) {
    let mut map = board.lock().expect("status board lock");
    if map.get(session) != Some(&Status::Exited) {
        map.insert(session.to_string(), status);
    }
}

/// Sets `to` only when the session is currently `from`: a compare-and-set on the board.
pub(crate) fn set_if_status(board: &Board, session: &str, from: Status, to: Status) {
    let mut map = board.lock().expect("status board lock");
    if map.get(session) == Some(&from) {
        map.insert(session.to_string(), to);
    }
}

/// The status of one session on a board (idle when no hook has reported it).
pub fn status_of(board: &Board, session: &str) -> Status {
    board
        .lock()
        .expect("status board lock")
        .get(session)
        .copied()
        .unwrap_or(Status::Idle)
}

/// The status a hook event leads to, or `None` when the event does not change it.
/// `Notification` that only reminds ("waiting for your input") does not count as a request.
pub fn status_for_event(event: &str, payload: &Value) -> Option<Status> {
    match event {
        "SessionStart" | "Stop" => Some(Status::Idle),
        "PreToolUse" | "PostToolUse" | "UserPromptSubmit" => Some(Status::Working),
        "PermissionRequest" => Some(Status::NeedsYou),
        "Notification" if is_idle_reminder(payload) => None,
        "Notification" => Some(Status::NeedsYou),
        "SessionEnd" => Some(Status::Exited),
        _ => None,
    }
}

/// "Claude is waiting for your input" comes after about a minute idle. It is not a request.
fn is_idle_reminder(payload: &Value) -> bool {
    let kind = payload
        .get("notification_type")
        .and_then(Value::as_str)
        .unwrap_or("");
    let message = payload
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    kind == "idle_prompt" || message.contains("waiting for your input")
}

/// One request read off a connection.
struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

fn handle(mut stream: TcpStream, shared: &Shared) {
    let _ = stream.set_read_timeout(Some(SERVER_TIMEOUT));
    let Some(request) = read_request(&mut stream) else {
        return respond(&mut stream, "400 Bad Request", "");
    };
    if request.method != "POST" || request.path != "/hook" {
        return respond(&mut stream, "404 Not Found", "");
    }
    let given = request.header("x-archapp-token").unwrap_or("");
    if !same_secret(given, &shared.token) {
        return respond(&mut stream, "401 Unauthorized", "");
    }
    shared.received.fetch_add(1, Ordering::SeqCst);
    let event = request.header("x-archapp-event").unwrap_or("");
    let payload: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
    let session = payload
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(status) = status_for_event(event, &payload) {
        set_unless_exited(&shared.board, &session, status);
    }
    // A tool use waits for the person (unless it only reads); its answer goes back to Claude.
    let body = if event == "PreToolUse" {
        let tool = payload
            .get("tool_name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let input = payload.get("tool_input").cloned().unwrap_or(Value::Null);
        pre_tool_answer(shared.ask(&session, tool, input))
    } else {
        String::new()
    };
    respond(&mut stream, "200 OK", &body);
}

/// Compares two secrets without stopping at the first different byte, so timing reveals nothing.
fn same_secret(given: &str, expected: &str) -> bool {
    given.len() == expected.len()
        && given
            .bytes()
            .zip(expected.bytes())
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0
}

fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
    // Lingering close: send the end of the answer, then take whatever the client still sends. Closing
    // with unread input makes Windows reset the connection, and the reset can discard the answer.
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_read_timeout(Some(LINGER_TIMEOUT));
    let mut sink = [0u8; 1024];
    while matches!(stream.read(&mut sink), Ok(n) if n > 0) {}
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Reads the request line, the headers and the body (by Content-Length). `None` when the request is
/// cut short, malformed, or too big.
fn read_request(stream: &mut impl Read) -> Option<Request> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split_whitespace();
    let method = first.next()?.to_string();
    let path = first.next()?.to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    let length = headers
        .iter()
        .find(|(key, _)| key == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    if length > MAX_BODY {
        return None;
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(length);
    Some(Request {
        method,
        path,
        headers,
        body,
    })
}

/// What the `parti hook <event>` process does: POSTs the payload to the app and returns the
/// app's answer for Claude (empty for now). Never fails: if the app cannot be reached, the answer is
/// empty, so Claude carries on as if there were no hook.
pub fn relay(url: &str, token: &str, event: &str, payload: &str) -> String {
    post(url, token, event, payload).unwrap_or_default()
}

fn post(url: &str, token: &str, event: &str, payload: &str) -> io::Result<String> {
    let (host, port, path) = parse_http_url(url)?;
    let address = (host.as_str(), port)
        .to_socket_addrs_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no address"))?;
    let mut stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)?;
    stream.set_read_timeout(Some(RELAY_TIMEOUT))?;
    stream.set_write_timeout(Some(CONNECT_TIMEOUT))?;
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Archapp-Event: {event}\r\nX-Archapp-Token: {token}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(request.as_bytes())?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    let (head, body) = response
        .split_once("\r\n\r\n")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no response"))?;
    if head.starts_with("HTTP/1.1 200") {
        Ok(body.to_string())
    } else {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, "refused"))
    }
}

/// Splits `http://host:port/path` (the only form the app writes).
fn parse_http_url(url: &str) -> io::Result<(String, u16, String)> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "bad hook address");
    let rest = url.strip_prefix("http://").ok_or_else(invalid)?;
    let (authority, path) = rest.split_once('/').ok_or_else(invalid)?;
    let (host, port) = authority.split_once(':').ok_or_else(invalid)?;
    let port: u16 = port.parse().map_err(|_| invalid())?;
    Ok((host.to_string(), port, format!("/{path}")))
}

/// First address a host name resolves to (the app always uses 127.0.0.1).
trait FirstAddress {
    fn to_socket_addrs_first(&self) -> Option<std::net::SocketAddr>;
}

impl FirstAddress for (&str, u16) {
    fn to_socket_addrs_first(&self) -> Option<std::net::SocketAddr> {
        use std::net::ToSocketAddrs;
        (self.0, self.1).to_socket_addrs().ok()?.next()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::Shutdown;

    /// Sends a raw request and returns the status line (or "" when the server closed without one).
    fn raw(url: &str, headers: &str, body: &str) -> String {
        let (host, port, path) = parse_http_url(url).expect("url");
        let mut stream = TcpStream::connect((host.as_str(), port)).expect("connect");
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n{headers}Connection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).expect("write");
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response);
        response.lines().next().unwrap_or("").to_string()
    }

    fn send(server: &HookServer, event: &str, payload: &Value) {
        let body = payload.to_string();
        let headers = format!(
            "X-Archapp-Event: {event}\r\nX-Archapp-Token: {}\r\n",
            server.token
        );
        assert_eq!(raw(&server.url, &headers, &body), "HTTP/1.1 200 OK");
    }

    #[test]
    fn hook_without_token_is_401() {
        let server = HookServer::start();
        set_status(&server.board(), "s1", Status::Working);
        let body = json!({"session_id": "s1"}).to_string();
        let line = raw(&server.url, "X-Archapp-Event: Stop\r\n", &body);
        assert_eq!(line, "HTTP/1.1 401 Unauthorized");
        let wrong = raw(
            &server.url,
            "X-Archapp-Event: Stop\r\nX-Archapp-Token: nope\r\n",
            &body,
        );
        assert_eq!(wrong, "HTTP/1.1 401 Unauthorized");
        assert_eq!(
            server.status("s1"),
            Status::Working,
            "a refused hook changes nothing"
        );
    }

    #[test]
    fn same_secret_compares_whole_value() {
        assert!(same_secret("abc", "abc"));
        assert!(!same_secret("abc", "abd"));
        assert!(!same_secret("ab", "abc"));
        assert!(!same_secret("", "abc"));
    }

    #[test]
    fn stop_hook_sets_idle() {
        let server = HookServer::start();
        set_status(&server.board(), "s1", Status::Working);
        send(&server, "Stop", &json!({"session_id": "s1"}));
        assert_eq!(server.status("s1"), Status::Idle);
    }

    #[test]
    fn pretooluse_sets_working() {
        let server = HookServer::start();
        send(
            &server,
            "PreToolUse",
            &json!({"session_id": "s2", "tool_name": "Read"}),
        );
        assert_eq!(server.status("s2"), Status::Working);
    }

    #[test]
    fn notification_needs_you_but_idle_reminder_does_not() {
        let server = HookServer::start();
        send(
            &server,
            "Notification",
            &json!({"session_id": "s3", "message": "Claude needs your permission"}),
        );
        assert_eq!(server.status("s3"), Status::NeedsYou);
        send(
            &server,
            "Notification",
            &json!({"session_id": "s4", "message": "Claude is waiting for your input"}),
        );
        assert_eq!(
            server.status("s4"),
            Status::Idle,
            "the reminder is not a request"
        );
    }

    #[test]
    fn status_rules_table() {
        let none = json!({});
        assert_eq!(status_for_event("SessionStart", &none), Some(Status::Idle));
        assert_eq!(
            status_for_event("UserPromptSubmit", &none),
            Some(Status::Working)
        );
        assert_eq!(
            status_for_event("PostToolUse", &none),
            Some(Status::Working)
        );
        assert_eq!(
            status_for_event("PermissionRequest", &none),
            Some(Status::NeedsYou)
        );
        assert_eq!(status_for_event("SessionEnd", &none), Some(Status::Exited));
        assert_eq!(status_for_event("SubagentStop", &none), None);
        assert_eq!(
            status_for_event("Notification", &json!({"notification_type": "idle_prompt"})),
            None
        );
    }

    #[test]
    fn unknown_session_is_idle_and_other_sessions_are_kept() {
        let server = HookServer::start();
        send(
            &server,
            "PreToolUse",
            &json!({"session_id": "a", "tool_name": "Read"}),
        );
        assert_eq!(server.status("b"), Status::Idle);
        assert_eq!(server.status("a"), Status::Working);
    }

    #[test]
    fn other_path_or_method_is_404() {
        let server = HookServer::start();
        let (host, port, _) = parse_http_url(&server.url).expect("url");
        let mut stream = TcpStream::connect((host.as_str(), port)).expect("connect");
        stream
            .write_all(
                format!(
                    "GET /hook HTTP/1.1\r\nX-Archapp-Token: {}\r\n\r\n",
                    server.token
                )
                .as_bytes(),
            )
            .expect("write");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read");
        assert!(response.starts_with("HTTP/1.1 404"));
    }

    #[test]
    fn garbage_request_is_400_and_bad_json_is_ignored() {
        let server = HookServer::start();
        let (host, port, _) = parse_http_url(&server.url).expect("url");
        let mut stream = TcpStream::connect((host.as_str(), port)).expect("connect");
        stream.write_all(b"\r\n\r\n").expect("write");
        stream.shutdown(Shutdown::Write).ok();
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read");
        assert!(response.starts_with("HTTP/1.1 400"));

        // Valid token, body is not JSON: the event still applies, with no session.
        let headers = format!(
            "X-Archapp-Event: Stop\r\nX-Archapp-Token: {}\r\n",
            server.token
        );
        assert_eq!(raw(&server.url, &headers, "not json"), "HTTP/1.1 200 OK");
        assert_eq!(server.status(""), Status::Idle);
    }

    #[test]
    fn relay_posts_event_and_answers_read_only_tool_allow() {
        let server = HookServer::start();
        let answer = relay(
            &server.url,
            &server.token,
            "PreToolUse",
            r#"{"session_id":"r1","tool_name":"Read"}"#,
        );
        assert_eq!(server.hooks_received(), 1, "the accepted hook is counted");
        assert_eq!(answer, pre_tool_answer(Decision::Allow));
        assert_eq!(server.status("r1"), Status::Working);
        let quiet = relay(&server.url, &server.token, "Stop", r#"{"session_id":"r1"}"#);
        assert_eq!(quiet, "", "other events get no answer");
    }

    #[test]
    fn relay_of_a_change_gets_the_deny_after_the_wait() {
        let server = HookServer::start_with_timeout(Duration::from_millis(50));
        let answer = relay(
            &server.url,
            &server.token,
            "PreToolUse",
            r#"{"session_id":"r5","tool_name":"mcp__arch-apps__rhino_run_python","tool_input":{}}"#,
        );
        assert_eq!(answer, pre_tool_answer(Decision::Deny));
        assert_eq!(server.status("r5"), Status::Working);
    }

    #[test]
    fn relay_with_wrong_token_or_no_app_is_silent() {
        let server = HookServer::start();
        assert_eq!(
            relay(&server.url, "wrong", "Stop", r#"{"session_id":"r2"}"#),
            ""
        );
        assert_eq!(server.status("r2"), Status::Idle);
        // Nothing listens on this port: the hook still answers nothing and does not fail.
        let closed = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = closed.local_addr().expect("addr").port();
        drop(closed);
        assert_eq!(
            relay(&format!("http://127.0.0.1:{port}/hook"), "t", "Stop", "{}"),
            ""
        );
        assert_eq!(relay("not a url", "t", "Stop", "{}"), "");
    }

    #[test]
    fn parse_http_url_accepts_only_the_app_form() {
        assert_eq!(
            parse_http_url("http://127.0.0.1:8080/hook").expect("ok"),
            ("127.0.0.1".to_string(), 8080, "/hook".to_string())
        );
        assert!(parse_http_url("https://127.0.0.1:8080/hook").is_err());
        assert!(parse_http_url("http://127.0.0.1/hook").is_err());
        assert!(parse_http_url("http://127.0.0.1:notaport/hook").is_err());
        assert!(parse_http_url("http://127.0.0.1:8080").is_err());
    }

    #[test]
    fn read_request_refuses_oversized_bodies() {
        let text = format!(
            "POST /hook HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY + 1
        );
        let mut cursor = io::Cursor::new(text.into_bytes());
        assert!(read_request(&mut cursor).is_none());
        let mut short =
            io::Cursor::new(b"POST /hook HTTP/1.1\r\nContent-Length: 9\r\n\r\nabc".to_vec());
        assert!(
            read_request(&mut short).is_none(),
            "a body cut short is refused"
        );
    }

    #[test]
    fn read_only_tool_allowed_without_asking() {
        let server = HookServer::start_with_timeout(Duration::from_millis(50));
        let asked = Arc::new(Mutex::new(0));
        let counter = Arc::clone(&asked);
        server.set_asker(move |_| *counter.lock().expect("count") += 1);
        for tool in [
            "ToolSearch",
            "Read",
            "Glob",
            "Grep",
            "mcp__arch-apps__rhino_info",
            "mcp__arch-apps__project_status",
        ] {
            assert_eq!(
                server.ask("s1", tool, json!({})),
                Decision::Allow,
                "{tool} is allowed"
            );
        }
        assert_eq!(
            *asked.lock().expect("count"),
            0,
            "nothing was put to the person"
        );
        assert_eq!(
            server.status("s1"),
            Status::Idle,
            "allowed tools leave the light alone"
        );
    }

    #[test]
    fn changing_tool_waits_for_answer() {
        let server = Arc::new(HookServer::start_with_timeout(Duration::from_secs(10)));
        let (tx, rx) = mpsc::channel();
        server.set_asker(move |request| {
            let _ = tx.send(request.clone());
        });
        let asking = Arc::clone(&server);
        let waiter = thread::spawn(move || {
            asking.ask(
                "s1",
                "mcp__arch-apps__rhino_run_python",
                json!({"description": "Move the wall"}),
            )
        });
        let request = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the change is put to the person");
        assert_eq!(request.tool, "mcp__arch-apps__rhino_run_python");
        assert_eq!(request.summary, "Move the wall");
        assert_eq!(server.status("s1"), Status::NeedsYou, "the light asks");
        assert!(server.answer(&request.id, Decision::Allow));
        assert_eq!(waiter.join().expect("waiter"), Decision::Allow);
        assert_eq!(server.status("s1"), Status::Working);
        assert!(
            !server.answer(&request.id, Decision::Deny),
            "an answer is taken once"
        );
    }

    #[test]
    fn no_answer_denies_after_timeout() {
        let server = HookServer::start_with_timeout(Duration::from_millis(50));
        let started = std::time::Instant::now();
        assert_eq!(
            server.ask("s2", "WebSearch", json!({})),
            Decision::Deny,
            "a silent person is a no"
        );
        assert!(started.elapsed() >= Duration::from_millis(50));
        assert!(!server.answer("nobody", Decision::Allow));
    }

    /// Both orders of the stop race: the reader's `Exited` and the waiter's end-of-wait update.
    /// The order is forced by joining the waiter (or not) before the reader writes, so each run
    /// exercises one interleaving.
    #[test]
    fn stop_while_asking_ends_exited() {
        for reader_first in [true, false] {
            let server = Arc::new(HookServer::start_with_timeout(Duration::from_secs(10)));
            let (tx, rx) = mpsc::channel();
            server.set_asker(move |request| {
                let _ = tx.send(request.id.clone());
            });
            let asking = Arc::clone(&server);
            let waiter = thread::spawn(move || asking.ask("stop", "Task", json!({})));
            rx.recv_timeout(Duration::from_secs(10)).expect("asked");
            assert_eq!(server.status("stop"), Status::NeedsYou);

            let board = server.board();
            if reader_first {
                // The stop kills claude: the reader marks the session exited, then the waiter wakes.
                set_status(&board, "stop", Status::Exited);
                server.deny_pending();
                assert_eq!(waiter.join().expect("waiter"), Decision::Deny);
            } else {
                // The waiter wakes first and finishes, then the reader marks the session exited.
                server.deny_pending();
                assert_eq!(waiter.join().expect("waiter"), Decision::Deny);
                set_status(&board, "stop", Status::Exited);
            }
            assert_eq!(
                server.status("stop"),
                Status::Exited,
                "a stop leaves the chat exited (reader_first: {reader_first})"
            );
            // A late hook from the killed process cannot bring it back either.
            set_unless_exited(&board, "stop", Status::Working);
            assert_eq!(server.status("stop"), Status::Exited);
        }
    }

    #[test]
    fn stop_denies_every_waiting_change() {
        let server = Arc::new(HookServer::start_with_timeout(Duration::from_secs(10)));
        let (tx, rx) = mpsc::channel();
        server.set_asker(move |request| {
            let _ = tx.send(request.id.clone());
        });
        let asking = Arc::clone(&server);
        let waiter = thread::spawn(move || asking.ask("s3", "Task", json!({})));
        rx.recv_timeout(Duration::from_secs(10)).expect("asked");
        server.deny_pending();
        assert_eq!(waiter.join().expect("waiter"), Decision::Deny);
    }

    #[test]
    fn pretooluse_over_http_answers_deny_for_a_change_nobody_approves() {
        let server = HookServer::start_with_timeout(Duration::from_millis(50));
        let answer = relay(
            &server.url,
            &server.token,
            "PreToolUse",
            r#"{"session_id":"h1","tool_name":"Bash","tool_input":{"command":"ls"}}"#,
        );
        let value: Value = serde_json::from_str(&answer).expect("the answer is json");
        assert_eq!(value["hookSpecificOutput"]["permissionDecision"], "deny");
    }

    #[test]
    fn pre_tool_answer_has_the_shape_claude_reads() {
        for (decision, word) in [(Decision::Allow, "allow"), (Decision::Deny, "deny")] {
            let value: Value = serde_json::from_str(&pre_tool_answer(decision)).expect("json");
            let out = &value["hookSpecificOutput"];
            assert_eq!(out["hookEventName"], "PreToolUse");
            assert_eq!(out["permissionDecision"], word);
            assert!(out["permissionDecisionReason"]
                .as_str()
                .is_some_and(|r| !r.is_empty()));
        }
    }

    #[test]
    fn auto_allow_list_is_reads_plus_read_only_arch_apps_tools() {
        assert!(is_auto_allowed("Read"));
        assert!(is_auto_allowed("mcp__arch-apps__autocad_entities"));
        assert!(!is_auto_allowed("mcp__arch-apps__rhino_run_python"));
        assert!(!is_auto_allowed("mcp__other__rhino_info"));
        assert!(!is_auto_allowed("Bash"));
        assert!(!is_auto_allowed("WebFetch"));
        assert_eq!(READ_ONLY_ARCH_TOOLS.len(), 19);
    }

    #[test]
    fn read_only_uses_keeper_list_when_fetched_else_fallback() {
        let list = vec!["only_this".to_string()];
        assert!(is_read_only_tool("only_this", Some(&list)));
        assert!(!is_read_only_tool("autocad_entities", Some(&list)));
        assert!(is_read_only_tool("autocad_entities", None));
        assert!(!is_read_only_tool("only_this", None));
    }

    #[test]
    fn summary_is_plain_and_short() {
        assert!(summary_of(&json!({})).starts_with("Claude"));
        assert_eq!(
            summary_of(&json!({"description": "  Move it  "})),
            "Move it"
        );
        assert_eq!(summary_of(&json!({"summary": "x"})), "x");
        assert_eq!(
            summary_of(&json!({"description": "   "})),
            summary_of(&json!({}))
        );
        let long = "א".repeat(500);
        assert_eq!(
            summary_of(&json!({"description": long})).chars().count(),
            200
        );
    }
}
