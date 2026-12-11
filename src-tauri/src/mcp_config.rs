//! The files that shape one chat's `claude`: the MCP config (only `arch-apps`)
//! and the settings file (the app's hooks). Both live under the app's own data
//! dir; the user's Claude settings are never read for writing or changed.
//! Follows CC-Dashboard `packages/core/src/loadout.js` (MCP config, Windows
//! `cmd /c` rule) and `hooks-settings.js` (hook launcher and settings).

use serde_json::{json, Map};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The one MCP server a chat gets. Nothing else the user has configured leaks in.
pub const SERVER_NAME: &str = "arch-apps";
/// The Python module that serves the architecture apps over MCP.
const MODULE: &str = "arch_apps_mcp.server";
/// Hook events the app registers (its status and, later, approvals).
pub const HOOK_EVENTS: [&str; 4] = ["SessionStart", "PreToolUse", "Notification", "Stop"];
/// The Windows hook launcher, written into the app's data dir.
pub const LAUNCHER_NAME: &str = "archapp-hook.ps1";
/// How long Claude waits for the PreToolUse hook: longer than the app's wait for an answer.
pub const PRE_TOOL_HOOK_SECONDS: u64 = 660;
/// Programs Windows can only start through `cmd /c` (loadout.js WIN_SHIMS).
const WIN_SHIMS: [&str; 5] = ["npx", "npm", "pnpm", "yarn", "uvx"];

/// How to start a program: the command and the arguments that must come before the program's own.
/// On Windows a `.cmd`/`.bat` shim (or one of `WIN_SHIMS`) cannot be started directly, so it goes
/// through `cmd /c`, as loadout.js does.
pub fn launch_for(program: &Path, windows: bool) -> (String, Vec<String>) {
    let text = program.display().to_string();
    let ext = program
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let stem = program
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let shim = ext == "cmd" || ext == "bat" || WIN_SHIMS.contains(&stem.as_str());
    if windows && shim {
        ("cmd".to_string(), vec!["/c".to_string(), text])
    } else {
        (text, Vec::new())
    }
}

/// Writes `<dir>/mcp.json` with one server, `arch-apps`, started as `python -m arch_apps_mcp.server`.
/// The app's own variables go in with `env` (they may override the defaults).
pub fn write_mcp_config(
    dir: &Path,
    python: &Path,
    env: &[(String, String)],
) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let (command, mut args) = launch_for(python, cfg!(windows));
    args.push("-m".to_string());
    args.push(MODULE.to_string());

    let mut vars = Map::new();
    vars.insert("ARCH_APPS_HOST".to_string(), json!("app"));
    vars.insert("ARCH_APPS_KEEPALIVE_MAX".to_string(), json!("900"));
    for (key, value) in env {
        vars.insert(key.clone(), json!(value));
    }

    let config = json!({
        "mcpServers": {
            SERVER_NAME: {
                "command": command,
                "args": args,
                "env": vars,
            }
        }
    });
    let file = dir.join("mcp.json");
    fs::write(&file, serde_json::to_string_pretty(&config)? + "\n")?;
    Ok(file)
}

/// The file a hook runs, returned as the path to pass to `write_settings`. On Windows it is a
/// PowerShell launcher written into `dir` that forwards the event name and the payload to the app's
/// binary. Elsewhere the app's binary is the hook itself.
///
/// Why PowerShell and not a `.cmd`: Claude runs hook commands with Git Bash when it finds one and with
/// PowerShell when it does not. A `.cmd` needs `cmd /c`, and Git Bash rewrites that `/c` switch (so the
/// command fails under bash), while `//c` fails under PowerShell. `powershell -File` is spelled the same
/// in both shells, and cmd runs it too.
pub fn write_launcher(dir: &Path, hook_exe: &Path) -> io::Result<PathBuf> {
    if !cfg!(windows) {
        return Ok(hook_exe.to_path_buf());
    }
    fs::create_dir_all(dir)?;
    let file = dir.join(LAUNCHER_NAME);
    // A byte order mark so Windows PowerShell 5.1 reads non-ASCII paths (a Hebrew user name) correctly.
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(launcher_text(hook_exe).as_bytes());
    fs::write(&file, bytes)?;
    Ok(file)
}

