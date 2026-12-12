//! First-run setup without a terminal: install Claude, sign in, ready. The Mac permissions are
//! not a step: they are offered, never required, in the apps panel (`mac_permissions`).
//! Every outside command goes through `Runner`, so tests never install, sign in or open
//! System Settings for real. `ARCHAPP_CLAUDE` still points the app at a stand-in `claude`.
//!
//! Choices (Step 0 left them open): install with Anthropic's official native installer, hidden
//! window (Windows: PowerShell `irm https://claude.ai/install.ps1 | iex`; Mac/Linux:
//! `curl -fsSL https://claude.ai/install.sh | bash`); sign in with `claude auth login` (only the
//! browser shows); the signed-in check is `claude auth status`. All of them run without
//! `ANTHROPIC_API_KEY` and `CLAUDECODE`, because a key there overrides the claude.ai sign-in.

use crate::claude::locate::child_path;
use crate::claude::locate::find_claude;
use crate::claude::session::STRIPPED_ENV;
use serde::Serialize;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Where the first-run setup stands. The screen shows the card for this step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupStep {
    InstallClaude,
    SignIn,
    Ready,
}

/// A failure, as one plain line (Hebrew) the person can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupError {
    InstallFailed,
    SignInFailed,
    NotOnMac,
    UnknownPermission,
    CouldNotOpen,
}

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SetupError::InstallFailed => "ההתקנה לא הצליחה. בדקו את החיבור לאינטרנט ונסו שוב.",
            SetupError::SignInFailed => "ההתחברות לא הושלמה. אפשר לנסות שוב.",
            SetupError::NotOnMac => "ההגדרה הזאת נדרשת רק במחשב Mac.",
            SetupError::UnknownPermission => "ההרשאה הזאת לא מוכרת.",
            SetupError::CouldNotOpen => "לא הצלחנו לפתוח את ההגדרות. פתחו אותן ידנית.",
        })
    }
}

impl std::error::Error for SetupError {}

/// What a finished outside command left behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResult {
    pub success: bool,
    pub stdout: String,
}

/// Runs one outside program with no visible window. `None` means it could not start.
pub trait Runner {
    fn run(&self, program: &str, args: &[&str]) -> Option<RunResult>;
    /// Like `run`, but gives up (and ends the program) after `limit`. Tests' runners answer at once.
    fn run_for(&self, program: &str, args: &[&str], _limit: Duration) -> Option<RunResult> {
        self.run(program, args)
    }
}

/// How long the sign-in may wait for the person in the browser.
pub const SIGN_IN_LIMIT: Duration = Duration::from_secs(10 * 60);

/// The real runner: hidden window, no API key in the environment, nothing on stdin.
pub struct SystemRunner;

impl SystemRunner {
    fn command(program: &str, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        for name in STRIPPED_ENV {
            command.env_remove(name);
        }
        // A Mac app opened from Finder has almost no PATH: give the program the full one.
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from);
        command.env(
            "PATH",
            child_path(
                Path::new(program),
                std::env::var_os("PATH").as_deref(),
                home.as_deref(),
                cfg!(windows),
            ),
        );
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        command
    }
}

impl Runner for SystemRunner {
    fn run(&self, program: &str, args: &[&str]) -> Option<RunResult> {
        let output = Self::command(program, args).output().ok()?;
        Some(RunResult {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        })
    }

