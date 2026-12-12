//! The Python that ships inside the app (python-build-standalone plus the bridges package), so
//! users install nothing. Layout under the app's resources: `python/windows/`, `python/mac-arm64/`,
//! `python/mac-x64/` (the Mac app is universal, so both are inside and the running slice picks).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The operating systems the bundle has a Python for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Windows,
    Mac,
    Other,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Other
        }
    }
}

/// Where the bundled Python's program sits inside `resource_dir` for this system and processor.
pub fn bundled_python_path(resource_dir: &Path, os: Os, arch: &str) -> PathBuf {
    let base = resource_dir.join("python");
    match os {
        Os::Windows => base.join("windows").join("python.exe"),
        Os::Mac => {
            let variant = if arch == "aarch64" {
                "mac-arm64"
            } else {
                "mac-x64"
            };
            base.join(variant).join("bin").join("python3")
        }
        Os::Other => base.join("linux").join("bin").join("python3"),
    }
}

/// The plain name to fall back to when nothing is bundled (dev runs, tests).
pub fn path_python(os: Os) -> PathBuf {
    PathBuf::from(if os == Os::Windows {
        "python"
    } else {
        "python3"
    })
}

/// Picks the Python: `override_python` (ARCHAPP_PYTHON), else the bundled one if the file exists,
/// else `python` / `python3` from the PATH.
pub fn resolve_python(
    override_python: Option<OsString>,
    resource_dir: Option<&Path>,
    os: Os,
    arch: &str,
) -> PathBuf {
    if let Some(p) = override_python.filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(dir) = resource_dir {
        let bundled = bundled_python_path(dir, os, arch);
        if bundled.is_file() {
            return bundled;
        }
    }
    path_python(os)
}

/// Where the app's resources live, from where the running program sits: next to the program on
/// Windows, in `Contents/Resources` inside a Mac app.
pub fn resource_dir_for(exe: &Path, os: Os) -> Option<PathBuf> {
    let dir = exe.parent()?;
    match os {
        Os::Mac => dir.parent().map(|contents| contents.join("Resources")),
        _ => Some(dir.to_path_buf()),
    }
}

/// The Python the app runs (the chat's tools and the keeper): `ARCHAPP_PYTHON`, else the bundled
/// one, else `python` / `python3` from the PATH.
pub fn bundled_python() -> PathBuf {
    let os = Os::current();
    let resources = std::env::current_exe()
        .ok()
        .and_then(|exe| resource_dir_for(&exe, os));
    resolve_python(
        std::env::var_os("ARCHAPP_PYTHON"),
        resources.as_deref(),
        os,
        std::env::consts::ARCH,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_python_path_per_os() {
        let r = Path::new("res");
        assert_eq!(
            bundled_python_path(r, Os::Windows, "x86_64"),
            r.join("python").join("windows").join("python.exe")
        );
        assert_eq!(
            bundled_python_path(r, Os::Mac, "aarch64"),
            r.join("python")
                .join("mac-arm64")
                .join("bin")
                .join("python3")
        );
        assert_eq!(
            bundled_python_path(r, Os::Mac, "x86_64"),
            r.join("python").join("mac-x64").join("bin").join("python3")
        );
        assert!(bundled_python_path(r, Os::Other, "x86_64").ends_with("python3"));
    }

    #[test]
    fn override_wins_then_bundled_then_path() {
        let dir = tempfile::tempdir().unwrap();
        let bundled = bundled_python_path(dir.path(), Os::Windows, "x86_64");
        // Nothing bundled yet: the PATH name.
        assert_eq!(
            resolve_python(None, Some(dir.path()), Os::Windows, "x86_64"),
            PathBuf::from("python")
        );
        assert_eq!(
            resolve_python(None, None, Os::Mac, "aarch64"),
            PathBuf::from("python3")
        );
        std::fs::create_dir_all(bundled.parent().unwrap()).unwrap();
        std::fs::write(&bundled, b"").unwrap();
        assert_eq!(
            resolve_python(None, Some(dir.path()), Os::Windows, "x86_64"),
            bundled
        );
        // An empty override is ignored; a real one wins.
        assert_eq!(
            resolve_python(Some("".into()), Some(dir.path()), Os::Windows, "x86_64"),
            bundled
        );
        assert_eq!(
            resolve_python(
                Some("C:/my/py.exe".into()),
                Some(dir.path()),
                Os::Windows,
                "x86_64"
            ),
            PathBuf::from("C:/my/py.exe")
        );
    }

    #[test]
    fn resource_dir_per_os() {
        assert_eq!(
            resource_dir_for(
                Path::new("/Applications/Parti.app/Contents/MacOS/parti"),
                Os::Mac
            ),
            Some(PathBuf::from("/Applications/Parti.app/Contents/Resources"))
        );
        assert_eq!(
            resource_dir_for(Path::new("C:/Parti/parti.exe"), Os::Windows),
            Some(PathBuf::from("C:/Parti"))
        );
        assert_eq!(resource_dir_for(Path::new("parti"), Os::Mac), None);
    }

    #[test]
    fn current_os_and_default_resolve() {
        assert_ne!(Os::current(), Os::Other);
        // With no override and nothing bundled next to the test program, it is the PATH name.
        let p = resolve_python(None, None, Os::current(), std::env::consts::ARCH);
        assert_eq!(p, path_python(Os::current()));
        let _ = bundled_python();
    }
}
