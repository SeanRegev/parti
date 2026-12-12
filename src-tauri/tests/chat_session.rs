//! A chat against the stand-in `claude`, with the real hook relay (`parti hook`) and the real
//! hook server. Launch settings are passed in, so no test changes the real environment.

use parti_lib::claude::events::ChatEvent;
use parti_lib::claude::session::{session_args, Launch, Session, SessionOptions, DISALLOWED_TOOLS};
use parti_lib::hooks::{pre_tool_answer, AskRequest, Decision, HookServer, Status};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use uuid::Uuid;

const TURN: &str = concat!(
    r#"{"type":"assistant","message":{"content":[{"type":"text","text":"שלום"}]}}"#,
    "\n",
    r#"{"type":"result","total_cost_usd":0.01,"usage":{"input_tokens":3,"output_tokens":4}}"#,
    "\n"
);

/// A temp data dir, the stand-in's script and record file, and the launch that uses them.
struct Rig {
    dir: tempfile::TempDir,
    record: PathBuf,
    launch: Launch,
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
    let launch = Launch {
        claude: PathBuf::from(env!("CARGO_BIN_EXE_fake_claude")),
        python: PathBuf::from("python"),
        data_dir: dir.path().join("data"),
        hook_exe: PathBuf::from(env!("CARGO_BIN_EXE_parti")),
        extra_env: env,
    };
    Rig {
        dir,
        record,
        launch,
    }
}

fn options(folder: &Path, id: Uuid, resume: bool) -> SessionOptions {
    SessionOptions {
        folder: folder.to_path_buf(),
        session_id: id,
        resume,
    }
}

