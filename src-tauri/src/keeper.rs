//! The keeper: the bridges' small command-line helper (`python -m arch_apps_mcp.keeper <command>`)
//! that reports which apps are open, connects them, and ends live mode. Every command prints one
//! JSON object. Any failure (cannot start, non-zero exit, too slow, not JSON) is a `KeeperError`,
//! and the panel then tells the person in plain words to click Connect again.
//! `ARCHAPP_KEEPER` replaces the whole command (tests point it at `fake_keeper`).

use crate::hooks::Status;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The line shown when the keeper could not be reached (Hebrew first, like every line on the screen).
pub const FAILURE_STEP: &str = "משהו השתבש בחיבור. לחצו על חיבור כדי לנסות שוב.";
/// Every app the keeper knows; the panel of this version shows only the first two.
pub const APPS: [&str; 6] = [
    "autocad",
    "rhino",
    "revit",
    "illustrator",
    "indesign",
    "photoshop",
];

const STATUS_TIMEOUT: Duration = Duration::from_secs(8);
const DONE_TIMEOUT: Duration = Duration::from_secs(10);
const TOOLS_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_SECONDS: u64 = 20;
const WAIT_LIVE_SECONDS: u64 = 120;
/// Extra time over the keeper's own `--seconds` before the app gives up on it.
const GRACE: Duration = Duration::from_secs(10);

/// Why a keeper call produced no answer. The text is for logs, never for the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeeperError(pub String);

impl std::fmt::Display for KeeperError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for KeeperError {}

/// One app as the panel shows it. `state` is `connected`, `needs_you`, `closed` or `not_installed`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppState {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub step: String,
    #[serde(default)]
    pub document: String,
}

impl AppState {
    /// What an app shows when the keeper could not be reached.
    pub fn failed() -> AppState {
        AppState {
            state: "needs_you".to_string(),
            step: FAILURE_STEP.to_string(),
            document: String::new(),
        }
    }
}

/// How to run the keeper: the Python to use, or a replacement command, plus extra environment.
#[derive(Debug, Clone)]
pub struct Keeper {
    python: PathBuf,
    replacement: Option<PathBuf>,
    env: Vec<(String, String)>,
}

/// Runs `keeper <args>` with the Python the session uses (or `ARCHAPP_KEEPER`). Returns its one
/// JSON object.
pub fn keeper(python: &Path, args: &[&str]) -> Result<Value, KeeperError> {
    Keeper::from_env(python).run_args(args)
}

impl Keeper {
    /// The real keeper: `python -m arch_apps_mcp.keeper`, unless `ARCHAPP_KEEPER` names a command.
    pub fn from_env(python: &Path) -> Keeper {
        Keeper {
            python: python.to_path_buf(),
            replacement: std::env::var_os("ARCHAPP_KEEPER").map(PathBuf::from),
            env: Vec::new(),
        }
    }

    /// A keeper that runs `command` instead of Python (tests).
    pub fn replaced_by(command: &Path) -> Keeper {
        Keeper {
            python: PathBuf::new(),
            replacement: Some(command.to_path_buf()),
            env: Vec::new(),
        }
    }

    /// Adds an environment variable for the keeper process.
    pub fn with_env(mut self, key: &str, value: &str) -> Keeper {
        self.env.push((key.to_string(), value.to_string()));
        self
    }

    /// Runs one command with the timeout its kind needs.
    pub fn run_args(&self, args: &[&str]) -> Result<Value, KeeperError> {
        self.run(args, timeout_for(args))
    }

