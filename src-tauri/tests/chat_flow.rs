//! The whole chat path as the app runs it (`parti_lib::chat`), against the stand-in `claude`:
//! a message is sent, the reply reaches the screen, and every way it can go unanswered ends in
//! one plain Hebrew line instead of silence. In the free chat and in a project.

use parti_lib::chat::{
    self, Chat, Screen, SharedChat, DID_NOT_START, NOT_FOUND, SIGNED_OUT, STILL_WAITING,
    STOPPED_MIDWAY,
};
use parti_lib::claude::events::ChatEvent;
use parti_lib::claude::session::Launch;
use parti_lib::hooks::{HookServer, Status};
use parti_lib::projects::{self, Project};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TURN: &str = concat!(
    r#"{"type":"assistant","message":{"content":[{"type":"text","text":"שלום, איך אפשר לעזור?"}]}}"#,
    "\n",
    r#"{"type":"result","subtype":"success","total_cost_usd":0.01,"usage":{"input_tokens":3,"output_tokens":4}}"#,
    "\n---\n",
    r#"{"type":"assistant","message":{"content":[{"type":"text","text":"עוד תשובה"}]}}"#,
    "\n",
    r#"{"type":"result","subtype":"success","usage":{}}"#,
    "\n"
);

/// What reached the screen, in order.
#[derive(Debug, Clone, PartialEq)]
enum Shown {
    Event(ChatEvent),
    Status(Status),
    Notice(String),
}

#[derive(Default)]
struct RecordingScreen {
    shown: Mutex<Vec<Shown>>,
    setup_checks: Mutex<usize>,
}

impl Screen for RecordingScreen {
    fn event(&self, event: &ChatEvent) {
        self.shown.lock().unwrap().push(Shown::Event(event.clone()));
    }
    fn status(&self, status: Status) {
        self.shown.lock().unwrap().push(Shown::Status(status));
    }
    fn notice(&self, text: &str) {
        self.shown
            .lock()
            .unwrap()
            .push(Shown::Notice(text.to_string()));
    }
    fn check_setup(&self) {
        *self.setup_checks.lock().unwrap() += 1;
    }
}

impl RecordingScreen {
    fn all(&self) -> Vec<Shown> {
        self.shown.lock().unwrap().clone()
    }
    fn texts(&self) -> Vec<String> {
        self.all()
            .into_iter()
            .filter_map(|s| match s {
                Shown::Event(ChatEvent::Text { text }) => Some(text),
                _ => None,
            })
            .collect()
    }
    fn notices(&self) -> Vec<String> {
        self.all()
            .into_iter()
            .filter_map(|s| match s {
                Shown::Notice(text) => Some(text),
                _ => None,
            })
            .collect()
    }
    fn statuses(&self) -> Vec<Status> {
        self.all()
            .into_iter()
            .filter_map(|s| match s {
                Shown::Status(status) => Some(status),
                _ => None,
            })
            .collect()
    }
}

/// A temp home with a Documents folder, a projects file, and the stand-in's script and record.
struct Rig {
    dir: tempfile::TempDir,
    file: PathBuf,
    record: PathBuf,
    claude: PathBuf,
    env: Vec<(String, String)>,
}

fn rig(script: &str, extra_env: &[(&str, &str)]) -> Rig {
    let dir = tempfile::tempdir().expect("temp dir");
    let script_path = dir.path().join("script.jsonl");
    std::fs::write(&script_path, script).expect("write script");
    let record = dir.path().join("record.json");
    let mut env = vec![
        (
            "FAKE_CLAUDE_SCRIPT".to_string(),
            script_path.display().to_string(),
        ),
        (
            "FAKE_CLAUDE_RECORD".to_string(),
            record.display().to_string(),
        ),
    ];
    env.extend(
        extra_env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string())),
    );
    Rig {
        file: dir.path().join("data").join("projects.json"),
        dir,
        record,
        claude: PathBuf::from(env!("CARGO_BIN_EXE_fake_claude")),
        env,
    }
}

impl Rig {
    fn launch(&self) -> chat::LaunchFn {
        let (claude, env, data) = (
            self.claude.clone(),
            self.env.clone(),
            self.dir.path().join("data"),
        );
        Arc::new(move || Launch {
            claude: claude.clone(),
            python: PathBuf::from("python"),
            data_dir: data.clone(),
            hook_exe: PathBuf::from(env!("CARGO_BIN_EXE_parti")),
            extra_env: env.clone(),
        })
    }

