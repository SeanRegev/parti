//! The chat on screen: which folder and session it is (the free chat or a project), sending a
//! message, and passing what `claude` does to the screen. Every way a message can go unanswered
//! ends in one plain line on screen (see `failure_line`), never in silence: the program is
//! missing, it did not start, it stopped halfway, Claude reported an error, or it is quiet for
//! too long.
//!
//! The app's window is behind the `Screen` trait, so tests drive the whole path with the
//! stand-in `claude` and a recording screen.

use crate::claude::events::ChatEvent;
use crate::claude::session::{Launch, Outcome, Session, SessionOptions};
use crate::hooks::{status_of, Board, HookServer, Status};
use crate::keeper::DoneTracker;
use crate::projects::{self, AfterClose, Project};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Claude did not start (the session is kept).
pub const DID_NOT_START: &str = "Claude לא התחיל. נסו לשלוח שוב.";
/// The `claude` program is not on this computer.
pub const NOT_FOUND: &str = "לא מצאנו את Claude במחשב. סגרו את Parti ופתחו אותו שוב כדי להתקין.";
/// Claude stopped before it answered.
pub const STOPPED_MIDWAY: &str = "Claude נעצר באמצע. נסו לשלוח שוב.";
/// Claude is signed out.
pub const SIGNED_OUT: &str = "צריך להתחבר שוב ל-Claude. סגרו את Parti ופתחו אותו שוב כדי להתחבר.";
/// The usage limit is used up for now.
pub const LIMIT_REACHED: &str = "נגמרה המכסה לעכשיו. אפשר לנסות שוב כשהיא תתחדש.";
/// Claude reported another error for the turn.
pub const NO_ANSWER: &str = "Claude לא הצליח לענות. נסו לשלוח שוב.";
/// Nothing has come back for a long time.
pub const STILL_WAITING: &str = "Claude עדיין לא ענה. אפשר לחכות עוד, או לעצור ולשלוח שוב.";

/// How long a turn may be completely quiet before the person is told.
pub const SILENCE_LIMIT: Duration = Duration::from_secs(120);

/// The plain line for what Claude reported (its own words, never shown). Sign-in and usage
/// limit problems get their own line; anything else gets `otherwise`.
pub fn failure_line(raw: &str, otherwise: &'static str) -> &'static str {
    let text = raw.to_lowercase();
    let signed_out = [
        "not logged in",
        "log in",
        "login",
        "/login",
        "invalid api key",
        "authentication",
        "oauth",
        "401",
    ];
    if signed_out.iter().any(|w| text.contains(w)) {
        return SIGNED_OUT;
    }
    if text.contains("limit") {
        return LIMIT_REACHED;
    }
    otherwise
}

/// The line for a process that ended before it confirmed its session.
pub fn start_failure_line(outcome: &Outcome) -> &'static str {
    if outcome.not_found() {
        return NOT_FOUND;
    }
    failure_line(&outcome.stderr(), DID_NOT_START)
}

/// Where the chat's events, status and plain lines go. The app sends them to its window.
pub trait Screen: Send + Sync + 'static {
    fn event(&self, event: &ChatEvent);
    fn status(&self, status: Status);
    fn notice(&self, text: &str);
    /// Claude is done (or gone): the app ends live mode in the apps.
    fn claude_done(&self) {}
}

/// Makes the launch settings for each start. The app uses `Launch::for_app`.
pub type LaunchFn = Arc<dyn Fn() -> Launch + Send + Sync>;

/// One turn in progress: when something last came back, and whether the person was told it
/// is quiet.
#[derive(Default)]
struct Turn {
    since: Option<Instant>,
    told: bool,
}

impl Turn {
    /// A message was just sent and waits for its answer.
    fn waiting() -> Turn {
        Turn {
            since: Some(Instant::now()),
            told: false,
        }
    }
}

/// The chat: its folder and session, and the `claude` process once a message started it.
pub struct Chat {
    hooks: HookServer,
    folder: PathBuf,
    session_id: Uuid,
    started: bool,
    session: Option<Session>,
    turn: Arc<Mutex<Turn>>,
    projects_file: PathBuf,
    launch: LaunchFn,
    silence: Duration,
}

/// The chat, shared by the app's commands and the threads that follow each process.
pub type SharedChat = Arc<Mutex<Chat>>;