    fn run_for(&self, program: &str, args: &[&str], limit: Duration) -> Option<RunResult> {
        let mut child = Self::command(program, args)
            .stdout(Stdio::null())
            .spawn()
            .ok()?;
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().ok()? {
                return Some(RunResult {
                    success: status.success(),
                    stdout: String::new(),
                });
            }
            if started.elapsed() >= limit {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// What the setup looks at. The real one reads the machine; tests supply their own.
pub trait SetupEnv {
    fn claude(&self) -> Option<PathBuf>;
    fn signed_in(&self, claude: &Path) -> bool;
}

/// The real machine, with outside commands going through `runner`.
pub struct RealEnv<'a> {
    pub runner: &'a dyn Runner,
}

impl SetupEnv for RealEnv<'_> {
    fn claude(&self) -> Option<PathBuf> {
        find_claude()
    }
    fn signed_in(&self, claude: &Path) -> bool {
        signed_in_with(self.runner, claude)
    }
}

/// Asks `claude auth status`. Its JSON `loggedIn` decides; without readable JSON the exit
/// code does.
pub fn signed_in_with(runner: &dyn Runner, claude: &Path) -> bool {
    let program = claude.display().to_string();
    match runner.run(&program, &["auth", "status"]) {
        None => false,
        Some(result) => match serde_json::from_str::<serde_json::Value>(result.stdout.trim()) {
            Ok(value) => value
                .get("loggedIn")
                .and_then(|v| v.as_bool())
                .unwrap_or(result.success),
            Err(_) => result.success,
        },
    }
}

/// The step the person is on: install Claude, then sign in, then ready. Nothing else blocks.
pub fn setup_step(env: &dyn SetupEnv) -> SetupStep {
    let Some(claude) = env.claude() else {
        return SetupStep::InstallClaude;
    };
    if !env.signed_in(&claude) {
        return SetupStep::SignIn;
    }
    SetupStep::Ready
}

/// The step the person is on, on this machine.
pub fn setup_state() -> SetupStep {
    setup_step(&RealEnv {
        runner: &SystemRunner,
    })
}

/// Installs Claude with the official installer. `windows` picks the installer.
pub fn install_claude_with(
    runner: &dyn Runner,
    windows: bool,
    found_after: &dyn Fn() -> bool,
) -> Result<(), SetupError> {
    let result = if windows {
        runner.run(
            "powershell",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                "irm https://claude.ai/install.ps1 | iex",
            ],
        )
    } else {
        runner.run(
            "bash",
            &["-c", "curl -fsSL https://claude.ai/install.sh | bash"],
        )
    };
    match result {
        Some(r) if r.success && found_after() => Ok(()),
        _ => Err(SetupError::InstallFailed),
    }
}

/// Installs Claude on this machine, no window.
pub fn install_claude() -> Result<(), SetupError> {
    install_claude_with(&SystemRunner, cfg!(windows), &|| find_claude().is_some())
}

/// Starts the sign-in: only the browser shows. Returns when the person has finished.
pub fn sign_in_with(runner: &dyn Runner, claude: &Path) -> Result<(), SetupError> {
    let program = claude.display().to_string();
    match runner.run_for(&program, &["auth", "login"], SIGN_IN_LIMIT) {
        Some(r) if r.success => Ok(()),
        _ => Err(SetupError::SignInFailed),
    }
}

/// Starts the sign-in on this machine.
pub fn sign_in() -> Result<(), SetupError> {
    let claude = find_claude().ok_or(SetupError::SignInFailed)?;
    sign_in_with(&SystemRunner, &claude)
}

/// One Mac permission, as one line in the apps panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MacPermission {
    pub id: &'static str,
    pub title: &'static str,
    pub why: &'static str,
    /// The exact System Settings pane.
    pub url: &'static str,
}

pub const AUTOMATION_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation";
pub const SCREEN_RECORDING_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// The id of the Automation permission (the Adobe apps).
pub const AUTOMATION: &str = "automation";
/// The id of the Screen Recording permission (pictures from AutoCAD).
pub const SCREEN_RECORDING: &str = "screen-recording";

/// Every Mac permission Parti can use: Screen Recording for AutoCAD pictures, Automation for the
/// Adobe apps.
pub fn all_mac_permissions() -> Vec<MacPermission> {
    vec![
        MacPermission {
            id: SCREEN_RECORDING,
            title: "צילום מסך",
            why: "לתמונות מ-AutoCAD",
            url: SCREEN_RECORDING_URL,
        },
        MacPermission {
            id: AUTOMATION,
            title: "שליטה בתוכנות",
            why: "לעבודה ב-Illustrator, InDesign ו-Photoshop",
            url: AUTOMATION_URL,
        },
    ]
}

/// The permissions to offer: on a Mac all of them, elsewhere none.
pub fn mac_permissions_for(mac: bool) -> Vec<MacPermission> {
    if mac {
        all_mac_permissions()
    } else {
        Vec::new()
    }
}

/// The permissions to offer on this machine.
pub fn mac_permissions() -> Vec<MacPermission> {
    mac_permissions_for(cfg!(target_os = "macos"))
}

/// Opens the System Settings pane of one permission. Only on a Mac.
pub fn open_setting_with(runner: &dyn Runner, mac: bool, id: &str) -> Result<(), SetupError> {
    if !mac {
        return Err(SetupError::NotOnMac);
    }
    let permission = all_mac_permissions()
        .into_iter()
        .find(|c| c.id == id)
        .ok_or(SetupError::UnknownPermission)?;
    match runner.run("open", &[permission.url]) {
        Some(r) if r.success => Ok(()),
        _ => Err(SetupError::CouldNotOpen),
    }
}

