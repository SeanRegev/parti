//! Finds the user's own `claude` program, and the PATH its process gets.
//!
//! A Mac app opened from Finder gets only `/usr/bin:/bin:/usr/sbin:/sbin` as its PATH, so
//! `claude` (and the `node` an older install needs) is not on it. The search therefore also
//! looks in the folders where Claude's installers put it: `~/.local/bin` (Anthropic's native
//! installer, the one Parti's own setup runs), `~/.claude/local` (the older local install),
//! Homebrew's and npm's folders, and the node managers' folders (nvm, Volta, Bun).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The program's file name on this system.
fn program_name() -> &'static str {
    if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    }
}

/// Folders where Claude's installers put `claude`, in the order they are searched.
pub fn known_dirs(home: Option<&Path>, windows: bool) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = home {
        dirs.push(home.join(".local").join("bin"));
        if !windows {
            dirs.push(home.join(".claude").join("local"));
            dirs.push(home.join(".npm-global").join("bin"));
            dirs.push(home.join(".volta").join("bin"));
            dirs.push(home.join(".bun").join("bin"));
            dirs.extend(nvm_dirs(home));
        }
    }
    if !windows {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
    }
    dirs
}

/// The `bin` folder of each node version nvm installed, newest first.
fn nvm_dirs(home: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(home.join(".nvm").join("versions").join("node")) else {
        return Vec::new();
    };
    let mut versions: Vec<(Vec<u64>, PathBuf)> = entries
        .filter_map(Result::ok)
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let numbers = name
                .trim_start_matches('v')
                .split('.')
                .map(|part| part.parse().unwrap_or(0))
                .collect();
            (numbers, entry.path().join("bin"))
        })
        .collect();
    versions.sort_by(|a, b| b.0.cmp(&a.0));
    versions.into_iter().map(|(_, dir)| dir).collect()
}

/// The folders every Mac or Linux shell has; a Mac app opened from Finder gets only these.
const SYSTEM_DIRS: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

/// Finds `claude`: the `ARCHAPP_CLAUDE` override first (used by tests), then the
/// PATH, then the folders in `known_dirs`.
pub fn find_claude() -> Option<PathBuf> {
    find_claude_with(&|name| std::env::var(name).ok())
}

/// Same search with the environment supplied by the caller, so tests never
/// change real environment variables.
pub fn find_claude_with(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let name = program_name();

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

    let home = env("HOME")
        .or_else(|| env("USERPROFILE"))
        .map(PathBuf::from);
    known_dirs(home.as_deref(), cfg!(windows))
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// The PATH for the `claude` process: the folder `claude` is in, then the app's own PATH,
/// then the installers' folders and (Mac and Linux) the system folders, each once. So a
/// `claude` that needs `node`, and the programs Claude itself runs, are found even when the
/// app was opened from Finder.
pub fn child_path(
    claude: &Path,
    path_var: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
    windows: bool,
) -> OsString {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(parent) = claude.parent().filter(|p| !p.as_os_str().is_empty()) {
        dirs.push(parent.to_path_buf());
    }
    if let Some(var) = path_var {
        dirs.extend(std::env::split_paths(var));
    }
    dirs.extend(known_dirs(home, windows));
    if !windows {
        dirs.extend(SYSTEM_DIRS.iter().map(PathBuf::from));
    }
    let mut unique: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        if !dir.as_os_str().is_empty() && !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    // A folder name that cannot be joined: keep the app's own PATH rather than none.
    std::env::join_paths(unique)
        .unwrap_or_else(|_| path_var.map(OsString::from).unwrap_or_default())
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

    #[test]
    fn finds_claude_where_the_installer_puts_it() {
        // Parti's setup runs Anthropic's installer, which puts claude in ~/.local/bin. A Mac app
        // opened from Finder does not have that folder on its PATH.
        let home = tempfile::tempdir().expect("temp dir");
        let bin = home.path().join(".local").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(program_name()), b"").unwrap();
        let env = lookup(&[
            ("PATH", "/usr/bin:/bin:/usr/sbin:/sbin".to_string()),
            ("HOME", home.path().display().to_string()),
        ]);
        assert_eq!(find_claude_with(&env), Some(bin.join(program_name())));
    }

    #[test]
    fn known_dirs_cover_every_installer() {
        let home = Path::new("/Users/dana");
        let mac = known_dirs(Some(home), false);
        assert_eq!(mac[0], home.join(".local").join("bin"));
        assert!(mac.contains(&home.join(".claude").join("local")));
        assert!(mac.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(mac.contains(&PathBuf::from("/usr/local/bin")));
        let windows = known_dirs(Some(home), true);
        assert_eq!(windows, vec![home.join(".local").join("bin")]);
        assert!(known_dirs(None, true).is_empty());
    }

    #[test]
    fn child_path_adds_claude_folder_and_installer_folders_once() {
        let home = Path::new("/Users/dana");
        let claude = home.join(".local").join("bin").join("claude");
        let finder_path = std::ffi::OsString::from("/usr/bin:/bin:/usr/sbin:/sbin");
        let joined = child_path(&claude, Some(&finder_path), Some(home), false);
        let dirs: Vec<PathBuf> = std::env::split_paths(&joined).collect();
        assert_eq!(dirs[0], home.join(".local").join("bin"));
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(dirs.contains(&PathBuf::from("/usr/bin")));
        let mut sorted = dirs.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), dirs.len(), "each folder once: {dirs:?}");
        // A bare program name adds no folder of its own; Windows gets no Mac folders.
        let bare = child_path(Path::new("claude"), None, None, true);
        assert!(bare.is_empty());
    }

    #[test]
    fn child_path_keeps_the_app_path_when_a_folder_cannot_be_joined() {
        // A folder name with the PATH separator in it cannot be joined: keep the app's own PATH
        // rather than give claude none.
        let (claude, original) = if cfg!(windows) {
            (
                PathBuf::from("C:\\odd\"name\\claude.exe"),
                std::ffi::OsString::from("C:\\Windows;C:\\Tools"),
            )
        } else {
            (
                PathBuf::from("/odd:name/claude"),
                std::ffi::OsString::from("/usr/bin:/bin"),
            )
        };
        let joined = child_path(&claude, Some(&original), None, cfg!(windows));
        assert_eq!(joined, original);
    }

    #[test]
    fn mac_search_covers_nvm_volta_and_bun() {
        let home = tempfile::tempdir().unwrap();
        for version in ["v18.20.0", "v22.3.0"] {
            std::fs::create_dir_all(
                home.path()
                    .join(".nvm/versions/node")
                    .join(version)
                    .join("bin"),
            )
            .unwrap();
        }
        let dirs = known_dirs(Some(home.path()), false);
        assert!(dirs.contains(&home.path().join(".volta").join("bin")));
        assert!(dirs.contains(&home.path().join(".bun").join("bin")));
        let nvm: Vec<&PathBuf> = dirs
            .iter()
            .filter(|d| d.to_string_lossy().contains(".nvm"))
            .collect();
        // The newest node first.
        assert_eq!(nvm.len(), 2);
        assert!(nvm[0].to_string_lossy().contains("v22.3.0"));
    }
}