impl Chat {
    /// A chat on `project` (usually the free chat). Projects are saved in `projects_file`.
    pub fn new(
        hooks: HookServer,
        project: &Project,
        projects_file: PathBuf,
        launch: LaunchFn,
    ) -> Chat {
        Chat {
            hooks,
            folder: project.folder.clone(),
            session_id: project.session_id,
            started: project.started,
            session: None,
            turn: Arc::default(),
            projects_file,
            launch,
            silence: SILENCE_LIMIT,
        }
    }

    /// Changes how long a quiet turn waits before the person is told (tests use a short one).
    pub fn with_silence_limit(mut self, limit: Duration) -> Chat {
        self.silence = limit;
        self
    }

    pub fn shared(self) -> SharedChat {
        Arc::new(Mutex::new(self))
    }

    /// The session on screen now.
    pub fn session_id(&self) -> Uuid {
        self.session_id
    }

    /// The folder `claude` works in.
    pub fn folder(&self) -> &std::path::Path {
        &self.folder
    }

    /// The app's hook server (answers to approvals go through it).
    pub fn hooks(&self) -> &HookServer {
        &self.hooks
    }

    /// Ends the process: waiting changes are refused. The next message resumes the conversation.
    pub fn stop(&mut self) {
        self.hooks.deny_pending();
        if let Some(mut session) = self.session.take() {
            session.stop();
        }
        // A new turn record: the stopped process's thread keeps the old one.
        self.turn = Arc::default();
    }

