//! The one check against the owner's real `claude`. It uses the claude.ai sign-in and one tiny haiku
//! turn, so it is ignored by default and never runs in CI. Run by hand:
//! `cargo test --test real_claude -- --ignored --nocapture`

use architect_app_lib::claude::events::ChatEvent;
use architect_app_lib::claude::locate::find_claude;
use architect_app_lib::claude::session::{Launch, Session, SessionOptions};
use architect_app_lib::hooks::{HookServer, Status};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[test]
#[ignore = "uses the real claude and the claude.ai sign-in; run by hand with --ignored"]
fn real_claude_hooks_reach_the_app() {
    let claude = find_claude().expect("the claude program is installed");
    let dir = tempfile::tempdir().expect("temp dir");
    let folder = dir.path().join("my project");
    std::fs::create_dir_all(&folder).expect("project folder");

    let launch = Launch {
        claude: claude.clone(),
        // No arch-apps server in this check: the Python path does not exist, so that connection fails.
        python: PathBuf::from("no-python-for-this-check"),
        data_dir: dir.path().join("my data dir"),
        hook_exe: PathBuf::from(env!("CARGO_BIN_EXE_architect-app")),
        // The haiku model for this turn (the chat options do not pick a model yet).
        extra_env: vec![("ANTHROPIC_MODEL".to_string(), "haiku".to_string())],
    };
    let server = HookServer::start();
    let id = Uuid::new_v4();
    let mut session = Session::start_with(
        SessionOptions {
            folder,
            session_id: id,
            resume: false,
        },
        &server,
        &launch,
    );
    let events = session.events();
    session.send("Reply with the single word: pong");

    let mut seen: Vec<ChatEvent> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        let Ok(event) = events.recv_timeout(Duration::from_secs(120)) else {
            break;
        };
        let done = matches!(event, ChatEvent::TurnDone { .. });
        seen.push(event);
        if done {
            break;
        }
    }
    eprintln!("claude: {} (haiku), events: {:#?}", claude.display(), seen);

    // SessionStart and Stop both come from the app's hooks: wait for them to arrive.
    let wait_until = Instant::now() + Duration::from_secs(90);
    while server.hooks_received() < 2 && Instant::now() < wait_until {
        std::thread::sleep(Duration::from_millis(50));
    }
    let status = server.status(&id.to_string());
    eprintln!(
        "hooks received by the app: {}, status for this chat: {:?}",
        server.hooks_received(),
        status
    );

    assert!(
        seen.iter().any(|e| matches!(e, ChatEvent::TurnDone { .. })),
        "the turn finished"
    );
    assert!(
        server.hooks_received() >= 2,
        "SessionStart and Stop reached the app through the Windows/Unix hook command"
    );
    assert_eq!(status, Status::Idle, "the Stop hook set the chat idle");
    session.stop();
}

/// Asks the real claude to run one changing arch-apps tool, and answers the app's approval with
/// `ARCHAPP_REAL_ANSWER` (`deny` by default, or `allow`). Uses the arch-apps server from the sibling
/// repo: set `ARCHAPP_REAL_PYTHON` to a Python that has its dependencies, and `ARCHAPP_REAL_SRC` to
/// the folder that holds the `arch_apps_mcp` package. Run by hand:
/// `ARCHAPP_REAL_ANSWER=deny cargo test --test real_claude real_claude_deny_and_allow -- --ignored --nocapture`
#[test]
#[ignore = "uses the real claude, the claude.ai sign-in and the arch-apps server; run by hand with --ignored"]
fn real_claude_deny_and_allow() {
    use architect_app_lib::claude::events::ChatEvent;
    use architect_app_lib::hooks::Decision;
    use std::sync::mpsc;

    let answer_allow = std::env::var("ARCHAPP_REAL_ANSWER").unwrap_or_default() == "allow";
    let python = std::env::var("ARCHAPP_REAL_PYTHON").expect("ARCHAPP_REAL_PYTHON is set");
    let src = std::env::var("ARCHAPP_REAL_SRC").expect("ARCHAPP_REAL_SRC is set");
    let claude = find_claude().expect("the claude program is installed");
    let dir = tempfile::tempdir().expect("temp dir");
    let folder = dir.path().join("my project");
    std::fs::create_dir_all(&folder).expect("project folder");

    let launch = Launch {
        claude,
        python: PathBuf::from(python),
        data_dir: dir.path().join("my data dir"),
        hook_exe: PathBuf::from(env!("CARGO_BIN_EXE_architect-app")),
        extra_env: vec![
            ("ANTHROPIC_MODEL".to_string(), "haiku".to_string()),
            ("PYTHONPATH".to_string(), src),
        ],
    };
    let server = HookServer::start();
    let (asks_tx, asks) = mpsc::channel();
    server.set_asker(move |request| {
        let _ = asks_tx.send(request.clone());
    });
    let mut session = Session::start_with(
        SessionOptions {
            folder: folder.clone(),
            session_id: Uuid::new_v4(),
            resume: false,
        },
        &server,
        &launch,
    );
    let events = session.events();
    let prompt = format!(
        "Call the tool mcp__arch-apps__project_save with path \"{}\", message \"test save\" and start_project \"Test project\". \
         Then reply in one short sentence saying whether the tool ran or was refused.",
        folder.display()
    );
    session.send(&prompt);

    let mut seen: Vec<ChatEvent> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(300);
    while Instant::now() < deadline {
        if let Ok(request) = asks.try_recv() {
            eprintln!("ASK tool={} summary={}", request.tool, request.summary);
            let allowed = answer_allow;
            assert!(server.answer(
                &request.id,
                if allowed {
                    Decision::Allow
                } else {
                    Decision::Deny
                }
            ));
        }
        let Ok(event) = events.recv_timeout(Duration::from_millis(200)) else {
            if seen.iter().any(|e| matches!(e, ChatEvent::TurnDone { .. })) {
                break;
            }
            continue;
        };
        let done = matches!(event, ChatEvent::TurnDone { .. });
        seen.push(event);
        if done {
            break;
        }
    }
    eprintln!("EVENTS {:#?}", seen);
    session.stop();

    // The result that belongs to the changing tool (by its tool-use id), not the search before it.
    let tool_id = seen.iter().find_map(|e| match e {
        ChatEvent::ToolUse { id, name, .. } if name == "mcp__arch-apps__project_save" => {
            Some(id.clone())
        }
        _ => None,
    });
    let asked = tool_id.is_some();
    let result = seen.iter().find_map(|e| match e {
        ChatEvent::ToolResult {
            id, is_error, text, ..
        } if Some(id) == tool_id.as_ref() => Some((*is_error, text.clone())),
        _ => None,
    });
    assert!(asked, "Claude tried the changing tool");
    let (is_error, text) = result.expect("the tool gave a result");
    eprintln!("RESULT is_error={is_error} text={text}");
    if answer_allow {
        assert!(!is_error, "approved: the tool ran");
    } else {
        assert!(
            is_error,
            "refused: the tool did not run and Claude got the refusal"
        );
    }
}
