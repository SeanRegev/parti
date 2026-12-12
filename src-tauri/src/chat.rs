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
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Claude did not start (the session is kept).
pub const DID_NOT_START: &str = "Claude לא התחיל. נסו לשלוח שוב.";
/// The `claude` program is not on this computer.
pub const NOT_FOUND: &str = "לא מצאנו את Claude במחשב.";
/// Claude stopped before it answered.
pub const STOPPED_MIDWAY: &str = "Claude נעצר באמצע. נסו לשלוח שוב.";
/// Claude is signed out.
pub const SIGNED_OUT: &str = "צריך להתחבר שוב ל-Claude.";
/// The usage limit is used up for now.
pub const LIMIT_REACHED: &str = "נגמרה המכסה לעכשיו. אפשר לנסות שוב כשהיא תתחדש.";
/// Claude reported another error for the turn.
pub const NO_ANSWER: &str = "Claude לא הצליח לענות. נסו לשלוח שוב.";
/// A project's folder is not there (moved, renamed, or on a drive that is not connected).
pub const PROJECT_FOLDER_MISSING: &str =
    "לא מוצאים את תיקיית הפרויקט. אולי היא הועברה, או שהכונן לא מחובר.";
/// Nothing has come back for a long time.
pub const STILL_WAITING: &str = "Claude עדיין לא ענה. אפשר לחכות עוד, או לעצור ולשלוח שוב.";

/// How long a turn may be completely quiet before the person is told.
pub const SILENCE_LIMIT: Duration = Duration::from_secs(120);

/// Words Claude uses when the usage limit is used up. Checked first: the reset time that follows
/// them can contain any digits.
const LIMIT_PHRASES: [&str; 5] = [
    "usage limit",
    "limit reached",
    "hit your limit",
    "rate limit",
    "rate_limit",
];

/// Words Claude uses when it is signed out or its sign-in has expired.
const SIGNED_OUT_PHRASES: [&str; 8] = [
    "not logged in",
    "please run /login",
    "invalid api key",
    "oauth token has expired",
    "oauth token revoked",
    "authentication_error",
    "authentication failed",
    "please log in",
];

/// The plain line for what Claude reported (its own words, never shown). The usage limit and
/// sign-in problems get their own line; anything else gets `otherwise`. A 401 counts only as a
/// word of its own.
pub fn failure_line(raw: &str, otherwise: &'static str) -> &'static str {
    let text = raw.to_lowercase();
    if LIMIT_PHRASES.iter().any(|w| text.contains(w)) {
        return LIMIT_REACHED;
    }
    let status_401 = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == "401");
    if status_401 || SIGNED_OUT_PHRASES.iter().any(|w| text.contains(w)) {
        return SIGNED_OUT;
    }
    otherwise
}

/// The line for a process that ended before it confirmed its session. `held` is Claude's own
/// error text from that start, when it gave one.
pub fn start_failure_line(outcome: &Outcome, held: Option<&str>) -> &'static str {
    if outcome.not_found() {
        return NOT_FOUND;
    }
    let words = format!("{}\n{}", outcome.stderr(), held.unwrap_or_default());
    failure_line(&words, DID_NOT_START)
}

/// Whether a line means the setup should be checked again (Claude missing or signed out), so
/// the setup card can come back.
pub fn needs_setup(line: &str) -> bool {
    line == NOT_FOUND || line == SIGNED_OUT
}

/// Where the chat's events, status and plain lines go. The app sends them to its window.
pub trait Screen: Send + Sync + 'static {
    fn event(&self, event: &ChatEvent);
    fn status(&self, status: Status);
    fn notice(&self, text: &str);
    /// Claude is done (or gone): the app ends live mode in the apps.
    fn claude_done(&self) {}
    /// Claude is missing or signed out: the screen checks the setup again.
    fn check_setup(&self) {}
}

/// Makes the launch settings for each start. The app uses `Launch::for_app`.
pub type LaunchFn = Arc<dyn Fn() -> Launch + Send + Sync>;

