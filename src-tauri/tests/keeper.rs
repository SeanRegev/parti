//! The keeper client against the stand-in keeper (`fake_keeper`): answers come from files in a
//! temp folder, and every call is logged there.

use parti_lib::hooks::Status;
use parti_lib::keeper::{
    end_live_on_quit, keeper, AppState, DoneTracker, Keeper, APPS, FAILURE_STEP,
};
use std::path::Path;
use std::time::Duration;

struct Rig {
    dir: tempfile::TempDir,
    keeper: Keeper,
}

fn rig(answers: &[(&str, &str)]) -> Rig {
    let dir = tempfile::tempdir().expect("temp dir");
    for (command, text) in answers {
        std::fs::write(dir.path().join(format!("{command}.out")), text).expect("answer");
    }
    let keeper = Keeper::replaced_by(Path::new(env!("CARGO_BIN_EXE_fake_keeper")))
        .with_env("FAKE_KEEPER_DIR", &dir.path().display().to_string());
    Rig { dir, keeper }
}

impl Rig {
    fn log(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("log.txt"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

const STATUS: &str = r#"{"apps": {
  "autocad": {"state": "connected", "step": "", "document": "plan.dwg"},
  "rhino": {"state": "closed", "step": "", "document": ""},
  "revit": {"state": "not_installed", "step": "Revit is not installed", "document": ""}
}}"#;

#[test]
fn status_parses_keeper_output() {
    let rig = rig(&[("status", STATUS)]);
    let apps = rig.keeper.status();
    assert_eq!(apps["autocad"].state, "connected");
    assert_eq!(apps["autocad"].document, "plan.dwg");
    assert_eq!(apps["rhino"].state, "closed");
    assert_eq!(apps["revit"].step, "Revit is not installed");
    assert_eq!(rig.log(), vec!["status"]);
}

#[test]
fn keeper_failure_shows_grey_with_line() {
    // No answer file: the stand-in exits with an error.
    let rig = rig(&[]);
    let apps = rig.keeper.status();
    assert_eq!(apps.len(), APPS.len());
    for app in apps.values() {
        assert_eq!(app.state, "needs_you");
        assert_eq!(app.step, "משהו השתבש בחיבור. לחצו על חיבור כדי לנסות שוב.");
        assert!(app
            .step
            .chars()
            .any(|c| ('\u{0590}'..='\u{05FF}').contains(&c)));
    }
    assert_eq!(rig.keeper.connect("rhino"), AppState::failed());
}

#[test]
fn unreadable_answers_are_failures() {
    let rig = rig(&[("status", "not json"), ("connect", r#"{"state": 5}"#)]);
    assert_eq!(rig.keeper.status()["rhino"], AppState::failed());
    assert_eq!(rig.keeper.connect("rhino"), AppState::failed());
    let wrong_shape = self::rig(&[("status", r#"{"apps": 3}"#)]);
    assert_eq!(wrong_shape.keeper.status()["autocad"], AppState::failed());
}

#[test]
fn slow_keeper_is_killed_after_the_timeout() {
    let rig = rig(&[("status", STATUS)]);
    let slow = rig.keeper.clone().with_env("FAKE_KEEPER_SLEEP_MS", "5000");
    let started = std::time::Instant::now();
    let result = slow.run(&["status"], Duration::from_millis(200));
    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
fn missing_program_is_an_error() {
    let missing = Keeper::replaced_by(Path::new("no-such-keeper-program"));
    let error = missing.run(&["done"], Duration::from_secs(1)).unwrap_err();
    assert!(!error.to_string().is_empty());
    assert!(keeper(Path::new("no-such-python-program"), &["status"]).is_err());
}

#[test]
fn stop_calls_done_once() {
    let rig = rig(&[("done", r#"{"ended_live": true, "released": true}"#)]);
    let mut tracker = DoneTracker::default();
    // A turn: idle at start (nothing to end), working, idle, the same idle again on later polls.
    let polls = [
        Status::Idle,
        Status::Working,
        Status::Idle,
        Status::Idle,
        Status::Idle,
    ];
    for status in polls {
        if tracker.should_end_live(status) {
            assert!(rig.keeper.done());
        }
    }
    assert_eq!(rig.log(), vec!["done"]);
}

#[test]
fn exit_calls_done() {
    let rig = rig(&[("done", r#"{"ended_live": false, "released": true}"#)]);
    let mut tracker = DoneTracker::default();
    // The process ends mid-turn, even when the first status seen is already exited.
    assert!(!tracker.should_end_live(Status::Working));
    assert!(!tracker.should_end_live(Status::NeedsYou));
    assert!(tracker.should_end_live(Status::Exited));
    assert!(!tracker.should_end_live(Status::Exited));
    assert!(DoneTracker::default().should_end_live(Status::Exited));
    assert!(rig.keeper.done());
    assert_eq!(rig.log(), vec!["done"]);
}

#[test]
fn quit_ends_live_mode() {
    let rig = rig(&[("done", r#"{"ended_live": true, "released": true}"#)]);
    assert!(end_live_on_quit(&rig.keeper));
    assert_eq!(rig.log(), vec!["done"]);
    // A keeper that cannot answer must not hang or panic the quit.
    assert!(!end_live_on_quit(&self::rig(&[]).keeper));
}

#[test]
fn connect_autocad_mac_shows_step_then_waits_live() {
    let rig = rig(&[
        (
            "connect",
            r#"{"state": "needs_you", "step": "Type ARCHLIVE in AutoCAD", "document": "plan.dwg"}"#,
        ),
        ("wait-live", r#"{"live": true}"#),
    ]);
    let mut steps = Vec::new();
    let result = rig
        .keeper
        .connect_flow("autocad", |state| steps.push(state.step.clone()));
    assert_eq!(steps, vec!["Type ARCHLIVE in AutoCAD"]);
    assert_eq!(result.state, "connected");
    assert_eq!(result.document, "plan.dwg");
    assert_eq!(
        rig.log(),
        vec!["connect autocad --seconds 20", "wait-live --seconds 120"]
    );
}

#[test]
fn connect_that_never_goes_live_keeps_the_step() {
    let rig = rig(&[
        (
            "connect",
            r#"{"state": "needs_you", "step": "Type ARCHLIVE in AutoCAD", "document": ""}"#,
        ),
        ("wait-live", r#"{"live": false}"#),
    ]);
    let result = rig.keeper.connect_flow("autocad", |_| {});
    assert_eq!(result.state, "needs_you");
    assert_eq!(result.step, "Type ARCHLIVE in AutoCAD");

    // The keeper fails while waiting: the plain failure line.
    let broken = self::rig(&[(
        "connect",
        r#"{"state": "needs_you", "step": "Type it", "document": ""}"#,
    )]);
    assert_eq!(
        broken.keeper.connect_flow("autocad", |_| {}),
        AppState::failed()
    );
}

#[test]
fn connect_that_succeeds_or_fails_at_once_does_not_wait() {
    let rig = rig(&[(
        "connect",
        r#"{"state": "connected", "step": "", "document": "a.3dm"}"#,
    )]);
    let result = rig
        .keeper
        .connect_flow("rhino", |_| panic!("no step to show"));
    assert_eq!(result.state, "connected");
    assert_eq!(rig.log(), vec!["connect rhino --seconds 20"]);

    let failed = self::rig(&[]);
    let result = failed
        .keeper
        .connect_flow("rhino", |_| panic!("no step to show"));
    assert_eq!(result.step, FAILURE_STEP);
    assert_eq!(failed.log(), vec!["connect rhino --seconds 20"]);
}

#[test]
fn tools_list_gives_read_only_names() {
    let rig = rig(&[(
        "tools",
        r#"{"tools": [{"name": "rhino_info", "read_only": true},
                      {"name": "rhino_run_python", "read_only": false},
                      {"name": "autocad_info", "read_only": true}]}"#,
    )]);
    assert_eq!(
        rig.keeper.read_only_tools(),
        Some(vec!["rhino_info".to_string(), "autocad_info".to_string()])
    );
    // Failure and a wrong shape both mean: use the built-in list.
    assert_eq!(self::rig(&[]).keeper.read_only_tools(), None);
    assert_eq!(self::rig(&[("tools", "{}")]).keeper.read_only_tools(), None);
}