/// Opens the pane on this machine.
pub fn open_setting(id: &str) -> Result<(), SetupError> {
    open_setting_with(&SystemRunner, cfg!(target_os = "macos"), id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct FakeEnv {
        claude: Option<PathBuf>,
        signed_in: bool,
    }

    impl SetupEnv for FakeEnv {
        fn claude(&self) -> Option<PathBuf> {
            self.claude.clone()
        }
        fn signed_in(&self, _claude: &Path) -> bool {
            self.signed_in
        }
    }

    fn env(claude: bool, signed_in: bool) -> FakeEnv {
        FakeEnv {
            claude: claude.then(|| PathBuf::from("claude")),
            signed_in,
        }
    }

    /// Records what was run and answers with a fixed result.
    struct FakeRunner {
        answer: Option<RunResult>,
        calls: RefCell<Vec<(String, Vec<String>)>>,
    }

    impl FakeRunner {
        fn new(success: bool, stdout: &str) -> Self {
            FakeRunner {
                answer: Some(RunResult {
                    success,
                    stdout: stdout.to_string(),
                }),
                calls: RefCell::new(Vec::new()),
            }
        }
        fn cannot_start() -> Self {
            FakeRunner {
                answer: None,
                calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl Runner for FakeRunner {
        fn run(&self, program: &str, args: &[&str]) -> Option<RunResult> {
            self.calls.borrow_mut().push((
                program.to_string(),
                args.iter().map(|a| a.to_string()).collect(),
            ));
            self.answer.clone()
        }
    }

    #[test]
    fn setup_reports_missing_claude() {
        assert_eq!(setup_step(&env(false, false)), SetupStep::InstallClaude);
    }

    #[test]
    fn setup_reports_signed_out() {
        assert_eq!(setup_step(&env(true, false)), SetupStep::SignIn);
    }

    #[test]
    fn ready_when_installed_and_signed_in() {
        // Installed and signed in is ready, on a Mac too: permissions never block the chat.
        assert_eq!(setup_step(&env(true, true)), SetupStep::Ready);
        let steps = serde_json::to_string(&[
            SetupStep::InstallClaude,
            SetupStep::SignIn,
            SetupStep::Ready,
        ])
        .unwrap();
        assert_eq!(steps, r#"["install_claude","sign_in","ready"]"#);
    }

    #[test]
    fn install_failure_is_one_plain_line() {
        let runner = FakeRunner::new(false, "");
        let error = install_claude_with(&runner, true, &|| false).unwrap_err();
        let text = error.to_string();
        assert!(!text.contains('\n') && !text.is_empty());
        for word in ["CLI", "terminal", "API", "token", "exit", "error"] {
            assert!(!text.contains(word), "{word} in {text}");
        }
        // Exit 0 but nothing installed is also a failure.
        assert_eq!(
            install_claude_with(&FakeRunner::new(true, ""), false, &|| false),
            Err(SetupError::InstallFailed)
        );
        assert_eq!(
            install_claude_with(&FakeRunner::cannot_start(), false, &|| true),
            Err(SetupError::InstallFailed)
        );
    }

    #[test]
    fn install_uses_the_official_installer_per_system() {
        let win = FakeRunner::new(true, "");
        install_claude_with(&win, true, &|| true).unwrap();
        let calls = win.calls.borrow();
        assert_eq!(calls[0].0, "powershell");
        assert!(calls[0]
            .1
            .iter()
            .any(|a| a.contains("claude.ai/install.ps1")));
        let unix = FakeRunner::new(true, "");
        install_claude_with(&unix, false, &|| true).unwrap();
        assert!(unix.calls.borrow()[0].1[1].contains("claude.ai/install.sh"));
    }

    #[test]
    fn signed_in_reads_the_status_json_then_the_exit_code() {
        let claude = Path::new("claude");
        assert!(signed_in_with(
            &FakeRunner::new(true, r#"{"loggedIn":true}"#),
            claude
        ));
        assert!(!signed_in_with(
            &FakeRunner::new(true, r#"{"loggedIn":false}"#),
            claude
        ));
        assert!(signed_in_with(&FakeRunner::new(true, "Logged in"), claude));
        assert!(!signed_in_with(
            &FakeRunner::new(false, "Not logged in"),
            claude
        ));
        assert!(signed_in_with(&FakeRunner::new(true, "{}"), claude));
        assert!(!signed_in_with(&FakeRunner::cannot_start(), claude));
        let runner = FakeRunner::new(true, "{}");
        signed_in_with(&runner, claude);
        assert_eq!(runner.calls.borrow()[0].1, vec!["auth", "status"]);
    }

    #[test]
    fn sign_in_runs_login_and_reports_failure_plainly() {
        let runner = FakeRunner::new(true, "");
        sign_in_with(&runner, Path::new("claude")).unwrap();
        assert_eq!(runner.calls.borrow()[0].1, vec!["auth", "login"]);
        let failed = sign_in_with(&FakeRunner::new(false, ""), Path::new("claude")).unwrap_err();
        assert!(!failed.to_string().contains('\n'));
        assert!(sign_in_with(&FakeRunner::cannot_start(), Path::new("claude")).is_err());
    }

    #[test]
    fn mac_permissions_are_two_lines_and_only_on_mac() {
        let lines = mac_permissions_for(true);
        let ids: Vec<&str> = lines.iter().map(|l| l.id).collect();
        assert_eq!(ids, vec![SCREEN_RECORDING, AUTOMATION]);
        assert_eq!(lines[0].url, SCREEN_RECORDING_URL);
        assert_eq!(lines[1].url, AUTOMATION_URL);
        assert!(lines
            .iter()
            .all(|l| !l.title.is_empty() && !l.why.is_empty()));
        assert!(mac_permissions_for(false).is_empty());
        assert_eq!(
            mac_permissions().is_empty(),
            !cfg!(target_os = "macos"),
            "offered on a Mac only"
        );
    }

    #[test]
    fn open_setting_opens_the_exact_pane_and_only_on_mac() {
        let runner = FakeRunner::new(true, "");
        open_setting_with(&runner, true, "screen-recording").unwrap();
        assert_eq!(
            *runner.calls.borrow(),
            vec![("open".to_string(), vec![SCREEN_RECORDING_URL.to_string()])]
        );
        let none = FakeRunner::new(true, "");
        assert_eq!(
            open_setting_with(&none, false, "screen-recording"),
            Err(SetupError::NotOnMac)
        );
        assert!(none.calls.borrow().is_empty());
        assert_eq!(
            open_setting_with(&none, true, "nope"),
            Err(SetupError::UnknownPermission)
        );
        assert_eq!(
            open_setting_with(&FakeRunner::new(false, ""), true, "screen-recording"),
            Err(SetupError::CouldNotOpen)
        );
        let adobe = FakeRunner::new(true, "");
        open_setting_with(&adobe, true, AUTOMATION).unwrap();
        assert_eq!(adobe.calls.borrow()[0].1, vec![AUTOMATION_URL.to_string()]);
        assert!(open_setting("nope").is_err());
    }

    #[test]
    fn real_env_uses_the_runner() {
        let runner = FakeRunner::new(true, r#"{"loggedIn":true}"#);
        let real = RealEnv { runner: &runner };
        assert!(real.signed_in(Path::new("claude")));
        let _ = real.claude();
    }

    #[test]
    fn sign_in_gives_up_after_the_limit() {
        let (program, args): (&str, &[&str]) = if cfg!(windows) {
            ("ping", &["-n", "30", "127.0.0.1"])
        } else {
            ("sh", &["-c", "sleep 30"])
        };
        let began = Instant::now();
        let result = SystemRunner.run_for(program, args, Duration::from_millis(200));
        assert!(result.is_none());
        assert!(began.elapsed() < Duration::from_secs(10));
        // A program that finishes in time answers normally.
        let (program, args): (&str, &[&str]) = if cfg!(windows) {
            ("cmd", &["/C", "exit 0"])
        } else {
            ("sh", &["-c", "exit 0"])
        };
        let done = SystemRunner.run_for(program, args, Duration::from_secs(20));
        assert!(done.is_some_and(|r| r.success));
        assert!(SystemRunner
            .run_for("archapp-no-such-program", &[], Duration::from_secs(1))
            .is_none());
    }

    #[test]
    fn system_runner_runs_a_program_and_reports_a_missing_one() {
        let (program, args): (&str, &[&str]) = if cfg!(windows) {
            ("cmd", &["/C", "echo hi"])
        } else {
            ("sh", &["-c", "echo hi"])
        };
        let result = SystemRunner.run(program, args).expect("starts");
        assert!(result.success && result.stdout.contains("hi"));
        assert!(SystemRunner.run("archapp-no-such-program", &[]).is_none());
    }
}
