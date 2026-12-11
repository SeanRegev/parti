//! The local hook server. Claude's hooks (run by the app's own binary, `architect-app hook <event>`)
//! POST each event here; the server turns them into a status per session: working, needs you, idle
//! (done) or exited. Only requests with the session's token are accepted. Status rules follow
//! CC-Dashboard `packages/core/src/status.js` (`applyEvent`, `isIdleReminder`).

use serde_json::Value;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Largest hook body accepted. Hooks only carry small payloads; anything bigger is refused.
const MAX_BODY: usize = 8 * 1024 * 1024;
/// How long a connection may stay silent before the server gives up on it.
const SERVER_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a finished answer waits for the client to close (see `respond`).
const LINGER_TIMEOUT: Duration = Duration::from_millis(200);
/// How long the hook relay waits for the app. Approvals (B3) wait for a person, so this is generous.
const RELAY_TIMEOUT: Duration = Duration::from_secs(55);
/// How long the hook relay may take to connect to the app.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// What a chat's status light shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Working,
    NeedsYou,
    Idle,
    Exited,
}

/// Every session's status, shared by the hook server and the chat sessions.
pub(crate) type Board = Arc<Mutex<HashMap<String, Status>>>;

/// The app's end of the hooks: an address on this computer and a secret token.
pub struct HookServer {
    pub url: String,
    pub token: String,
    board: Board,
    received: Arc<AtomicUsize>,
}

impl HookServer {
    /// Starts listening on a free port of 127.0.0.1 in a background thread.
    pub fn start() -> HookServer {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .expect("the hook server can listen on this computer");
        let port = listener.local_addr().expect("listening address").port();
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let board: Board = Arc::new(Mutex::new(HashMap::new()));
        let received = Arc::new(AtomicUsize::new(0));
        let accept_token = token.clone();
        let accept_board = Arc::clone(&board);
        let accept_received = Arc::clone(&received);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let token = accept_token.clone();
                let board = Arc::clone(&accept_board);
                let received = Arc::clone(&accept_received);
                thread::spawn(move || handle(stream, &token, &board, &received));
            }
        });
        HookServer {
            url: format!("http://127.0.0.1:{port}/hook"),
            token,
            board,
            received,
        }
    }

    /// The status light of one session. A session no hook has reported yet is idle.
    pub fn status(&self, session: &str) -> Status {
        status_of(&self.board, session)
    }

    /// How many hook requests with the right token the server has accepted. A real round-trip counts here.
    pub fn hooks_received(&self) -> usize {
        self.received.load(Ordering::SeqCst)
    }

    /// The board the chat sessions write into (the reader thread reports the process's exit).
    pub(crate) fn board(&self) -> Board {
        Arc::clone(&self.board)
    }
}

/// Sets one session's status on a board. Used by the hook server and by chat sessions.
pub(crate) fn set_status(board: &Board, session: &str, status: Status) {
    board
        .lock()
        .expect("status board lock")
        .insert(session.to_string(), status);
}

fn status_of(board: &Board, session: &str) -> Status {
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

fn handle(mut stream: TcpStream, token: &str, board: &Board, received: &AtomicUsize) {
    let _ = stream.set_read_timeout(Some(SERVER_TIMEOUT));
    let Some(request) = read_request(&mut stream) else {
        return respond(&mut stream, "400 Bad Request", "");
    };
    if request.method != "POST" || request.path != "/hook" {
        return respond(&mut stream, "404 Not Found", "");
    }
    let given = request.header("x-archapp-token").unwrap_or("");
    if !same_secret(given, token) {
        return respond(&mut stream, "401 Unauthorized", "");
    }
    received.fetch_add(1, Ordering::SeqCst);
    let event = request.header("x-archapp-event").unwrap_or("");
    let payload: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
    let session = payload
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(status) = status_for_event(event, &payload) {
        set_status(board, &session, status);
    }
    respond(&mut stream, "200 OK", "");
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

/// What the `architect-app hook <event>` process does: POSTs the payload to the app and returns the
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
        send(&server, "PreToolUse", &json!({"session_id": "a"}));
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
    fn relay_posts_event_and_returns_empty_answer() {
        let server = HookServer::start();
        let answer = relay(
            &server.url,
            &server.token,
            "PreToolUse",
            r#"{"session_id":"r1"}"#,
        );
        assert_eq!(server.hooks_received(), 1, "the accepted hook is counted");
        assert_eq!(answer, "");
        assert_eq!(server.status("r1"), Status::Working);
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
}
