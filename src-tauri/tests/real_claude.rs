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
