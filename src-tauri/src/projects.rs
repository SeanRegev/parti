//! Projects: one chat per project folder, plus the free chat ("שיחה חופשית"), which is always
//! first, always there and cannot be removed; it works in `Documents/Parti`. Saved as JSON in the app's data folder, written
//! atomically (temp file, then rename). Removing a project never touches the folder itself.

use crate::claude::events::ChatEvent;
use crate::claude::session::Outcome;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// One project: a folder and the one chat that belongs to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    pub folder: PathBuf,
    pub session_id: Uuid,
    /// `true` once the chat has had its first message, so the next start resumes it
    /// (`--resume <session_id>`) instead of starting a new one.
    #[serde(default)]
    pub started: bool,
    /// `true` for the free chat: always on the list, first, and never removed.
    #[serde(default)]
    pub free: bool,
}

/// The free chat's name on the list.
pub const FREE_CHAT_NAME: &str = "שיחה חופשית";

/// The free chat's folder: `Parti` in the person's Documents folder.
pub fn free_chat_folder(documents: &Path) -> PathBuf {
    documents.join("Parti")
}

/// Makes sure the free chat is on the list, first, working in `folder`. The folder itself is not
/// touched here: on a Mac, making a folder in Documents asks the person for permission, so it is
/// made when the first message is sent (see `chat`). Its session is kept; if the folder moved,
/// the entry follows it.
pub fn ensure_free_chat_in(file: &Path, folder: &Path) -> io::Result<Project> {
    let _lock = locked();
    let mut projects = read_list(file);
    if let Some(found) = projects.iter_mut().find(|p| p.free) {
        if found.folder != folder {
            found.folder = folder.to_path_buf();
            let updated = found.clone();
            save(file, &projects)?;
            return Ok(updated);
        }
        return Ok(found.clone());
    }
    let free = Project {
        name: FREE_CHAT_NAME.to_string(),
        folder: folder.to_path_buf(),
        session_id: Uuid::new_v4(),
        started: false,
        free: true,
    };
    projects.insert(0, free.clone());
    save(file, &projects)?;
    Ok(free)
}

/// The free chat the app opens with: in `Documents/Parti`, or in `no_documents` when the system
/// has no Documents folder. Never fails: if nothing can be saved, the chat still works for this run.
pub fn free_chat_in(file: &Path, documents: Option<&Path>, no_documents: &Path) -> Project {
    let folder = documents
        .map(free_chat_folder)
        .unwrap_or_else(|| no_documents.to_path_buf());
    ensure_free_chat_in(file, &folder).unwrap_or_else(|_| Project {
        name: FREE_CHAT_NAME.to_string(),
        folder,
        session_id: Uuid::new_v4(),
        started: false,
        free: true,
    })
}

/// The free chat on this machine. `documents` is the system's Documents folder when known;
/// otherwise `~/Documents`.
pub fn free_chat(documents: Option<PathBuf>) -> Project {
    let documents = documents.or_else(|| {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(|home| PathBuf::from(home).join("Documents"))
    });
    free_chat_in(&projects_file(), documents.as_deref(), &app_chat_folder())
}

/// The app's own folder for a chat, used when the chat's folder cannot be made.
pub fn app_chat_folder() -> PathBuf {
    crate::claude::session::app_data_dir().join("chat")
}

/// The file with the list of projects.
pub fn projects_file() -> PathBuf {
    crate::claude::session::app_data_dir().join("projects.json")
}

/// One lock for every read and every read-change-save of the projects file, so changes made at
/// the same time (the first reply marking a chat started while a project is added) all survive.
static FILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn locked() -> std::sync::MutexGuard<'static, ()> {
    FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Reads the list, the free chat first. A missing or unreadable file is an empty list.
/// A file that cannot be read as a list is moved aside to `projects.json.bad`, so the next
/// write never overwrites it.
pub fn list_projects_in(file: &Path) -> Vec<Project> {
    let _lock = locked();
    read_list(file)
}

/// `list_projects_in` for callers that already hold the lock.
fn read_list(file: &Path) -> Vec<Project> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<Project>>(&text) {
        Ok(mut projects) => {
            projects.sort_by_key(|p| !p.free);
            projects
        }
        Err(_) => {
            let _ = std::fs::rename(file, file.with_extension("json.bad"));
            Vec::new()
        }
    }
}