    /// Makes `project` the chat: its folder and its one session, resumed if it has started.
    pub fn switch_to(&mut self, project: &Project) {
        self.stop();
        self.folder = project.folder.clone();
        self.session_id = project.session_id;
        self.started = project.started;
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sends one message. The first message (or the first after the process ended) starts `claude`;
/// later ones continue the same conversation.
pub fn send(chat: &SharedChat, screen: &Arc<dyn Screen>, text: &str) {
    let mut guard = lock(chat);
    let id = guard.session_id.to_string();
    let running = guard.session.is_some() && guard.hooks.status(&id) != Status::Exited;
    if running {
        *lock(&guard.turn) = Turn::waiting();
        if let Some(session) = guard.session.as_mut() {
            session.send(text);
        }
    } else {
        launch(chat, &mut guard, screen, text);
    }
}

/// Starts `claude` for the chat's folder (resuming it if it has started) and sends the message.
/// `started` is set only when Claude confirms the session (see `follow`).
fn launch(chat: &SharedChat, guard: &mut Chat, screen: &Arc<dyn Screen>, text: &str) {
    guard.session = None;
    // Each process has its own turn record, so a process that ends late never touches the next.
    guard.turn = Arc::new(Mutex::new(Turn::waiting()));
    let resumed = guard.started;
    let options = SessionOptions {
        folder: guard.folder.clone(),
        session_id: guard.session_id,
        resume: resumed,
    };
    let mut session = Session::start_with(options, &guard.hooks, &(guard.launch)());
    let follow_it = Follow {
        chat: chat.clone(),
        screen: screen.clone(),
        events: session.events(),
        board: guard.hooks.board(),
        id: guard.session_id,
        resumed,
        outcome: session.outcome(),
        turn: guard.turn.clone(),
        silence: guard.silence,
        file: guard.projects_file.clone(),
        text: text.to_string(),
    };
    std::thread::spawn(move || follow_it.run());
    session.send(text);
    guard.session = Some(session);
}

/// Follows one `claude` process until its event stream closes.
struct Follow {
    chat: SharedChat,
    screen: Arc<dyn Screen>,
    events: Receiver<ChatEvent>,
    board: Board,
    id: Uuid,
    resumed: bool,
    outcome: Arc<Outcome>,
    turn: Arc<Mutex<Turn>>,
    silence: Duration,
    file: PathBuf,
    text: String,
}

impl Follow {
    /// This process is still the chat on screen (not switched away from).
    fn on_screen(&self) -> bool {
        lock(&self.chat).session_id == self.id
    }

    fn run(self) {
        let session = self.id.to_string();
        let mut shown: Option<Status> = None;
        let mut confirmed = false;
        let mut tracker = DoneTracker::default();
        loop {
            let closed = match self.events.recv_timeout(Duration::from_millis(100)) {
                Ok(event) => {
                    self.on_event(&event, &mut confirmed);
                    false
                }
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => true,
            };
            let board = status_of(&self.board, &session);
            let waiting = lock(&self.turn).since.is_some();
            // While a message waits for its answer the light says Claude is working, whatever
            // the hooks said (a quiet start says nothing until the first tool).
            let now = if waiting && board == Status::Idle {
                Status::Working
            } else {
                board
            };
            if shown != Some(now) && self.on_screen() {
                shown = Some(now);
                self.screen.status(now);
                if tracker.should_end_live(now) {
                    self.screen.claude_done();
                }
            }
            if !closed && now == Status::Working {
                self.check_silence();
            }
            if closed {
                self.after_close(confirmed);
                break;
            }
        }
    }

    fn on_event(&self, event: &ChatEvent, confirmed: &mut bool) {
        if !*confirmed && matches!(event, ChatEvent::Init { .. }) {
            *confirmed = true;
            let _ = projects::confirm_started_in(&self.file, self.id, event);
            let mut chat = lock(&self.chat);
            if chat.session_id == self.id {
                chat.started = true;
            }
        }
        {
            let mut turn = lock(&self.turn);
            match event {
                ChatEvent::TurnDone { .. } => *turn = Turn::default(),
                ChatEvent::Init { .. } | ChatEvent::Limits { .. } => {}
                _ => {
                    if turn.since.is_some() {
                        turn.since = Some(Instant::now());
                        turn.told = false;
                    }
                }
            }
        }
        if !self.on_screen() {
            return;
        }
        if let ChatEvent::TurnFailed { message } = event {
            self.screen.notice(failure_line(message, NO_ANSWER));
        }
        self.screen.event(event);
    }

    /// Tells the person once when a turn has been quiet for too long.
    fn check_silence(&self) {
        let mut turn = lock(&self.turn);
        if let Some(since) = turn.since {
            if !turn.told && since.elapsed() >= self.silence {
                turn.told = true;
                drop(turn);
                if self.on_screen() {
                    self.screen.notice(STILL_WAITING);
                }
            }
        }
    }

    /// Only Claude's own "no conversation found" on a resume starts the chat afresh (new
    /// session id, same folder) and sends the message again; any other end before an answer
    /// keeps the session and tells the person.
    fn after_close(&self, confirmed: bool) {
        let unanswered = std::mem::take(&mut *lock(&self.turn)).since.is_some();
        match projects::after_close_in(&self.file, self.id, self.resumed, confirmed, &self.outcome)
        {
            Ok(AfterClose::StartFresh(fresh)) => {
                let mut guard = lock(&self.chat);
                if guard.session_id == self.id {
                    guard.session_id = fresh.session_id;
                    guard.started = false;
                    launch(&self.chat, &mut guard, &self.screen, &self.text);
                }
            }
            Ok(AfterClose::DidNotStart) | Err(_) => {
                if self.on_screen() {
                    self.screen.notice(start_failure_line(&self.outcome));
                }
            }
            Ok(AfterClose::Nothing) => {
                if unanswered && !self.outcome.stopped() && self.on_screen() {
                    self.screen
                        .notice(failure_line(&self.outcome.stderr(), STOPPED_MIDWAY));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_lines_are_plain_and_specific() {
        assert_eq!(
            failure_line("Not logged in · Please run /login", NO_ANSWER),
            SIGNED_OUT
        );
        assert_eq!(
            failure_line("Invalid API key · Fix external API key", NO_ANSWER),
            SIGNED_OUT
        );
        assert_eq!(
            failure_line("Claude AI usage limit reached|1760000000", NO_ANSWER),
            LIMIT_REACHED
        );
        assert_eq!(failure_line("API Error: 500", NO_ANSWER), NO_ANSWER);
        assert_eq!(failure_line("", STOPPED_MIDWAY), STOPPED_MIDWAY);
        for line in [
            DID_NOT_START,
            NOT_FOUND,
            STOPPED_MIDWAY,
            SIGNED_OUT,
            LIMIT_REACHED,
            NO_ANSWER,
            STILL_WAITING,
        ] {
            assert!(!line.contains('\n'));
            for word in ["CLI", "terminal", "API", "PATH", "stderr", "error", "exit"] {
                assert!(!line.contains(word), "{word} in {line}");
            }
        }
    }

    #[test]
    fn start_failure_line_names_a_missing_program() {
        assert_eq!(start_failure_line(&Outcome::default()), DID_NOT_START);
    }
}
