//! Test stand-in for `claude`: speaks stream-json on stdin/stdout.
//!
//! - Prints an `init` line at start (session id from `FAKE_CLAUDE_SESSION_ID`).
//! - For every stdin line of type `user`, prints the next turn from the script file
//!   named in `FAKE_CLAUDE_SCRIPT`. Turns are separated by a line `---`.
//! - Runs the `PreToolUse` command before each `tool_use` line and the `Stop` command
//!   after each turn, both read from the file given with `--settings`.
//!   Hook output is ignored; this stand-in does not block tools.

use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let settings = args
        .windows(2)
        .find(|pair| pair[0] == "--settings")
        .and_then(|pair| std::fs::read_to_string(&pair[1]).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or(Value::Null);
    let session_id =
        std::env::var("FAKE_CLAUDE_SESSION_ID").unwrap_or_else(|_| "fake-session-1".to_string());
    let turns = load_turns(&std::env::var("FAKE_CLAUDE_SCRIPT").unwrap_or_default());

    let mut out = io::stdout().lock();
    let init = json!({"type": "system", "subtype": "init", "session_id": session_id, "tools": []});
    let _ = writeln!(out, "{init}");
    let _ = out.flush();

    let mut turn_index = 0;
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let is_user_message = serde_json::from_str::<Value>(&line)
            .ok()
            .and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_string))
            .as_deref()
            == Some("user");
        if !is_user_message {
            continue;
        }
        let lines = turns.get(turn_index).cloned().unwrap_or_default();
        turn_index += 1;
        for script_line in lines {
            if let Some((name, input)) = tool_use_of(&script_line) {
                run_hooks(
                    &settings,
                    "PreToolUse",
                    json!({"tool_name": name, "tool_input": input}),
                );
            }
            let _ = writeln!(out, "{script_line}");
            let _ = out.flush();
        }
        run_hooks(&settings, "Stop", json!({"session_id": session_id}));
    }
}

/// Splits the script into turns; each turn is a list of non-empty lines.
fn load_turns(path: &str) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut turns = vec![Vec::new()];
    for line in text.lines() {
        if line.trim() == "---" {
            turns.push(Vec::new());
        } else if !line.trim().is_empty() {
            turns
                .last_mut()
                .expect("at least one turn")
                .push(line.to_string());
        }
    }
    turns.retain(|turn| !turn.is_empty());
    turns
}

/// The tool name and input when a script line is an assistant `tool_use` block.
fn tool_use_of(script_line: &str) -> Option<(String, Value)> {
    let value: Value = serde_json::from_str(script_line).ok()?;
    let block = value
        .get("message")?
        .get("content")?
        .as_array()?
        .iter()
        .find(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))?;
    let name = block.get("name")?.as_str()?.to_string();
    Some((name, block.get("input").cloned().unwrap_or(Value::Null)))
}

/// Runs every command registered for `event` in the settings, with the payload on stdin.
fn run_hooks(settings: &Value, event: &str, payload: Value) {
    let Some(groups) = settings
        .get("hooks")
        .and_then(|h| h.get(event))
        .and_then(Value::as_array)
    else {
        return;
    };
    for command in groups
        .iter()
        .filter_map(|group| group.get("hooks").and_then(Value::as_array))
        .flatten()
        .filter_map(|hook| hook.get("command").and_then(Value::as_str))
    {
        let mut child = shell(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(child) = child.as_mut() {
            if let Some(stdin) = child.stdin.as_mut() {
                let _ = writeln!(stdin, "{payload}");
            }
            let _ = child.wait();
        }
    }
}

fn shell(command: &str) -> Command {
    if cfg!(windows) {
        // raw_arg keeps the command's own quotes as cmd.exe expects them.
        let mut cmd = Command::new("cmd");
        cmd.raw_arg(format!("/C {command}"));
        cmd
    } else {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command);
        cmd
    }
}