/// Makes a folder (and its parents). The app uses `std::fs::create_dir_all`.
pub type FolderMaker = Arc<dyn Fn(&std::path::Path) -> std::io::Result<()> + Send + Sync>;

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
    /// The free chat: its folder is made when needed. A project's folder is never made.
    free: bool,
    /// Counts Stop (switching stops too): a message whose start waited across one is dropped.
    stops: u64,
    session: Option<Session>,
    turn: Arc<Mutex<Turn>>,
    projects_file: PathBuf,
    launch: LaunchFn,
    silence: Duration,
    fallback: Option<PathBuf>,
    make_folder: FolderMaker,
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
            free: project.free,
            stops: 0,
            session: None,
            turn: Arc::default(),
            projects_file,
            launch,
            silence: SILENCE_LIMIT,
            fallback: None,
            make_folder: Arc::new(|folder: &std::path::Path| std::fs::create_dir_all(folder)),
        }
    }

    /// Changes how folders are made (tests use one that waits).
    pub fn with_folder_maker(mut self, make_folder: FolderMaker) -> Chat {
        self.make_folder = make_folder;
        self
    }

    /// Where `claude` works for this run when the chat's folder cannot be made (for example
    /// the person said no to Documents on a Mac). It is never saved as the chat's folder.
    pub fn with_fallback_folder(mut self, folder: PathBuf) -> Chat {
        self.fallback = Some(folder);
        self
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
        self.stops += 1;
    }

    /// Makes `project` the chat: its folder and its one session, resumed if it has started.
    pub fn switch_to(&mut self, project: &Project) {
        self.stop();
        self.folder = project.folder.clone();
        self.session_id = project.session_id;
        self.started = project.started;
        self.free = project.free;
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sends one message. The first message (or the first after the process ended) starts `claude`;
/// later ones continue the same conversation.
///
/// Before a start the chat's folder is checked without holding the chat: the free chat's folder
/// is made (on a Mac that can wait for the person to answer the Documents question, and Stop,
/// switching and the rest must still work meanwhile). A project whose folder is missing is not
/// started at all, and its session is left as it is.
/// If Stop is pressed or another chat is opened during that wait, the message is dropped.
pub fn send(chat: &SharedChat, screen: &Arc<dyn Screen>, text: &str) {
    let (stops, folder, free, fallback, make_folder) = {
        let mut guard = lock(chat);
        let id = guard.session_id;
        let running =
            guard.session.is_some() && guard.hooks.status(&id.to_string()) != Status::Exited;
        if running {
            *lock(&guard.turn) = Turn::waiting();
            if let Some(session) = guard.session.as_mut() {
                session.send(text);
            }
            return;
        }
        (
            guard.stops,
            guard.folder.clone(),
            guard.free,
            guard.fallback.clone(),
            guard.make_folder.clone(),
        )
    };
    let working = if free {
        free_chat_working_folder(&folder, fallback.as_deref(), &make_folder)
    } else if folder.is_dir() {
        folder
    } else {
        screen.notice(PROJECT_FOLDER_MISSING);
        return;
    };
    let mut guard = lock(chat);
    if guard.stops != stops {
        // Stop was pressed, or another chat was opened, while the folder was made: the message
        // belonged to what was stopped (its log is gone), so it is dropped and nothing starts.
        return;
    }
    let id = guard.session_id;
    let running = guard.session.is_some() && guard.hooks.status(&id.to_string()) != Status::Exited;
    if running {
        // Another message started it meanwhile.
        *lock(&guard.turn) = Turn::waiting();
        if let Some(session) = guard.session.as_mut() {
            session.send(text);
        }
        return;
    }
    launch(chat, &mut guard, screen, text, working);
}

/// Starts `claude` in `folder` (resuming it if it has started) and sends the message.
/// `started` is set only when Claude confirms the session (see `follow`).
fn launch(
    chat: &SharedChat,
    guard: &mut Chat,
    screen: &Arc<dyn Screen>,
    text: &str,
    folder: PathBuf,
) {
    guard.session = None;
    // Each process has its own turn record, so a process that ends late never touches the next.
    guard.turn = Arc::new(Mutex::new(Turn::waiting()));
    let resumed = guard.started;
    let options = SessionOptions {
        folder: folder.clone(),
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
        folder,
        told: Cell::new(false),
        held: RefCell::new(None),
    };
    std::thread::spawn(move || follow_it.run());
    session.send(text);
    guard.session = Some(session);
}

/// The free chat's working folder: its folder, made now if missing (never at start). If it cannot
/// be made, the fallback, for this run only. Only the free chat: a project's folder is never made.
fn free_chat_working_folder(
    folder: &std::path::Path,
    fallback: Option<&std::path::Path>,
    make_folder: &FolderMaker,
) -> PathBuf {
    if make_folder(folder).is_ok() {
        return folder.to_path_buf();
    }
    match fallback {
        Some(other) if make_folder(other).is_ok() => other.to_path_buf(),
        _ => folder.to_path_buf(),
    }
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
    /// The folder this process works in (a fresh start after a missing session uses it again).
    folder: PathBuf,
    /// A plain line about this process was shown, so its end adds no second one.
    told: Cell<bool>,
    /// Claude's error from a resume that has not started yet: whether it is a missing session
    /// is decided when the process ends.
    held: RefCell<Option<String>>,
}

impl Follow {
    /// Shows one plain line about this process; a missing or signed-out Claude also has the
    /// setup checked again.
    fn tell(&self, line: &str) {
        self.told.set(true);
        if !self.on_screen() {
            return;
        }
        self.screen.notice(line);
        if needs_setup(line) {
            self.screen.check_setup();
        }
    }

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
        if let ChatEvent::TurnFailed { message } = event {
            if self.resumed && !*confirmed {
                *self.held.borrow_mut() = Some(message.clone());
            } else {
                self.tell(failure_line(message, NO_ANSWER));
            }
        }
        if self.on_screen() {
            self.screen.event(event);
        }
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
                    launch(
                        &self.chat,
                        &mut guard,
                        &self.screen,
                        &self.text,
                        self.folder.clone(),
                    );
                }
            }
            Ok(AfterClose::DidNotStart) | Err(_) => {
                if !self.told.get() {
                    let held = self.held.borrow().clone();
                    self.tell(start_failure_line(&self.outcome, held.as_deref()));
                }
            }
            Ok(AfterClose::Nothing) => {
                if unanswered && !self.outcome.stopped() && !self.told.get() {
                    self.tell(failure_line(&self.outcome.stderr(), STOPPED_MIDWAY));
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
    fn limit_is_read_before_sign_in_and_noise_is_not_a_limit() {
        // The reset time after the bar holds "401": still the limit line.
        assert_eq!(
            failure_line("Claude AI usage limit reached|1740150000", NO_ANSWER),
            LIMIT_REACHED
        );
        assert_eq!(
            failure_line("5-hour limit reached \u{2219} resets 3pm", NO_ANSWER),
            LIMIT_REACHED
        );
        // Node's warnings say "limit" too; a crash with them is not a used-up quota.
        let noise =
            "(node:4012) MaxListenersExceededWarning: Possible EventEmitter memory leak detected. \
                     Use emitter.setMaxListeners() to increase limit";
        assert_eq!(failure_line(noise, STOPPED_MIDWAY), STOPPED_MIDWAY);
        // 401 only as its own word.
        assert_eq!(
            failure_line("API Error: 401 {\"type\":\"error\"}", NO_ANSWER),
            SIGNED_OUT
        );
        assert_eq!(failure_line("request id 74012", NO_ANSWER), NO_ANSWER);
        assert_eq!(
            failure_line(
                "OAuth token has expired. Please obtain a new token",
                NO_ANSWER
            ),
            SIGNED_OUT
        );
        // Lines no longer send people to restart: the setup card comes on its own.
        assert!(!NOT_FOUND.contains("Parti"));
        assert!(!SIGNED_OUT.contains("Parti"));
    }

    #[test]
    fn the_screen_knows_the_still_waiting_line() {
        // ui/chat.js hides this exact line when the answer comes.
        assert!(include_str!("../../ui/chat.js").contains(STILL_WAITING));
    }

    #[test]
    fn start_failure_line_names_a_missing_program() {
        assert_eq!(start_failure_line(&Outcome::default(), None), DID_NOT_START);
        assert_eq!(
            start_failure_line(&Outcome::default(), Some("Not logged in")),
            SIGNED_OUT
        );
        assert!(needs_setup(NOT_FOUND) && needs_setup(SIGNED_OUT));
        assert!(!needs_setup(STILL_WAITING));
    }
}