fn save(file: &Path, projects: &[Project]) -> io::Result<()> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = file.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(projects).map_err(io::Error::other)?;
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, file)
}

/// Adds a folder as a project. The same folder again gives the same project (and session).
/// The folder must exist.
pub fn add_project_in(file: &Path, folder: &Path) -> io::Result<Project> {
    if !folder.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "התיקייה לא נמצאה"));
    }
    let _lock = locked();
    let mut projects = read_list(file);
    if let Some(found) = projects.iter().find(|p| p.folder == folder) {
        return Ok(found.clone());
    }
    let name = folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| folder.display().to_string());
    let project = Project {
        name,
        folder: folder.to_path_buf(),
        session_id: Uuid::new_v4(),
        started: false,
        free: false,
    };
    projects.push(project.clone());
    save(file, &projects)?;
    Ok(project)
}

/// Remembers that the project's chat has started, so it resumes next time.
pub fn mark_started_in(file: &Path, session_id: Uuid) -> io::Result<()> {
    let _lock = locked();
    let mut projects = read_list(file);
    if let Some(p) = projects.iter_mut().find(|p| p.session_id == session_id) {
        p.started = true;
        save(file, &projects)?;
    }
    Ok(())
}

/// The chat has said its session exists (the first `Init` event): only now is it remembered as
/// started. Any other event changes nothing.
pub fn confirm_started_in(file: &Path, session_id: Uuid, event: &ChatEvent) -> io::Result<bool> {
    if !matches!(event, ChatEvent::Init { .. }) {
        return Ok(false);
    }
    mark_started_in(file, session_id)?;
    Ok(true)
}

/// What to do when a chat's process has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterClose {
    /// Nothing: the session was confirmed, or the app itself ended the process.
    Nothing,
    /// The resumed session does not exist: the project got a new session id; start it and
    /// send the message again.
    StartFresh(Project),
    /// It did not start for another reason: keep the session id and `started`, tell the person.
    DidNotStart,
}

/// Decides after the event stream closed. Only Claude's own "no conversation found" (see
/// `Outcome::missing_session`) on a resume gives the project a new session; any other failure
/// keeps the session id, so the real conversation is never detached. The project is found by its
/// session id in the file, whichever chat is on screen now.
pub fn after_close_in(
    file: &Path,
    session_id: Uuid,
    resumed: bool,
    confirmed: bool,
    outcome: &Outcome,
) -> io::Result<AfterClose> {
    if confirmed || outcome.stopped() {
        return Ok(AfterClose::Nothing);
    }
    if resumed && outcome.missing_session() {
        if let Some(fresh) = restart_fresh_in(file, session_id)? {
            return Ok(AfterClose::StartFresh(fresh));
        }
        return Ok(AfterClose::Nothing);
    }
    Ok(AfterClose::DidNotStart)
}

/// Gives the project a new session id and marks it not started; the folder stays. Returns the
/// updated project.
pub fn restart_fresh_in(file: &Path, session_id: Uuid) -> io::Result<Option<Project>> {
    let _lock = locked();
    let mut projects = read_list(file);
    let Some(p) = projects.iter_mut().find(|p| p.session_id == session_id) else {
        return Ok(None);
    };
    p.session_id = Uuid::new_v4();
    p.started = false;
    let updated = p.clone();
    save(file, &projects)?;
    Ok(Some(updated))
}

/// Takes a project off the list. The folder and its files stay where they are. The free chat
/// is never taken off.
pub fn remove_project_in(file: &Path, session_id: Uuid) -> io::Result<()> {
    let _lock = locked();
    let mut projects = read_list(file);
    projects.retain(|p| p.free || p.session_id != session_id);
    save(file, &projects)
}

pub fn add_project(folder: &Path) -> io::Result<Project> {
    add_project_in(&projects_file(), folder)
}

pub fn list_projects() -> Vec<Project> {
    list_projects_in(&projects_file())
}

pub fn remove_project(session_id: Uuid) -> io::Result<()> {
    remove_project_in(&projects_file(), session_id)
}

