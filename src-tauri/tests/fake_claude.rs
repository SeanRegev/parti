//! The stand-in speaks stream-json: init, scripted turns, hooks from --settings.

use architect_app_lib::claude::events::{parse_line, ChatEvent};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn read_line(stdout: &mut impl BufRead) -> String {
    let mut line = String::new();
    stdout.read_line(&mut line).expect("read line");
    line
}

#[test]
fn speaks_scripted_turns_and_runs_hooks() {
    let dir = tempfile::tempdir().expect("temp dir");
    let log = dir.path().join("hooks.log");
    let log_path = log.display().to_string().replace('\\', "/");
    let script = dir.path().join("script.jsonl");
    std::fs::write(
        &script,
        concat!(
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"שלום"}]}}"#,
            "\n",
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Read","input":{}}]}}"#,
            "\n",
            r#"{"type":"result","total_cost_usd":0.01,"usage":{"input_tokens":3,"output_tokens":4}}"#,
            "\n---\n",
            r#"{"type":"result","total_cost_usd":0.02,"usage":{"input_tokens":5,"output_tokens":6}}"#,
            "\n"
        ),
    )
    .expect("write script");
    let settings = dir.path().join("settings.json");
    let hook = |text: &str| format!("echo {text}>>\"{log_path}\"");
    std::fs::write(
        &settings,
        serde_json::json!({
            "hooks": {
                "PreToolUse": [{"hooks": [{"type": "command", "command": hook("pre")}]}],
                "Stop": [{"hooks": [{"type": "command", "command": hook("stop")}]}]
            }
        })
        .to_string(),
    )
    .expect("write settings");

    let mut child = Command::new(env!("CARGO_BIN_EXE_fake_claude"))
        .arg("--settings")
        .arg(&settings)
        .env("FAKE_CLAUDE_SCRIPT", &script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start fake claude");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));

    let first = read_line(&mut stdout);
    assert!(matches!(parse_line(&first), Some(ChatEvent::Init { .. })));

    // Turn 1 has three script lines, turn 2 has one.
    let mut done = Vec::new();
    for lines_in_turn in [3, 1] {
        writeln!(
            stdin,
            r#"{{"type":"user","message":{{"role":"user","content":"hi"}}}}"#
        )
        .expect("send user message");
        stdin.flush().expect("flush");
        for _ in 0..lines_in_turn {
            done.push(parse_line(&read_line(&mut stdout)));
        }
    }
    drop(stdin);
    assert!(child.wait().expect("exit").success());

    assert_eq!(
        done[0],
        Some(ChatEvent::Text {
            text: "שלום".to_string()
        })
    );
    assert!(matches!(done[1], Some(ChatEvent::ToolUse { .. })));
    assert!(matches!(done[2], Some(ChatEvent::TurnDone { .. })));
    assert!(matches!(done[3], Some(ChatEvent::TurnDone { .. })));

    let log_text = std::fs::read_to_string(&log).expect("hook log");
    assert_eq!(log_text.matches("pre").count(), 1, "PreToolUse runs once");
    assert_eq!(
        log_text.matches("stop").count(),
        2,
        "Stop runs after each turn"
    );
}
