//! Test stand-in for `claude`: speaks stream-json on stdin/stdout.
//!
//! - Session id: the value after `--session-id` or `--resume` in its arguments, else
//!   `FAKE_CLAUDE_SESSION_ID`, else `fake-session-1`. Prints an `init` line at start.
//! - `FAKE_CLAUDE_MISSING_SESSION`, `FAKE_CLAUDE_FAIL_START`: startup failures (see `main`).
//! - `FAKE_CLAUDE_STDERR`: printed on stderr at start.
//! - `FAKE_CLAUDE_ERROR_START`: one error result with that text, no init, exit 1.
//! - `FAKE_CLAUDE_CRASH` set: exits (code 1) right after the `init` line, like a dying process.
//! - `FAKE_CLAUDE_RECORD` set: writes the arguments, the working folder and a few environment values
//!   to that file as JSON,
//!   so tests can check what the app launched it with.
//! - For every stdin line of type `user`, prints the next turn from the script file
//!   named in `FAKE_CLAUDE_SCRIPT`. Turns are separated by a line `---`.
//! - Prints each `tool_use` line, then runs the `PreToolUse` command and reads its answer. A refusal
//!   (`permissionDecision: deny`) replaces that tool's result with an error result carrying the
//!   refusal reason, as Claude does. The `Stop` command runs after each turn. Commands come from the
//!   file given with `--settings`, and its `env` is applied to them, as Claude does.

use serde_json::{json, Map, Value};
use std::io::{self, BufRead, Write};
use std::process::{Command, Stdio};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let settings_text = args
        .windows(2)
        .find(|pair| pair[0] == "--settings")
        .and_then(|pair| std::fs::read_to_string(&pair[1]).ok())
        .unwrap_or_default();
    let settings = serde_json::from_str::<Value>(&settings_text).unwrap_or(Value::Null);
    let session_id = args
        .windows(2)
        .find(|pair| pair[0] == "--session-id" || pair[0] == "--resume")
        .map(|pair| pair[1].clone())
        .unwrap_or_else(|| {
            std::env::var("FAKE_CLAUDE_SESSION_ID").unwrap_or_else(|_| "fake-session-1".to_string())
        });
    record_launch(&args);

    // `FAKE_CLAUDE_MISSING_SESSION` (only when resuming): what Claude Code 2.1.345 does for an
    // unknown session id: the line on stderr, one error result on stdout, no init, exit 1.
    // `FAKE_CLAUDE_FAIL_START` (any start): exit 1 at once with nothing on stdout.
    // `FAKE_CLAUDE_STDERR`: a line on stderr at start, as Claude prints its own problems.
    if let Ok(text) = std::env::var("FAKE_CLAUDE_STDERR") {
        eprintln!("{text}");
    }
    // `FAKE_CLAUDE_ERROR_START`: Claude's own error result with this text, no init, exit 1
    // (as when it is signed out before a session starts).
    if let Ok(text) = std::env::var("FAKE_CLAUDE_ERROR_START") {
        let result = json!({"type": "result", "subtype": "success", "is_error": true,
            "num_turns": 0, "result": text, "session_id": session_id});
        println!("{result}");
        std::process::exit(1);
    }
    if std::env::var_os("FAKE_CLAUDE_FAIL_START").is_some() {
        std::process::exit(1);
    }
    if std::env::var_os("FAKE_CLAUDE_MISSING_SESSION").is_some()
        && args.iter().any(|a| a == "--resume")
    {
        eprintln!("No conversation found with session ID: {session_id}");
        let result = json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
            "num_turns": 0, "session_id": session_id});
        println!("{result}");
        std::process::exit(1);
    }

    let mut out = io::stdout().lock();
    let init = json!({"type": "system", "subtype": "init", "session_id": session_id, "tools": []});
    let _ = writeln!(out, "{init}");
    let _ = out.flush();
    if std::env::var_os("FAKE_CLAUDE_CRASH").is_some() {
        std::process::exit(1);
    }

    let turns = load_turns(&std::env::var("FAKE_CLAUDE_SCRIPT").unwrap_or_default());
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
        // A tool use the hooks refused: its own result is replaced by an error for the model.
        let mut refused: Option<(String, String)> = None;
        for script_line in lines {
            if let Some((id, name, input)) = tool_use_of(&script_line) {
                let _ = writeln!(out, "{script_line}");
                let _ = out.flush();
                let answer = run_hooks(
                    &settings,
                    "PreToolUse",
                    json!({"session_id": session_id, "tool_name": name, "tool_input": input}),
                );
                refused = refusal_of(answer.as_ref()).map(|reason| (id, reason));
                continue;
            }
            if is_tool_result(&script_line) {
                if let Some((id, reason)) = refused.take() {
                    let error = json!({"type": "user", "message": {"role": "user", "content": [
                        {"type": "tool_result", "tool_use_id": id, "is_error": true, "content": reason}
                    ]}});
                    let _ = writeln!(out, "{error}");
                    let _ = out.flush();
                    continue;
                }
            }
            let _ = writeln!(out, "{script_line}");
            let _ = out.flush();
        }
        run_hooks(&settings, "Stop", json!({"session_id": session_id}));
    }
}

