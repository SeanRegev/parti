//! Finds the user's own `claude` program.

use std::path::PathBuf;

/// Finds `claude`: the `ARCHAPP_CLAUDE` override first (used by tests), then the
/// PATH, then the standard install folder `~/.local/bin`.
pub fn find_claude() -> Option<PathBuf> {
    find_claude_with(&|name| std::env::var(name).ok())
}

/// Same search with the environment supplied by the caller, so tests never
/// change real environment variables.
pub fn find_claude_with(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    };

    if let Some(path) = env("ARCHAPP_CLAUDE").filter(|p| !p.trim().is_empty()) {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }

    if let Some(path_var) = env("PATH") {
        let found = std::env::split_paths(&path_var)
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file());
        if found.is_some() {
            return found;
        }
    }

    let home = env("HOME").or_else(|| env("USERPROFILE"))?;
    let candidate = PathBuf::from(home).join(".local").join("bin").join(name);
    candidate.is_file().then_some(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(pairs: &[(&str, String)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn env_override_wins() {
        let this_file = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml").to_string();
        let env = lookup(&[
            ("ARCHAPP_CLAUDE", this_file.clone()),
            ("PATH", std::env::temp_dir().display().to_string()),
        ]);
        assert_eq!(find_claude_with(&env), Some(PathBuf::from(this_file)));
    }

    #[test]
    fn none_when_missing() {
        let empty = std::env::temp_dir().join("archapp-no-claude-here");
        let env = lookup(&[
            ("PATH", empty.display().to_string()),
            ("HOME", empty.display().to_string()),
            ("USERPROFILE", empty.display().to_string()),
        ]);
        assert_eq!(find_claude_with(&env), None);
    }

    #[test]
    fn finds_claude_on_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let name = if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        };
        std::fs::write(dir.path().join(name), b"").expect("write stand-in");
        let env = lookup(&[("PATH", dir.path().display().to_string())]);
        assert_eq!(find_claude_with(&env), Some(dir.path().join(name)));
    }
}