/// The PowerShell launcher: runs the app's binary with `hook` and the event name it was given.
/// Standard input (the payload) and standard output (the app's answer) pass straight through.
pub fn launcher_text(hook_exe: &Path) -> String {
    let exe = hook_exe
        .display()
        .to_string()
        .replace('\\', "/")
        .replace('\'', "''");
    format!(
        "# Written by the Architect app. Claude runs this for each hook: the event name is the argument.\r\n\
         & '{exe}' hook $args[0]\r\n"
    )
}

/// The command Claude runs for one hook event. Windows: `powershell -File <launcher> <Event>`, which runs
/// the same way under Git Bash, PowerShell and cmd, and handles paths with spaces. Elsewhere: the app's
/// binary, double-quoted for `sh`, then `hook <Event>`.
pub fn hook_command(hook: &Path, event: &str, windows: bool) -> String {
    let path = hook.display().to_string().replace('\\', "/");
    if windows {
        format!(
            "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{path}\" {event}"
        )
    } else {
        format!("{} hook {event}", shell_quote(&path))
    }
}

/// Writes `<dir>/settings.json`: the hook events the app needs, each running `hook` (see `hook_command`),
/// and the relay address and token as the session's environment. Passed to `claude --settings`.
pub fn write_settings(dir: &Path, hook: &Path, url: &str, token: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let mut hooks = Map::new();
    for event in HOOK_EVENTS {
        let mut group = json!({
            "hooks": [{
                "type": "command",
                "command": hook_command(hook, event, cfg!(windows)),
            }]
        });
        if event == "PreToolUse" {
            group["matcher"] = json!("");
            group["hooks"][0]["timeout"] = json!(PRE_TOOL_HOOK_SECONDS);
        }
        hooks.insert(event.to_string(), json!([group]));
    }
    let settings = json!({
        "env": {"ARCHAPP_URL": url, "ARCHAPP_TOKEN": token},
        "hooks": hooks,
    });
    let file = dir.join("settings.json");
    fs::write(&file, serde_json::to_string_pretty(&settings)? + "\n")?;
    Ok(file)
}