    fn free_chat(&self) -> Project {
        projects::free_chat_in(
            &self.file,
            Some(&self.dir.path().join("Documents")),
            &self.dir.path().join("fallback"),
        )
    }

    /// The chat as the app starts it: on the free chat.
    fn chat(&self) -> SharedChat {
        Chat::new(
            HookServer::start(),
            &self.free_chat(),
            self.file.clone(),
            self.launch(),
        )
        .shared()
    }

    fn recorded(&self) -> serde_json::Value {
        let text = std::fs::read_to_string(&self.record).expect("the stand-in recorded its launch");
        serde_json::from_str(&text).expect("record is json")
    }
}

fn wait_until(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn send(chat: &SharedChat, screen: &Arc<RecordingScreen>, text: &str) {
    let screen: Arc<dyn Screen> = screen.clone();
    chat::send(chat, &screen, text);
}

fn same_folder(a: &str, b: &Path) -> bool {
    let a = std::fs::canonicalize(a).unwrap();
    let b = std::fs::canonicalize(b).unwrap();
    a == b
}

#[test]
fn free_chat_reply_is_shown() {
    let rig = rig(TURN, &[]);
    let chat = rig.chat();
    let screen = Arc::new(RecordingScreen::default());
    send(&chat, &screen, "שלום");
    assert!(
        wait_until(|| screen.texts() == vec!["שלום, איך אפשר לעזור?".to_string()]),
        "the reply reaches the screen: {:?}",
        screen.all()
    );
    // While the message waited, the light said Claude was working; then it is idle again.
    assert!(wait_until(
        || screen.statuses().last() == Some(&Status::Idle)
    ));
    assert_eq!(screen.statuses()[0], Status::Working);
    assert!(screen.notices().is_empty(), "{:?}", screen.notices());
    // Claude ran in Documents/Parti, with a PATH.
    let record = rig.recorded();
    let free = rig.free_chat();
    assert!(same_folder(record["cwd"].as_str().unwrap(), &free.folder));
    assert!(free.folder.ends_with("Parti"));
    // A second message goes to the same process.
    send(&chat, &screen, "ועוד");
    assert!(wait_until(|| screen.texts().len() == 2));
}

#[test]
fn project_reply_is_shown_and_free_chat_comes_back() {
    let rig = rig(TURN, &[]);
    let chat = rig.chat();
    let screen = Arc::new(RecordingScreen::default());
    let folder = rig.dir.path().join("בית כהן");
    std::fs::create_dir_all(&folder).unwrap();
    let project = projects::add_project_in(&rig.file, &folder).unwrap();
    chat.lock().unwrap().switch_to(&project);
    send(&chat, &screen, "שלום");
    assert!(
        wait_until(|| screen.texts().len() == 1),
        "{:?}",
        screen.all()
    );
    assert!(same_folder(
        rig.recorded()["cwd"].as_str().unwrap(),
        &folder
    ));
    assert!(screen.notices().is_empty(), "{:?}", screen.notices());
    // The project is remembered as started.
    assert!(wait_until(|| projects::list_projects_in(&rig.file)
        .iter()
        .any(|p| p.session_id == project.session_id && p.started)));

    // Back to the free chat: it answers in its own folder; switching made no notice.
    let free = rig.free_chat();
    chat.lock().unwrap().switch_to(&free);
    assert_eq!(chat.lock().unwrap().session_id(), free.session_id);
    send(&chat, &screen, "שוב");
    assert!(wait_until(|| screen.texts().len() == 2));
    assert!(wait_until(|| std::fs::read_to_string(&rig.record)
        .map(|t| t.contains("Parti"))
        .unwrap_or(false)));
    assert!(same_folder(
        rig.recorded()["cwd"].as_str().unwrap(),
        &free.folder
    ));
    assert!(screen.notices().is_empty(), "{:?}", screen.notices());
}

#[test]
fn free_chat_resumes_after_a_restart() {
    let rig = rig(TURN, &[]);
    let screen = Arc::new(RecordingScreen::default());
    let first = rig.chat();
    send(&first, &screen, "שלום");
    assert!(wait_until(|| rig.free_chat().started));
    first.lock().unwrap().stop();
    drop(first);
    // The app starts again: same free chat, resumed.
    let again = rig.chat();
    let id = rig.free_chat().session_id;
    assert_eq!(again.lock().unwrap().session_id(), id);
    send(&again, &screen, "המשך");
    assert!(wait_until(|| screen.texts().len() == 2));
    let args: Vec<String> = rig.recorded()["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap().to_string())
        .collect();
    let at = args.iter().position(|a| a == "--resume").expect("resumed");
    assert_eq!(args[at + 1], id.to_string());
}

/// Sends one message and waits for the first plain line on screen.
fn notice_after_send(rig: &Rig) -> (String, Arc<RecordingScreen>) {
    let chat = rig.chat();
    let screen = Arc::new(RecordingScreen::default());
    send(&chat, &screen, "שלום");
    assert!(
        wait_until(|| !screen.notices().is_empty()),
        "a plain line, not silence: {:?}",
        screen.all()
    );
    (screen.notices()[0].clone(), screen)
}

#[test]
fn missing_claude_says_so_plainly() {
    let mut rig = rig(TURN, &[]);
    rig.claude = rig.dir.path().join("no-such-claude");
    let (line, screen) = notice_after_send(&rig);
    assert_eq!(line, NOT_FOUND);
    assert!(wait_until(|| *screen.setup_checks.lock().unwrap() == 1));
    assert!(wait_until(
        || screen.statuses().last() == Some(&Status::Exited)
    ));
}

#[test]
fn claude_that_does_not_start_says_so_plainly() {
    let (line, _) = notice_after_send(&rig(TURN, &[("FAKE_CLAUDE_FAIL_START", "1")]));
    assert_eq!(line, DID_NOT_START);
    // Its own words about the sign-in become the sign-in line.
    let (line, _) = notice_after_send(&rig(
        TURN,
        &[
            ("FAKE_CLAUDE_FAIL_START", "1"),
            ("FAKE_CLAUDE_STDERR", "Not logged in"),
        ],
    ));
    assert_eq!(line, SIGNED_OUT);
}

#[test]
fn claude_that_stops_halfway_says_so_plainly() {
    let (line, screen) = notice_after_send(&rig(TURN, &[("FAKE_CLAUDE_CRASH", "1")]));
    assert_eq!(line, STOPPED_MIDWAY);
    assert!(screen.texts().is_empty());
}

#[test]
fn error_from_claude_is_shown_plainly() {
    let failed = concat!(
        r#"{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login","num_turns":1}"#,
        "\n"
    );
    let (line, _) = notice_after_send(&rig(failed, &[]));
    assert_eq!(line, SIGNED_OUT);
}

#[test]
fn quiet_turn_is_told_and_stays_working() {
    // No turn in the script: the stand-in reads the message and says nothing.
    let rig = rig("", &[]);
    let chat = Chat::new(
        HookServer::start(),
        &rig.free_chat(),
        rig.file.clone(),
        rig.launch(),
    )
    .with_silence_limit(Duration::from_millis(300))
    .shared();
    let screen = Arc::new(RecordingScreen::default());
    send(&chat, &screen, "שלום");
    assert!(
        wait_until(|| screen.notices() == vec![STILL_WAITING.to_string()]),
        "{:?}",
        screen.all()
    );
    assert_eq!(screen.statuses(), vec![Status::Working]);
    // Told once, not again and again.
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(screen.notices().len(), 1);
    // Stop: no line about stopping, the light shows it ended.
    chat.lock().unwrap().stop();
    assert!(wait_until(
        || screen.statuses().last() == Some(&Status::Exited)
    ));
    assert_eq!(screen.notices().len(), 1);
}

#[test]
fn missing_session_on_resume_starts_fresh_and_answers() {
    let rig = rig(TURN, &[("FAKE_CLAUDE_MISSING_SESSION", "1")]);
    let free = rig.free_chat();
    projects::mark_started_in(&rig.file, free.session_id).unwrap();
    let chat = rig.chat();
    let screen = Arc::new(RecordingScreen::default());
    send(&chat, &screen, "שלום");
    assert!(
        wait_until(|| screen.texts().len() == 1),
        "{:?}",
        screen.all()
    );
    assert!(screen.notices().is_empty());
    assert_ne!(rig.free_chat().session_id, free.session_id);
    assert!(rig.free_chat().free);
}

#[test]
fn launch_for_the_app_gives_claude_a_full_path() {
    let launch = Launch::for_app();
    let path = launch
        .extra_env
        .iter()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| v.clone())
        .expect("PATH is set for claude");
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap();
    assert!(dirs.contains(&home.join(".local").join("bin")));
    if !cfg!(windows) {
        assert!(dirs.contains(&PathBuf::from("/usr/bin")));
    }
}

#[test]
fn first_turn_failure_in_a_new_chat_is_shown() {
    // A new chat (not a resume) whose first turn fails before any turn completes.
    let failed = concat!(
        r#"{"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":0}"#,
        "\n"
    );
    let (line, _) = notice_after_send(&rig(failed, &[]));
    assert_eq!(line, chat::NO_ANSWER);
}

#[test]
fn error_before_the_session_starts_gives_one_line() {
    let rig = rig(
        TURN,
        &[(
            "FAKE_CLAUDE_ERROR_START",
            "Not logged in · Please run /login",
        )],
    );
    let (line, screen) = notice_after_send(&rig);
    assert_eq!(line, SIGNED_OUT);
    assert!(wait_until(
        || screen.statuses().last() == Some(&Status::Exited)
    ));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(screen.notices(), vec![SIGNED_OUT.to_string()]);
    // Signed out: the screen checks the setup again, so the sign-in card can come back.
    assert_eq!(*screen.setup_checks.lock().unwrap(), 1);
}

#[test]
fn free_chat_folder_is_made_at_the_first_message() {
    let rig = rig(TURN, &[]);
    let chat = rig.chat();
    let folder = rig.free_chat().folder;
    // Opening the app does not touch Documents (on a Mac that asks for permission).
    assert!(!folder.exists());
    let screen = Arc::new(RecordingScreen::default());
    send(&chat, &screen, "שלום");
    assert!(
        wait_until(|| screen.texts().len() == 1),
        "{:?}",
        screen.all()
    );
    assert!(folder.is_dir());
}

#[test]
fn quiet_or_failed_lines_do_not_check_the_setup() {
    let (line, screen) = notice_after_send(&rig(TURN, &[("FAKE_CLAUDE_CRASH", "1")]));
    assert_eq!(line, STOPPED_MIDWAY);
    assert_eq!(*screen.setup_checks.lock().unwrap(), 0);
}

#[test]
fn refused_documents_folder_works_elsewhere_and_is_not_saved() {
    let rig = rig(TURN, &[]);
    // A file stands where Documents should be: the folder cannot be made (as when the person
    // says no to Documents on a Mac).
    let documents = rig.dir.path().join("Documents");
    std::fs::write(&documents, b"not a folder").unwrap();
    let free = rig.free_chat();
    let fallback = rig.dir.path().join("app-chat");
    let chat = Chat::new(HookServer::start(), &free, rig.file.clone(), rig.launch())
        .with_fallback_folder(fallback.clone())
        .shared();
    let screen = Arc::new(RecordingScreen::default());
    send(&chat, &screen, "שלום");
    assert!(
        wait_until(|| screen.texts().len() == 1),
        "{:?}",
        screen.all()
    );
    assert!(same_folder(
        rig.recorded()["cwd"].as_str().unwrap(),
        &fallback
    ));
    // The saved free chat still names Documents/Parti, so the next start looks there again.
    assert_eq!(rig.free_chat().folder, documents.join("Parti"));
    assert_eq!(chat.lock().unwrap().folder(), documents.join("Parti"));
}

#[test]
fn project_with_a_missing_folder_does_not_start_and_keeps_its_session() {
    let rig = rig(TURN, &[]);
    let folder = rig.dir.path().join("בית שהועבר");
    std::fs::create_dir_all(&folder).unwrap();
    let project = projects::add_project_in(&rig.file, &folder).unwrap();
    projects::mark_started_in(&rig.file, project.session_id).unwrap();
    let project = projects::list_projects_in(&rig.file)
        .into_iter()
        .find(|p| p.session_id == project.session_id)
        .unwrap();
    // Moved away, or on a drive that is not plugged in.
    std::fs::remove_dir_all(&folder).unwrap();
    let fallback = rig.dir.path().join("app-chat");
    let chat = Chat::new(
        HookServer::start(),
        &rig.free_chat(),
        rig.file.clone(),
        rig.launch(),
    )
    .with_fallback_folder(fallback.clone())
    .shared();
    chat.lock().unwrap().switch_to(&project);
    let screen = Arc::new(RecordingScreen::default());
    send(&chat, &screen, "שלום");
    assert!(
        wait_until(|| !screen.notices().is_empty()),
        "{:?}",
        screen.all()
    );
    assert_eq!(
        screen.notices(),
        vec![chat::PROJECT_FOLDER_MISSING.to_string()]
    );
    std::thread::sleep(Duration::from_millis(300));
    // Claude never started, no folder was made, and the project's session is untouched.
    assert!(!rig.record.exists(), "claude must not start");
    assert!(!folder.exists(), "no empty folder is made");
    assert!(
        !fallback.exists(),
        "a project never falls back to the app folder"
    );
    let saved = projects::list_projects_in(&rig.file)
        .into_iter()
        .find(|p| p.folder == folder)
        .expect("still on the list");
    assert_eq!(saved, project);
    assert_eq!(screen.notices().len(), 1);
}

#[test]
fn making_the_free_chat_folder_does_not_hold_the_chat() {
    // Making the folder can wait for the person (the Mac's Documents question); meanwhile Stop,
    // switching and asking which chat is open must still work.
    let rig = rig(TURN, &[]);
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Mutex::new(release_rx);
    let chat = Chat::new(
        HookServer::start(),
        &rig.free_chat(),
        rig.file.clone(),
        rig.launch(),
    )
    .with_folder_maker(Arc::new(move |folder: &Path| {
        let _ = entered_tx.send(());
        let _ = release_rx.lock().unwrap().recv();
        std::fs::create_dir_all(folder)
    }))
    .shared();
    let screen = Arc::new(RecordingScreen::default());
    let sender = {
        let (chat, screen) = (chat.clone(), screen.clone());
        std::thread::spawn(move || send(&chat, &screen, "שלום"))
    };
    entered_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the folder is being made");
    // The chat lock is free while the folder waits.
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    {
        let chat = chat.clone();
        std::thread::spawn(move || {
            let id = chat.lock().unwrap().session_id();
            let _ = done_tx.send(id);
        });
    }
    assert!(
        done_rx.recv_timeout(Duration::from_secs(5)).is_ok(),
        "the chat was held while the folder was being made"
    );
    release_tx.send(()).unwrap();
    sender.join().unwrap();
    assert!(
        wait_until(|| screen.texts().len() == 1),
        "{:?}",
        screen.all()
    );
}

/// A chat on the free chat whose folder maker waits until released, and the sender thread.
fn send_while_folder_waits(
    rig: &Rig,
) -> (
    SharedChat,
    Arc<RecordingScreen>,
    std::sync::mpsc::Sender<()>,
    std::thread::JoinHandle<()>,
) {
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Mutex::new(release_rx);
    let chat = Chat::new(
        HookServer::start(),
        &rig.free_chat(),
        rig.file.clone(),
        rig.launch(),
    )
    .with_folder_maker(Arc::new(move |folder: &Path| {
        let _ = entered_tx.send(());
        let _ = release_rx.lock().unwrap().recv();
        std::fs::create_dir_all(folder)
    }))
    .shared();
    let screen = Arc::new(RecordingScreen::default());
    let sender = {
        let (chat, screen) = (chat.clone(), screen.clone());
        std::thread::spawn(move || send(&chat, &screen, "שלום"))
    };
    entered_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the folder is being made");
    (chat, screen, release_tx, sender)
}

#[test]
fn message_is_dropped_when_the_chat_switches_during_the_folder_wait() {
    let rig = rig(TURN, &[]);
    let folder = rig.dir.path().join("פרויקט");
    std::fs::create_dir_all(&folder).unwrap();
    let project = projects::add_project_in(&rig.file, &folder).unwrap();
    let (chat, screen, release, sender) = send_while_folder_waits(&rig);
    chat.lock().unwrap().switch_to(&project);
    release.send(()).unwrap();
    sender.join().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    // The message belonged to the free chat: it is not sent to the project.
    assert!(
        !rig.record.exists(),
        "claude must not start in the new chat"
    );
    assert!(screen.all().is_empty(), "{:?}", screen.all());
    assert!(!projects::list_projects_in(&rig.file)
        .iter()
        .any(|p| p.session_id == project.session_id && p.started));
}

#[test]
fn stop_during_the_folder_wait_cancels_the_start() {
    let rig = rig(TURN, &[]);
    let (chat, screen, release, sender) = send_while_folder_waits(&rig);
    chat.lock().unwrap().stop();
    release.send(()).unwrap();
    sender.join().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(!rig.record.exists(), "claude must not start after Stop");
    assert!(screen.all().is_empty(), "{:?}", screen.all());
    // The next message (folder made normally) starts it.
    drop(release);
    let fresh = rig.chat();
    send(&fresh, &screen, "שוב");
    assert!(
        wait_until(|| screen.texts().len() == 1),
        "{:?}",
        screen.all()
    );
}
