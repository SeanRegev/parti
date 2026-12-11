//! One chat: one `claude` process in stream-json mode, started in the project folder.
//! Messages go in as stream-json lines on stdin; events come out of stdout as `ChatEvent`s.
//! The process gets only the `arch-apps` connection, no shell or screen control, its own
//! hooks (for status) and no user settings. Its environment drops the API key and the
//! CLAUDECODE marker, so the user's claude.ai sign-in is the one used. Follows the
//! CC-Dashboard launch rules in `loadout.js` and `hooks-settings.js`.

use super::events::{parse_events, ChatEvent};
use super::locate::find_claude;
use crate::hooks::{set_status, HookServer, Status};
use crate::mcp_config::{write_launcher, write_mcp_config, write_settings};
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use uuid::Uuid;

/// Tools a chat may never use: no shell, no file writes made outside the arch-apps tools, no
/// schedules, no remote triggers, no screen control. Bash also removes PowerShell and Monitor.
pub const DISALLOWED_TOOLS: [&str; 13] = [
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
];

/// Variables removed from the child's environment: an API key overrides the claude.ai sign-in,
/// and CLAUDECODE makes a child claude behave as if nested in another session.
pub const STRIPPED_ENV: [&str; 2] = ["ANTHROPIC_API_KEY", "CLAUDECODE"];

/// What a chat needs to start.
pub struct SessionOptions {
    pub folder: PathBuf,
    pub session_id: Uuid,
    /// `true` continues the conversation with this session id (after the process died or the app restarted).
    pub resume: bool,
}

/// Where the programs and files of a chat come from. `Launch::for_app` is what the app uses;
/// tests build their own with a stand-in `claude`.
pub struct Launch {
    pub claude: PathBuf,
    pub python: PathBuf,
    pub data_dir: PathBuf,
    pub hook_exe: PathBuf,
    pub extra_env: Vec<(String, String)>,
}

impl Launch {
    /// The real launch: the user's `claude`, the bundled-or-PATH Python, the app's data dir,
    /// and this program as the hook relay.
    pub fn for_app() -> Launch {
        let python = python_command();
        Launch {
            claude: find_claude().unwrap_or_else(|| PathBuf::from("claude")),
            python,
            data_dir: app_data_dir(),
            hook_exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("parti")),
            extra_env: Vec::new(),
        }
    }
}

/// The Python the app runs (the chat's tools and the keeper): `ARCHAPP_PYTHON`, else `python`
/// (`python3` off Windows).
pub fn python_command() -> PathBuf {
    std::env::var_os("ARCHAPP_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "python" } else { "python3" }))
}

/// The app's own data folder. Everything the app writes for a chat goes under it.
pub fn app_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("ARCHAPP_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
    } else if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support")
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local").join("share"))
    };
    base.join("Parti")
}

/// The arguments of one `claude` process for a chat. `resume` continues an earlier session id.
pub fn session_args(session_id: &str, resume: bool, mcp: &Path, settings: &Path) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push(if resume { "--resume" } else { "--session-id" }.to_string());
    args.push(session_id.to_string());
    args.push(format!("--mcp-config={}", mcp.display()));
    args.push("--strict-mcp-config".to_string());
    args.push("--settings".to_string());
    args.push(settings.display().to_string());
    // The user's own Claude settings (and their hooks and plugins) are not loaded; project and local ones are.
    args.push("--setting-sources".to_string());
    args.push("project,local".to_string());
    // Every tool use asks the app's hooks; nothing is allowed by default.
    args.push("--permission-mode".to_string());
    args.push("default".to_string());
    args.push("--disallowedTools".to_string());
    args.extend(DISALLOWED_TOOLS.iter().map(|t| t.to_string()));
    args
}

/// One user message as a stream-json input line.
pub fn user_line(text: &str) -> String {
    json!({"type": "user", "message": {"role": "user", "content": text}}).to_string()
}

/// One chat. Dropping it ends the `claude` process.
pub struct Session {
    id: String,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    events: Option<Receiver<ChatEvent>>,
}

impl Session {
    /// Starts (or resumes) a chat with the app's own launch settings.
    pub fn start(opts: SessionOptions, server: &HookServer) -> Session {
        Session::start_with(opts, server, &Launch::for_app())
    }

