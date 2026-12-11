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

/// Writes `<dir>/settings.json`: the hook events the app needs, each running `<hook_exe> hook <Event>`
/// (the app's own binary, a native program, so no launcher script is needed), and the relay address and
/// token as the session's environment. Passed to `claude --settings`.
pub fn write_settings(dir: &Path, hook_exe: &Path, url: &str, token: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let program = shell_quote(&hook_exe.display().to_string().replace('\\', "/"));
    let mut hooks = Map::new();
    for event in HOOK_EVENTS {
        let mut group = json!({
            "hooks": [{
                "type": "command",
                "command": format!("{program} hook {event}"),
            }]
        });
        if event == "PreToolUse" {
            group["matcher"] = json!("");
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
        let command = settings["hooks"]["Stop"][0]["hooks"][0]["command"]
            .as_str()
            .expect("command");
        assert_eq!(command, "\"C:/app/architect-app.exe\" hook Stop");
    }

    #[test]
    fn shell_quote_escapes_bash_specials() {
        assert_eq!(shell_quote("C:/a b/x.exe"), "\"C:/a b/x.exe\"");
        assert_eq!(shell_quote("$HOME`x\"y\\z"), "\"\\$HOME\\`x\\\"y\\\\z\"");
    }
}
