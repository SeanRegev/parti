//! The hook command written into the settings file, run the way Claude runs it: on Windows under
//! PowerShell, cmd and (when installed) Git Bash; elsewhere under sh. The folder name has a space on purpose.

use architect_app_lib::hooks::{HookServer, Status};
use architect_app_lib::mcp_config::{write_launcher, write_settings};
use serde_json::Value;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Writes the launcher and settings the way the app does, into a folder whose name has a space.
/// Returns the temp folder (keep it alive) and the settings as JSON.
fn written_settings(server: &HookServer) -> (tempfile::TempDir, Value) {
    let dir = tempfile::tempdir().expect("temp dir");
    let data = dir.path().join("my data dir");
    let launcher =
        write_launcher(&data, Path::new(env!("CARGO_BIN_EXE_architect-app"))).expect("launcher");
    let file = write_settings(&data, &launcher, &server.url, &server.token).expect("settings");
    let text = std::fs::read_to_string(file).expect("read settings");
    (dir, serde_json::from_str(&text).expect("settings json"))
}

/// The command Claude would run for PreToolUse, exactly as written to the settings file.
fn pre_tool_command(settings: &Value) -> String {
    settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"]
        .as_str()
        .expect("PreToolUse command")
        .to_string()
}

/// Runs one hook the way Claude does: the settings' environment, the payload on stdin.
fn run_hook(mut cmd: Command, settings: &Value, session: &str) {
    for (key, value) in settings["env"].as_object().expect("settings env") {
        cmd.env(key, value.as_str().expect("env value"));
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("the shell starts");
    let payload = format!(r#"{{"session_id":"{session}","tool_name":"Read"}}"#);
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(payload.as_bytes())
        .expect("payload");
    let out = child.wait_with_output().expect("hook finished");
    assert!(
        out.status.success(),
        "{session}: the hook exits cleanly, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Git for Windows' bash, when it is installed.
#[cfg(windows)]
fn git_bash() -> Option<std::path::PathBuf> {
    let path = std::path::PathBuf::from("C:/Program Files/Git/bin/bash.exe");
    path.is_file().then_some(path)
}

#[cfg(windows)]
#[test]
fn hook_command_runs_under_powershell_and_cmd() {
    use std::os::windows::process::CommandExt;

    let server = HookServer::start();
    let (_dir, settings) = written_settings(&server);
    let command = pre_tool_command(&settings);
    assert!(
        command.starts_with("powershell "),
        "the Windows command: {command}"
    );

    // PowerShell: the way Claude runs hooks on a machine without Git.
    let mut powershell = Command::new("powershell");
    powershell.args(["-NoProfile", "-NonInteractive", "-Command", &command]);
    run_hook(powershell, &settings, "ps-session");
    assert_eq!(
        server.status("ps-session"),
        Status::Working,
        "PowerShell reached the app"
    );

    // cmd: raw_arg keeps the command text as it is.
    let mut cmd = Command::new("cmd");
    cmd.raw_arg(format!("/c {command}"));
    run_hook(cmd, &settings, "cmd-session");
    assert_eq!(
        server.status("cmd-session"),
        Status::Working,
        "cmd reached the app"
    );

    // Git Bash: the way Claude runs hooks when it is installed.
    if let Some(bash) = git_bash() {
        let mut bash_cmd = Command::new(bash);
        bash_cmd.arg("-c").arg(&command);
        run_hook(bash_cmd, &settings, "bash-session");
        assert_eq!(
            server.status("bash-session"),
            Status::Working,
            "Git Bash reached the app"
        );
    } else {
        eprintln!("Git Bash is not installed here: the bash case was not run");
    }
    assert!(
        server.hooks_received() >= 2,
        "every run was a round-trip to the app"
    );
}

#[cfg(unix)]
#[test]
fn hook_command_runs_under_sh() {
    let server = HookServer::start();
    let (_dir, settings) = written_settings(&server);
    let command = pre_tool_command(&settings);
    let mut sh = Command::new("sh");
    sh.arg("-c").arg(&command);
    run_hook(sh, &settings, "sh-session");
    assert_eq!(server.status("sh-session"), Status::Working);
}