    /// Starts (or resumes) a chat with the given launch settings. If the process cannot start,
    /// the status is `Exited` and the event stream is closed.
    pub fn start_with(opts: SessionOptions, server: &HookServer, launch: &Launch) -> Session {
        let id = opts.session_id.to_string();
        let board = server.board();
        set_status(&board, &id, Status::Idle);
        let (tx, rx) = mpsc::channel();

        let python_env = [
            ("PYTHONIOENCODING".to_string(), "utf-8".to_string()),
            ("PYTHONUTF8".to_string(), "1".to_string()),
        ];
        let dir = launch.data_dir.join("sessions").join(&id);
        let spawned = write_launcher(&launch.data_dir, &launch.hook_exe)
            .and_then(|hook| {
                let mcp = write_mcp_config(&dir, &launch.python, &python_env)?;
                let settings = write_settings(&dir, &hook, &server.url, &server.token)?;
                Ok((mcp, settings))
            })
            .and_then(|(mcp, settings)| {
                let args = session_args(&id, opts.resume, &mcp, &settings);
                let mut cmd = Command::new(&launch.claude);
                cmd.args(&args)
                    .current_dir(&opts.folder)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .env("ARCHAPP_URL", &server.url)
                    .env("ARCHAPP_TOKEN", &server.token);
                for (key, value) in &launch.extra_env {
                    cmd.env(key, value);
                }
                for key in STRIPPED_ENV {
                    cmd.env_remove(key);
                }
                cmd.spawn()
            });

        match spawned {
            Ok(mut child) => {
                let stdin = child.stdin.take();
                let stdout = child.stdout.take().expect("stdout is piped");
                let reader_board = board.clone();
                let reader_id = id.clone();
                thread::spawn(move || read_events(stdout, &tx, &reader_board, &reader_id));
                Session {
                    id,
                    child: Some(child),
                    stdin,
                    events: Some(rx),
                }
            }
            Err(_) => {
                set_status(&board, &id, Status::Exited);
                drop(tx);
                Session {
                    id,
                    child: None,
                    stdin: None,
                    events: Some(rx),
                }
            }
        }
    }

    /// The session id (the conversation id Claude keeps).
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Sends one user message. If the process is gone, nothing happens; the status shows it.
    pub fn send(&mut self, text: &str) {
        if let Some(stdin) = self.stdin.as_mut() {
            let _ = writeln!(stdin, "{}", user_line(text));
            let _ = stdin.flush();
        }
    }

    /// The chat's events, in order. The first call gets the stream; later calls get an empty one.
    pub fn events(&mut self) -> Receiver<ChatEvent> {
        self.events.take().unwrap_or_else(|| mpsc::channel().1)
    }

    /// Ends the `claude` process.
    pub fn stop(&mut self) {
        self.stdin = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Reads stdout until the process closes it, sending each event on. When the process is gone,
/// the session's status becomes `Exited`.
fn read_events(stdout: ChildStdout, tx: &Sender<ChatEvent>, board: &crate::hooks::Board, id: &str) {
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        for event in parse_events(&line) {
            if !matches!(event, ChatEvent::Other) {
                let _ = tx.send(event);
            }
        }
    }
    set_status(board, id, Status::Exited);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_args_are_exact_for_a_new_chat() {
        let args = session_args(
            "2b32-aaaa",
            false,
            Path::new("C:/data/mcp.json"),
            Path::new("C:/data/settings.json"),
        );
        let mut expected = vec![
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--session-id",
            "2b32-aaaa",
            "--mcp-config=C:/data/mcp.json",
            "--strict-mcp-config",
            "--settings",
            "C:/data/settings.json",
            "--setting-sources",
            "project,local",
            "--permission-mode",
            "default",
            "--disallowedTools",
        ];
        expected.extend(DISALLOWED_TOOLS);
        assert_eq!(args, expected);
    }

    #[test]
    fn resume_uses_same_session_id() {
        let args = session_args("abc", true, Path::new("m.json"), Path::new("s.json"));
        let at = args.iter().position(|a| a == "--resume").expect("--resume");
        assert_eq!(args[at + 1], "abc");
        assert!(!args.iter().any(|a| a == "--session-id"));
    }

    #[test]
    fn disallowed_tools_keep_the_arch_apps_tools_and_read_tools() {
        for kept in [
            "Read",
            "Glob",
            "Grep",
            "WebSearch",
            "WebFetch",
            "ToolSearch",
            "Skill",
            "Task",
        ] {
            assert!(!DISALLOWED_TOOLS.contains(&kept), "{kept} stays allowed");
        }
        assert!(DISALLOWED_TOOLS.contains(&"Bash"));
        assert!(DISALLOWED_TOOLS.contains(&"computer"));
    }

    #[test]
    fn user_line_is_stream_json_with_hebrew_intact() {
        let line = user_line("שלום");
        let value: serde_json::Value = serde_json::from_str(&line).expect("json");
        assert_eq!(value["type"], "user");
        assert_eq!(value["message"]["role"], "user");
        assert_eq!(value["message"]["content"], "שלום");
    }

    #[test]
    fn app_data_dir_is_named_for_the_app() {
        let dir = app_data_dir();
        assert!(dir.ends_with("Parti"));
        assert!(!dir.to_string_lossy().contains(".claude"));
    }

    #[test]
    fn launch_for_app_uses_the_app_data_dir() {
        let launch = Launch::for_app();
        assert_eq!(launch.data_dir, app_data_dir());
        assert!(launch.extra_env.is_empty());
    }
}