/// The program part of a hook command for the shell Claude uses (Git Bash on Windows, /bin/sh
/// elsewhere): double-quoted, with the characters a double-quoted bash string would expand escaped.
fn shell_quote(path: &str) -> String {
    let mut out = String::from("\"");
    for ch in path.chars() {
        if matches!(ch, '"' | '$' | '`' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn read_json(file: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(file).expect("read config")).expect("json")
    }

    #[test]
    fn config_has_only_arch_apps() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = write_mcp_config(dir.path(), Path::new("python"), &[]).expect("write");
        let config = read_json(&file);
        let servers = config["mcpServers"].as_object().expect("servers");
        assert_eq!(servers.keys().collect::<Vec<_>>(), vec!["arch-apps"]);
        let server = &servers["arch-apps"];
        assert_eq!(server["command"], "python");
        assert_eq!(server["args"], json!(["-m", "arch_apps_mcp.server"]));
    }

    #[test]
    fn config_sets_app_env() {
        let dir = tempfile::tempdir().expect("temp dir");
        let extra = vec![("PYTHONIOENCODING".to_string(), "utf-8".to_string())];
        let file = write_mcp_config(dir.path(), Path::new("python"), &extra).expect("write");
        let env = &read_json(&file)["mcpServers"]["arch-apps"]["env"];
        assert_eq!(env["ARCH_APPS_HOST"], "app");
        assert_eq!(env["ARCH_APPS_KEEPALIVE_MAX"], "900");
        assert_eq!(env["PYTHONIOENCODING"], "utf-8");
    }

    #[test]
    fn windows_cmd_shims_use_cmd_c() {
        assert_eq!(
            launch_for(Path::new("C:/tools/uvx.cmd"), true),
            (
                "cmd".to_string(),
                vec!["/c".to_string(), "C:/tools/uvx.cmd".to_string()]
            )
        );
        assert_eq!(
            launch_for(Path::new("C:/tools/npx"), true).0,
            "cmd",
            "a bare npx name is a shim too"
        );
        assert_eq!(
            launch_for(Path::new("C:/py/python.exe"), true),
            ("C:/py/python.exe".to_string(), Vec::new())
        );
        assert_eq!(
            launch_for(Path::new("C:/tools/uvx.cmd"), false),
            ("C:/tools/uvx.cmd".to_string(), Vec::new()),
            "only Windows needs cmd /c"
        );
    }

    #[test]
    fn settings_never_written_to_user_dirs() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = write_settings(
            dir.path(),
            Path::new("C:/app/architect-app.exe"),
            "http://127.0.0.1:1/hook",
            "t",
        )
        .expect("write");
        assert!(
            file.starts_with(dir.path()),
            "settings land only in the given data dir"
        );
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from);
        if let Some(home) = home {
            assert!(!file.starts_with(home.join(".claude")));
        }
    }

    #[test]
    fn settings_registers_four_hooks() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = write_settings(
            dir.path(),
            Path::new("C:/app/architect-app.exe"),
            "http://127.0.0.1:1/hook",
            "tok",
        )
        .expect("write");
        let settings = read_json(&file);
        let mut keys: Vec<&str> = settings["hooks"]
            .as_object()
            .expect("hooks")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec!["Notification", "PreToolUse", "SessionStart", "Stop"]
        );
        assert_eq!(settings["env"]["ARCHAPP_URL"], "http://127.0.0.1:1/hook");
        assert_eq!(settings["env"]["ARCHAPP_TOKEN"], "tok");
        assert_eq!(settings["hooks"]["PreToolUse"][0]["matcher"], "");
        assert_eq!(
            settings["hooks"]["PreToolUse"][0]["hooks"][0]["timeout"], PRE_TOOL_HOOK_SECONDS,
            "Claude waits as long as the app does for an answer"
        );
        assert!(settings["hooks"]["Stop"][0]["hooks"][0]
            .get("timeout")
            .is_none());
        let command = settings["hooks"]["Stop"][0]["hooks"][0]["command"]
            .as_str()
            .expect("command");
        if cfg!(windows) {
            assert_eq!(
                command,
                "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"C:/app/architect-app.exe\" Stop",
                "Windows hooks go through the PowerShell launcher form"
            );
        } else {
            assert_eq!(command, "\"C:/app/architect-app.exe\" hook Stop");
        }
    }

    #[test]
    fn hook_command_windows_form_is_one_spelling_for_every_shell() {
        let command = hook_command(
            Path::new("C:/Users/Sean Regev/AppData/Roaming/architect-app/archapp-hook.ps1"),
            "PreToolUse",
            true,
        );
        assert_eq!(
            command,
            "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"C:/Users/Sean Regev/AppData/Roaming/architect-app/archapp-hook.ps1\" PreToolUse"
        );
        assert!(
            !command.contains("cmd"),
            "no cmd /c: Git Bash rewrites its /c switch"
        );
    }

    #[test]
    fn hook_command_posix_form_quotes_the_program() {
        assert_eq!(
            hook_command(Path::new("/opt/My App/architect-app"), "Stop", false),
            "\"/opt/My App/architect-app\" hook Stop"
        );
    }

    #[test]
    fn launcher_forwards_event_and_payload_with_quotes_escaped() {
        let text = launcher_text(Path::new("C:/Users/Sean's Dir/architect-app.exe"));
        assert!(text.contains("& 'C:/Users/Sean''s Dir/architect-app.exe' hook $args[0]"));
        assert!(text.starts_with("# Written by the Architect app."));
    }

    #[test]
    fn write_launcher_writes_a_bom_file_on_windows_only() {
        let dir = tempfile::tempdir().expect("temp dir");
        let exe = Path::new("C:/app/architect-app.exe");
        let file = write_launcher(dir.path(), exe).expect("write");
        if cfg!(windows) {
            assert_eq!(file, dir.path().join(LAUNCHER_NAME));
            let bytes = fs::read(&file).expect("read launcher");
            assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF], "byte order mark first");
            assert!(String::from_utf8_lossy(&bytes[3..]).contains("hook $args[0]"));
        } else {
            assert_eq!(file, exe, "elsewhere the app's binary is the hook");
            assert!(!dir.path().join(LAUNCHER_NAME).exists());
        }
    }

    #[test]
    fn shell_quote_escapes_bash_specials() {
        assert_eq!(shell_quote("C:/a b/x.exe"), "\"C:/a b/x.exe\"");
        assert_eq!(shell_quote("$HOME`x\"y\\z"), "\"\\$HOME\\`x\\\"y\\\\z\"");
    }
}