/// Polls until the condition holds or ten seconds pass.
fn wait_until(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn recorded(rig: &Rig) -> serde_json::Value {
    let text = std::fs::read_to_string(&rig.record).expect("the stand-in recorded its launch");
    serde_json::from_str(&text).expect("record is json")
}

fn args_of(record: &serde_json::Value) -> Vec<String> {
    record["args"]
        .as_array()
        .expect("args")
        .iter()
        .map(|a| a.as_str().expect("arg is text").to_string())
        .collect()
}

#[test]
fn conversation_with_fake_claude() {
    let rig = rig(TURN, &[]);
    let server = HookServer::start();
    let mut session = Session::start_with(
        options(rig.dir.path(), Uuid::new_v4(), false),
        &server,
        &rig.launch,
    );
    let events: Receiver<ChatEvent> = session.events();
    session.send("שלום");

    let mut seen = Vec::new();
    while let Ok(event) = events.recv_timeout(Duration::from_secs(10)) {
        let done = matches!(event, ChatEvent::TurnDone { .. });
        seen.push(event);
        if done {
            break;
        }
    }
    assert!(
        matches!(seen[0], ChatEvent::Init { .. }),
        "the session starts with init"
    );
    assert_eq!(
        seen[1],
        ChatEvent::Text {
            text: "שלום".to_string()
        }
    );
    assert!(matches!(seen[2], ChatEvent::TurnDone { .. }));
    let id = session.id().to_string();
    assert!(
        wait_until(|| server.status(&id) == Status::Idle),
        "the Stop hook reached the app and the light is idle"
    );
}

#[test]
fn session_args_are_exact() {
    let rig = rig(TURN, &[]);
    let server = HookServer::start();
    let id = Uuid::new_v4();
    let mut session = Session::start_with(options(rig.dir.path(), id, false), &server, &rig.launch);
    let events = session.events();
    assert!(matches!(events.recv(), Ok(ChatEvent::Init { .. })));

    let session_dir = rig
        .dir
        .path()
        .join("data")
        .join("sessions")
        .join(id.to_string());
    let mut expected: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--session-id",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    expected.push(id.to_string());
    expected.push(format!(
        "--mcp-config={}",
        session_dir.join("mcp.json").display()
    ));
    expected.push("--strict-mcp-config".to_string());
    expected.push("--settings".to_string());
    expected.push(session_dir.join("settings.json").display().to_string());
    expected.extend(
        [
            "--setting-sources",
            "project,local",
            "--permission-mode",
            "default",
            "--disallowedTools",
            "Bash",
            "Write",
            "Edit",
            "NotebookEdit",
            "CronCreate",
            "CronDelete",
            "RemoteTrigger",
            "ScheduleWakeup",
            "PushNotification",
            "EnterWorktree",
            "ExitWorktree",
            "DesignSync",
            "computer",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    assert_eq!(DISALLOWED_TOOLS.len(), 13);
    assert_eq!(args_of(&recorded(&rig)), expected);
    assert_eq!(
        args_of(&recorded(&rig)),
        session_args(
            &id.to_string(),
            false,
            &session_dir.join("mcp.json"),
            &session_dir.join("settings.json")
        )
    );
}

#[test]
fn env_strips_api_key() {
    let rig = rig(
        TURN,
        &[
            ("ANTHROPIC_API_KEY", "sk-test-invalid"),
            ("CLAUDECODE", "1"),
        ],
    );
    let server = HookServer::start();
    let mut session = Session::start_with(
        options(rig.dir.path(), Uuid::new_v4(), false),
        &server,
        &rig.launch,
    );
    let events = session.events();
    assert!(matches!(events.recv(), Ok(ChatEvent::Init { .. })));
    let record = recorded(&rig);
    assert!(
        record["env"]["ANTHROPIC_API_KEY"].is_null(),
        "the API key is removed"
    );
    assert!(
        record["env"]["CLAUDECODE"].is_null(),
        "the CLAUDECODE marker is removed"
    );
    assert_eq!(record["env"]["ARCHAPP_URL"], server.url.as_str());
    assert_eq!(record["env"]["ARCHAPP_TOKEN"], server.token.as_str());
}

#[test]
fn session_exit_is_reported() {
    let rig = rig(TURN, &[("FAKE_CLAUDE_CRASH", "1")]);
    let server = HookServer::start();
    let id = Uuid::new_v4().to_string();
    let mut session = Session::start_with(
        options(rig.dir.path(), Uuid::new_v4(), false),
        &server,
        &rig.launch,
    );
    let events = session.events();
    let mut saw_init = false;
    while let Ok(event) = events.recv_timeout(Duration::from_secs(10)) {
        saw_init |= matches!(event, ChatEvent::Init { .. });
    }
    assert!(saw_init, "the init line came before the crash");
    let exited = wait_until(|| server.status(session.id()) == Status::Exited);
    assert!(exited, "a dead claude shows as exited ({id})");
    session.send("after the crash");
}

#[test]
fn stop_ends_the_process_and_reports_exit() {
    let rig = rig(TURN, &[]);
    let server = HookServer::start();
    let mut session = Session::start_with(
        options(rig.dir.path(), Uuid::new_v4(), false),
        &server,
        &rig.launch,
    );
    let _events = session.events();
    session.stop();
    assert!(wait_until(|| server.status(session.id()) == Status::Exited));
    session.stop();
    assert!(
        session.events().recv().is_err(),
        "a second events call gets a closed stream"
    );
}

#[test]
fn resume_uses_same_session_id() {
    let rig = rig(TURN, &[]);
    let server = HookServer::start();
    let id = Uuid::new_v4();
    let mut session = Session::start_with(options(rig.dir.path(), id, true), &server, &rig.launch);
    let events = session.events();
    match events.recv() {
        Ok(ChatEvent::Init { session_id, .. }) => assert_eq!(session_id, id.to_string()),
        other => panic!("expected init, got {other:?}"),
    }
    let args = args_of(&recorded(&rig));
    let at = args.iter().position(|a| a == "--resume").expect("--resume");
    assert_eq!(args[at + 1], id.to_string());
    assert!(!args.iter().any(|a| a == "--session-id"));
}

#[test]
fn start_with_missing_program_reports_exited() {
    let rig = rig(TURN, &[]);
    let server = HookServer::start();
    let launch = Launch {
        claude: rig.dir.path().join("no-such-claude.exe"),
        python: PathBuf::from("python"),
        data_dir: rig.dir.path().join("data"),
        hook_exe: PathBuf::from(env!("CARGO_BIN_EXE_parti")),
        extra_env: Vec::new(),
    };
    let id = Uuid::new_v4();
    let mut session = Session::start_with(options(rig.dir.path(), id, false), &server, &launch);
    assert_eq!(server.status(&id.to_string()), Status::Exited);
    assert!(session.events().recv().is_err());
    session.send("nobody listens");
    session.stop();
}

#[test]
fn start_with_unwritable_data_dir_reports_exited() {
    let rig = rig(TURN, &[]);
    let server = HookServer::start();
    // A file where the data folder should be: the session cannot write its settings there.
    let blocker = rig.dir.path().join("blocked");
    std::fs::write(&blocker, b"").expect("write blocker");
    let launch = Launch {
        claude: PathBuf::from(env!("CARGO_BIN_EXE_fake_claude")),
        python: PathBuf::from("python"),
        data_dir: blocker,
        hook_exe: PathBuf::from(env!("CARGO_BIN_EXE_parti")),
        extra_env: Vec::new(),
    };
    let id = Uuid::new_v4();
    let session = Session::start_with(options(rig.dir.path(), id, false), &server, &launch);
    assert_eq!(server.status(&id.to_string()), Status::Exited);
    drop(session);
}

#[test]
fn hook_relay_binary_reaches_the_server() {
    // The real `parti hook` process: payload on stdin, token and address from the environment.
    let server = HookServer::start();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_parti"))
        .args(["hook", "PreToolUse"])
        .env("ARCHAPP_URL", &server.url)
        .env("ARCHAPP_TOKEN", &server.token)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("start the hook");
    {
        use std::io::Write;
        let mut stdin = child.stdin.take().expect("stdin");
        stdin
            .write_all(br#"{"session_id":"hook-bin","tool_name":"Read"}"#)
            .expect("payload");
    }
    let output = child.wait_with_output().expect("hook finished");
    assert!(output.status.success(), "a hook always exits cleanly");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        pre_tool_answer(Decision::Allow),
        "the app's answer is printed for Claude"
    );
    assert!(wait_until(|| server.status("hook-bin") == Status::Working));
}

/// Script for one turn that asks to change a drawing, then (if allowed) gets a good result.
const CHANGE_TURN: &str = concat!(
    r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t9","name":"mcp__arch-apps__rhino_run_python","input":{"description":"Move the wall"}}]}}"#,
    "\n",
    r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t9","is_error":false,"content":"moved"}]}}"#,
    "\n",
    r#"{"type":"result","total_cost_usd":0.01,"usage":{"input_tokens":3,"output_tokens":4}}"#,
    "\n"
);

/// Sends one message that asks for a change, answers the ask with `decision`, and returns the
/// events of the turn plus the change as it was put to the person.
fn ask_and_answer(decision: Decision) -> (Vec<ChatEvent>, AskRequest) {
    let rig = rig(CHANGE_TURN, &[]);
    let (tx, asks) = mpsc::channel();
    let server = HookServer::start_with_timeout(Duration::from_secs(20));
    server.set_asker(move |request| {
        let _ = tx.send(request.clone());
    });
    let mut session = Session::start_with(
        options(rig.dir.path(), Uuid::new_v4(), false),
        &server,
        &rig.launch,
    );
    let events = session.events();
    session.send("move the wall");
    let request = asks
        .recv_timeout(Duration::from_secs(20))
        .expect("the change is put to the person");
    assert!(server.answer(&request.id, decision));

    let mut seen = Vec::new();
    while let Ok(event) = events.recv_timeout(Duration::from_secs(10)) {
        let done = matches!(event, ChatEvent::TurnDone { .. });
        seen.push(event);
        if done {
            break;
        }
    }
    (seen, request)
}

fn tool_result_of(events: &[ChatEvent]) -> (bool, String) {
    events
        .iter()
        .find_map(|event| match event {
            ChatEvent::ToolResult { is_error, text, .. } => Some((*is_error, text.clone())),
            _ => None,
        })
        .expect("the tool gave a result")
}

#[test]
fn deny_reaches_claude() {
    let (events, request) = ask_and_answer(Decision::Deny);
    assert_eq!(
        request.summary, "Move the wall",
        "the person sees the plain summary"
    );
    assert_eq!(request.tool, "mcp__arch-apps__rhino_run_python");
    let (is_error, text) = tool_result_of(&events);
    assert!(is_error, "the refused change is an error for Claude");
    assert_eq!(
        text, "The person did not approve this change in the app.",
        "Claude reads the reason the hook gave"
    );
}

#[test]
fn approve_lets_the_change_through() {
    let (events, _) = ask_and_answer(Decision::Allow);
    assert_eq!(tool_result_of(&events), (false, "moved".to_string()));
}

/// Runs a resumed chat to the end of its event stream and reports what the app would decide.
fn after_resume(
    rig: &Rig,
    file: &Path,
    project: &parti_lib::projects::Project,
) -> (parti_lib::projects::AfterClose, bool) {
    let server = HookServer::start();
    let mut session = Session::start_with(
        options(&project.folder, project.session_id, true),
        &server,
        &rig.launch,
    );
    let events = session.events();
    let mut confirmed = false;
    while let Ok(event) = events.recv() {
        confirmed |= matches!(event, ChatEvent::Init { .. });
    }
    let decision = parti_lib::projects::after_close_in(
        file,
        project.session_id,
        true,
        confirmed,
        &session.outcome(),
    )
    .expect("decision");
    (decision, confirmed)
}

fn started_project(rig: &Rig) -> (PathBuf, parti_lib::projects::Project) {
    let file = rig.dir.path().join("projects.json");
    let folder = rig.dir.path().join("בית");
    std::fs::create_dir_all(&folder).unwrap();
    let project = parti_lib::projects::add_project_in(&file, &folder).unwrap();
    parti_lib::projects::mark_started_in(&file, project.session_id).unwrap();
    let project = parti_lib::projects::list_projects_in(&file).remove(0);
    (file, project)
}

#[test]
fn missing_session_starts_fresh_and_resends() {
    use parti_lib::projects::{list_projects_in, AfterClose};
    let rig = rig(TURN, &[("FAKE_CLAUDE_MISSING_SESSION", "1")]);
    let (file, project) = started_project(&rig);
    let (decision, confirmed) = after_resume(&rig, &file, &project);
    assert!(!confirmed);
    let AfterClose::StartFresh(fresh) = decision else {
        panic!("expected a fresh start, got {decision:?}");
    };
    assert_ne!(fresh.session_id, project.session_id);
    assert!(!fresh.started);
    // Saved by project, whichever chat is on screen.
    assert_eq!(list_projects_in(&file), vec![fresh.clone()]);

    // The message is sent again into the new session.
    let server = HookServer::start();
    let mut session = Session::start_with(
        options(&fresh.folder, fresh.session_id, false),
        &server,
        &rig.launch,
    );
    let events = session.events();
    session.send("שלום");
    let mut got = Vec::new();
    assert!(wait_until(|| {
        while let Ok(event) = events.try_recv() {
            got.push(event);
        }
        got.iter().any(|e| matches!(e, ChatEvent::Text { .. }))
    }));
    let args = args_of(&recorded(&rig));
    let at = args
        .iter()
        .position(|a| a == "--session-id")
        .expect("new id");
    assert_eq!(args[at + 1], fresh.session_id.to_string());
}

#[test]
fn other_startup_failure_keeps_the_session() {
    use parti_lib::projects::{list_projects_in, AfterClose};
    let rig = rig(TURN, &[("FAKE_CLAUDE_FAIL_START", "1")]);
    let (file, project) = started_project(&rig);
    let (decision, _) = after_resume(&rig, &file, &project);
    assert_eq!(decision, AfterClose::DidNotStart);
    assert_eq!(list_projects_in(&file), vec![project]);
}

#[test]
fn spawn_failure_keeps_the_session() {
    use parti_lib::projects::{after_close_in, list_projects_in, AfterClose};
    let rig = rig(TURN, &[]);
    let (file, project) = started_project(&rig);
    let server = HookServer::start();
    let launch = Launch {
        claude: rig.dir.path().join("no-such-claude.exe"),
        python: PathBuf::from("python"),
        data_dir: rig.dir.path().join("data"),
        hook_exe: PathBuf::from(env!("CARGO_BIN_EXE_parti")),
        extra_env: Vec::new(),
    };
    let mut session = Session::start_with(
        options(&project.folder, project.session_id, true),
        &server,
        &launch,
    );
    assert!(session.events().recv().is_err());
    let decision =
        after_close_in(&file, project.session_id, true, false, &session.outcome()).unwrap();
    assert_eq!(decision, AfterClose::DidNotStart);
    assert_eq!(list_projects_in(&file), vec![project]);
}