/// Writes the arguments and the environment values the tests look at to `FAKE_CLAUDE_RECORD`.
fn record_launch(args: &[String]) {
    let Some(path) = std::env::var_os("FAKE_CLAUDE_RECORD") else {
        return;
    };
    let mut env = Map::new();
    for key in [
        "ANTHROPIC_API_KEY",
        "CLAUDECODE",
        "ARCHAPP_URL",
        "ARCHAPP_TOKEN",
        "PATH",
    ] {
        env.insert(key.to_string(), json!(std::env::var(key).ok()));
    }
    let cwd = std::env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_default();
    let record = json!({"args": &args[1..], "env": env, "cwd": cwd});
    let _ = std::fs::write(path, record.to_string());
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

/// The id, tool name and input when a script line is an assistant `tool_use` block.
fn tool_use_of(script_line: &str) -> Option<(String, String, Value)> {
    let value: Value = serde_json::from_str(script_line).ok()?;
    let block = value
        .get("message")?
        .get("content")?
        .as_array()?
        .iter()
        .find(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))?;
    let id = block.get("id")?.as_str()?.to_string();
    let name = block.get("name")?.as_str()?.to_string();
    Some((id, name, block.get("input").cloned().unwrap_or(Value::Null)))
}

/// True when a script line is a user message carrying a tool result.
fn is_tool_result(script_line: &str) -> bool {
    serde_json::from_str::<Value>(script_line)
        .ok()
        .and_then(|v| v.get("message")?.get("content")?.as_array().cloned())
        .is_some_and(|blocks| {
            blocks
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        })
}

/// The reason when a hook answer denies the tool use.
fn refusal_of(answer: Option<&Value>) -> Option<String> {
    let out = answer?.get("hookSpecificOutput")?;
    if out.get("permissionDecision")?.as_str()? != "deny" {
        return None;
    }
    Some(
        out.get("permissionDecisionReason")
            .and_then(Value::as_str)
            .unwrap_or("Refused")
            .to_string(),
    )
}

/// Runs every command registered for `event` in the settings, with the payload on stdin and the
/// settings' `env` added to its environment. Returns the last JSON a command printed, if any.
fn run_hooks(settings: &Value, event: &str, payload: Value) -> Option<Value> {
    let groups = settings
        .get("hooks")
        .and_then(|h| h.get(event))
        .and_then(Value::as_array)?;
    let env: Vec<(String, String)> = settings
        .get("env")
        .and_then(Value::as_object)
        .map(|vars| {
            vars.iter()
                .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let mut answer = None;
    for command in groups
        .iter()
        .filter_map(|group| group.get("hooks").and_then(Value::as_array))
        .flatten()
        .filter_map(|hook| hook.get("command").and_then(Value::as_str))
    {
        let mut child = match shell(command)
            .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => continue,
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = writeln!(stdin, "{payload}");
        }
        let Ok(output) = child.wait_with_output() else {
            continue;
        };
        let text = String::from_utf8_lossy(&output.stdout);
        if let Ok(value) = serde_json::from_str::<Value>(text.trim()) {
            answer = Some(value);
        }
    }
    answer
}

/// Git for Windows' bash, the shell Claude prefers on Windows when it is installed.
const GIT_BASH: &str = "C:/Program Files/Git/bin/bash.exe";

/// Runs a hook command the way Claude does: Git Bash on Windows when it is installed, otherwise
/// PowerShell (a machine without Git); `sh` elsewhere.
fn shell(command: &str) -> Command {
    if cfg!(windows) {
        if std::path::Path::new(GIT_BASH).is_file() {
            let mut cmd = Command::new(GIT_BASH);
            cmd.arg("-c").arg(command);
            cmd
        } else {
            let mut cmd = Command::new("powershell");
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            cmd
        }
    } else {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command);
        cmd
    }
}