pub fn confirm_started(session_id: Uuid, event: &ChatEvent) -> io::Result<bool> {
    confirm_started_in(&projects_file(), session_id, event)
}

pub fn after_close(
    session_id: Uuid,
    resumed: bool,
    confirmed: bool,
    outcome: &Outcome,
) -> io::Result<AfterClose> {
    after_close_in(&projects_file(), session_id, resumed, confirmed, outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_with_hebrew_folder_name() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("בית משפחת כהן");
        std::fs::create_dir(&folder).unwrap();
        let file = dir.path().join("data").join("projects.json");
        let added = add_project_in(&file, &folder).unwrap();
        assert_eq!(added.name, "בית משפחת כהן");
        let listed = list_projects_in(&file);
        assert_eq!(listed, vec![added]);
        assert_eq!(listed[0].folder, folder);
        // Saved as readable Hebrew, and no temp file is left behind.
        assert!(std::fs::read_to_string(&file)
            .unwrap()
            .contains("בית משפחת כהן"));
        assert!(!file.with_extension("json.tmp").exists());
    }

    #[test]
    fn same_project_resumes_same_session() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("p");
        std::fs::create_dir(&folder).unwrap();
        let file = dir.path().join("projects.json");
        let first = add_project_in(&file, &folder).unwrap();
        let again = add_project_in(&file, &folder).unwrap();
        assert_eq!(first.session_id, again.session_id);
        assert_eq!(list_projects_in(&file).len(), 1);
        assert!(!first.started);
        mark_started_in(&file, first.session_id).unwrap();
        assert!(list_projects_in(&file)[0].started);
        assert_eq!(list_projects_in(&file)[0].session_id, first.session_id);
        // An unknown session changes nothing.
        mark_started_in(&file, Uuid::new_v4()).unwrap();
        let other = dir.path().join("q");
        std::fs::create_dir(&other).unwrap();
        let second = add_project_in(&file, &other).unwrap();
        assert_ne!(second.session_id, first.session_id);
    }

    #[test]
    fn removing_project_keeps_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("פרויקט");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("plan.dwg"), b"x").unwrap();
        let file = dir.path().join("projects.json");
        let project = add_project_in(&file, &folder).unwrap();
        remove_project_in(&file, project.session_id).unwrap();
        assert!(list_projects_in(&file).is_empty());
        assert!(folder.join("plan.dwg").is_file());
    }

    #[test]
    fn missing_folder_and_bad_file_are_handled() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("projects.json");
        assert!(add_project_in(&file, &dir.path().join("nope")).is_err());
        std::fs::write(&file, "not json").unwrap();
        assert!(list_projects_in(&file).is_empty());
        assert!(list_projects_in(&dir.path().join("none.json")).is_empty());
    }

    #[test]
    fn corrupt_projects_file_is_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("projects.json");
        std::fs::write(&file, "{broken").unwrap();
        assert!(list_projects_in(&file).is_empty());
        let folder = dir.path().join("p");
        std::fs::create_dir(&folder).unwrap();
        add_project_in(&file, &folder).unwrap();
        assert_eq!(
            std::fs::read_to_string(file.with_extension("json.bad")).unwrap(),
            "{broken"
        );
        assert_eq!(list_projects_in(&file).len(), 1);
    }

    fn init(id: &str) -> ChatEvent {
        ChatEvent::Init {
            session_id: id.to_string(),
            tools: vec![],
        }
    }

    #[test]
    fn started_only_after_session_confirmed() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("p");
        std::fs::create_dir(&folder).unwrap();
        let file = dir.path().join("projects.json");
        let project = add_project_in(&file, &folder).unwrap();
        // Starting a chat, or any event other than the first Init, does not mark it.
        assert!(!confirm_started_in(&file, project.session_id, &ChatEvent::Other).unwrap());
        assert!(!list_projects_in(&file)[0].started);
        assert!(confirm_started_in(&file, project.session_id, &init("x")).unwrap());
        assert!(list_projects_in(&file)[0].started);
    }

    #[test]
    fn resume_of_missing_session_starts_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("p");
        std::fs::create_dir(&folder).unwrap();
        let file = dir.path().join("projects.json");
        let project = add_project_in(&file, &folder).unwrap();
        mark_started_in(&file, project.session_id).unwrap();
        let fresh = restart_fresh_in(&file, project.session_id)
            .unwrap()
            .unwrap();
        assert_ne!(fresh.session_id, project.session_id);
        assert!(!fresh.started);
        assert_eq!(fresh.folder, folder);
        assert_eq!(list_projects_in(&file), vec![fresh]);
        assert!(restart_fresh_in(&file, Uuid::new_v4()).unwrap().is_none());
    }

    #[test]
    fn default_file_is_in_the_data_dir() {
        assert!(projects_file().ends_with("projects.json"));
    }

    #[test]
    fn free_chat_is_first_kept_and_never_removed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data").join("projects.json");
        let project_folder = dir.path().join("בית");
        std::fs::create_dir(&project_folder).unwrap();
        // A project added before the free chat existed still comes after it.
        let project = add_project_in(&file, &project_folder).unwrap();
        let documents = dir.path().join("Documents");
        let free = free_chat_in(&file, Some(&documents), &dir.path().join("app"));
        assert!(free.free);
        assert_eq!(free.name, FREE_CHAT_NAME);
        assert_eq!(free.folder, documents.join("Parti"));
        // Starting the app does not touch Documents (a Mac would ask for permission).
        assert!(
            !documents.exists(),
            "the folder is made at the first message"
        );
        let listed = list_projects_in(&file);
        assert_eq!(listed, vec![free.clone(), project.clone()]);
        // The same free chat (same session) next time, and it cannot be removed.
        mark_started_in(&file, free.session_id).unwrap();
        let again = free_chat_in(&file, Some(&documents), &dir.path().join("app"));
        assert_eq!(again.session_id, free.session_id);
        assert!(again.started, "free chat resumes after a restart");
        remove_project_in(&file, free.session_id).unwrap();
        remove_project_in(&file, project.session_id).unwrap();
        assert_eq!(list_projects_in(&file), vec![again.clone()]);
        // Picking the free chat's own folder as a project gives the free chat.
        std::fs::create_dir_all(&again.folder).unwrap();
        assert_eq!(add_project_in(&file, &again.folder).unwrap(), again);
    }

    #[test]
    fn free_chat_follows_a_moved_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("projects.json");
        let first = free_chat_in(&file, Some(&dir.path().join("a")), dir.path());
        let moved = free_chat_in(&file, Some(&dir.path().join("b")), dir.path());
        assert_eq!(moved.session_id, first.session_id);
        assert_eq!(moved.folder, dir.path().join("b").join("Parti"));
        // No Documents folder at all: the app's own folder.
        let other = dir.path().join("other.json");
        let app = dir.path().join("app");
        assert_eq!(free_chat_in(&other, None, &app).folder, app);
        // Nothing can be saved at all: the chat still works for this run.
        let blocked = dir.path().join("blocked");
        std::fs::write(&blocked, b"x").unwrap();
        let alone = free_chat_in(&blocked.join("p.json"), None, &app);
        assert!(alone.free);
        assert_eq!(alone.folder, app);
        assert!(app_chat_folder().ends_with("chat"));
    }

    #[test]
    fn concurrent_changes_are_all_kept() {
        // The first reply marks the chat started while the person adds projects: every change
        // must survive, whatever the order.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("projects.json");
        let free = ensure_free_chat_in(&file, &dir.path().join("Parti")).unwrap();
        let folders: Vec<PathBuf> = (0..12)
            .map(|i| {
                let f = dir.path().join(format!("p{i}"));
                std::fs::create_dir(&f).unwrap();
                f
            })
            .collect();
        std::thread::scope(|scope| {
            for folder in &folders {
                let file = file.clone();
                scope.spawn(move || add_project_in(&file, folder).unwrap());
            }
            for _ in 0..12 {
                let file = file.clone();
                scope.spawn(move || mark_started_in(&file, free.session_id).unwrap());
            }
        });
        let listed = list_projects_in(&file);
        assert_eq!(listed.len(), 13, "{listed:?}");
        assert!(listed[0].free && listed[0].started);
    }
}