    /// Runs one command; the process is killed when it takes longer than `timeout`.
    pub fn run(&self, args: &[&str], timeout: Duration) -> Result<Value, KeeperError> {
        let mut command = match &self.replacement {
            Some(path) => Command::new(path),
            None => {
                let mut c = Command::new(&self.python);
                c.args(["-m", "arch_apps_mcp.keeper"]);
                c
            }
        };
        command
            .args(args)
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // no console window
        }
        let mut child = command
            .spawn()
            .map_err(|e| KeeperError(format!("cannot start the keeper: {e}")))?;
        let mut stdout = child.stdout.take().expect("piped stdout");
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stdout.read_to_string(&mut text);
            text
        });
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() >= timeout => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(KeeperError("the keeper took too long".to_string()));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(KeeperError(format!("the keeper is not answering: {e}"))),
            }
        };
        let text = reader.join().unwrap_or_default();
        if !status.success() {
            return Err(KeeperError(format!("the keeper failed ({status})")));
        }
        serde_json::from_str::<Value>(text.trim())
            .map_err(|_| KeeperError("the keeper's answer was not readable".to_string()))
    }

    /// Every app's state. A failure shows all apps as needing a Connect click.
    pub fn status(&self) -> BTreeMap<String, AppState> {
        let parsed = self
            .run_args(&["status"])
            .ok()
            .and_then(|value| parse_status(&value));
        parsed.unwrap_or_else(|| {
            APPS.iter()
                .map(|app| (app.to_string(), AppState::failed()))
                .collect()
        })
    }

    /// Asks the keeper to connect one app.
    pub fn connect(&self, app: &str) -> AppState {
        let seconds = CONNECT_SECONDS.to_string();
        self.run_args(&["connect", app, "--seconds", &seconds])
            .ok()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_else(AppState::failed)
    }

    /// Waits until live mode is on. `None` when the keeper could not be reached.
    pub fn wait_live(&self) -> Option<bool> {
        let seconds = WAIT_LIVE_SECONDS.to_string();
        let value = self.run_args(&["wait-live", "--seconds", &seconds]).ok()?;
        value.get("live").and_then(Value::as_bool)
    }

    /// Connects one app. When the app needs the person to do something (`needs_you`), `on_step` is
    /// called with that state first (so the screen shows the line), then the keeper waits for live
    /// mode; the app turns connected when it comes.
    pub fn connect_flow(&self, app: &str, mut on_step: impl FnMut(&AppState)) -> AppState {
        let first = self.connect(app);
        if first.state != "needs_you" || first.step == FAILURE_STEP {
            return first;
        }
        on_step(&first);
        match self.wait_live() {
            Some(true) => AppState {
                state: "connected".to_string(),
                step: String::new(),
                document: first.document,
            },
            Some(false) => first,
            None => AppState::failed(),
        }
    }

    /// Ends live mode and lets go of the apps. `true` when the keeper answered.
    pub fn done(&self) -> bool {
        self.run_args(&["done"]).is_ok()
    }

    /// The read-only tool names, or `None` when the keeper could not say.
    pub fn read_only_tools(&self) -> Option<Vec<String>> {
        let value = self.run_args(&["tools"]).ok()?;
        let tools = value.get("tools")?.as_array()?;
        Some(
            tools
                .iter()
                .filter(|tool| tool.get("read_only").and_then(Value::as_bool) == Some(true))
                .filter_map(|tool| tool.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect(),
        )
    }
}

/// How long a command may take: status 8 s, connect and wait-live their `--seconds` plus 10 s,
/// everything else 10 s.
fn timeout_for(args: &[&str]) -> Duration {
    let seconds = args
        .windows(2)
        .find(|pair| pair[0] == "--seconds")
        .and_then(|pair| pair[1].parse::<u64>().ok());
    match (args.first().copied(), seconds) {
        (Some("status"), _) => STATUS_TIMEOUT,
        (Some("connect" | "wait-live"), Some(n)) => Duration::from_secs(n) + GRACE,
        (Some("connect" | "wait-live"), None) => Duration::from_secs(30) + GRACE,
        (Some("done"), _) => DONE_TIMEOUT,
        _ => TOOLS_TIMEOUT,
    }
}

fn parse_status(value: &Value) -> Option<BTreeMap<String, AppState>> {
    serde_json::from_value(value.get("apps")?.clone()).ok()
}

/// Remembers the last status of a chat so `done` is called once per move into idle or exited,
/// not on every poll.
#[derive(Debug, Default)]
pub struct DoneTracker {
    last: Option<Status>,
}

impl DoneTracker {
    /// `true` when this status is a new move into `Idle` or `Exited` that should end live mode.
    /// A chat whose very first status is `Idle` has had no turn yet, so nothing to end.
    pub fn should_end_live(&mut self, now: Status) -> bool {
        let before = self.last.replace(now);
        if before == Some(now) {
            return false;
        }
        match now {
            Status::Exited => true,
            Status::Idle => before.is_some(),
            _ => false,
        }
    }
}

/// Called when the app quits: ends live mode. `true` when the keeper answered.
pub fn end_live_on_quit(keeper: &Keeper) -> bool {
    keeper.done()
}
