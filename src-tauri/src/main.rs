//! Tauri glue: window setup, single-instance rule and commands. Thin on purpose;
//! the logic lives in the library crate and this file is excluded from coverage.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use tauri::{AppHandle, Builder, Manager, Runtime, WebviewWindow};

/// Label of the one window the app has.
pub const MAIN_WINDOW: &str = "main";

/// The three window calls that bring a window to the front.
pub trait MainWindowControl {
    fn unminimize(&self);
    fn show(&self);
    fn set_focus(&self);
}

impl<R: Runtime> MainWindowControl for WebviewWindow<R> {
    fn unminimize(&self) {
        let _ = WebviewWindow::unminimize(self);
    }
    fn show(&self) {
        let _ = WebviewWindow::show(self);
    }
    fn set_focus(&self) {
        let _ = WebviewWindow::set_focus(self);
    }
}

impl<T: MainWindowControl> MainWindowControl for &T {
    fn unminimize(&self) {
        (**self).unminimize();
    }
    fn show(&self) {
        (**self).show();
    }
    fn set_focus(&self) {
        (**self).set_focus();
    }
}

/// Where the main window is looked up. The real app uses `AppHandle`; tests use a fake.
pub trait MainWindowSource {
    type Window: MainWindowControl;
    fn main_window(&self) -> Option<Self::Window>;
}

impl<R: Runtime> MainWindowSource for AppHandle<R> {
    type Window = WebviewWindow<R>;
    fn main_window(&self) -> Option<WebviewWindow<R>> {
        self.get_webview_window(MAIN_WINDOW)
    }
}

/// Unminimizes, shows and focuses the window, in that order.
pub fn bring_to_front(window: &impl MainWindowControl) {
    window.unminimize();
    window.show();
    window.set_focus();
}

/// The single-instance callback: a second launch focuses the first window
/// instead of starting another app (and another `claude` process).
pub fn on_second_instance<A: MainWindowSource>(app: &A, _argv: Vec<String>, _cwd: String) {
    if let Some(window) = app.main_window() {
        bring_to_front(&window);
    }
}

/// Registers the single-instance rule with `on_second_instance`.
pub fn with_single_instance<R: Runtime>(builder: Builder<R>) -> Builder<R> {
    builder.plugin(tauri_plugin_single_instance::init(
        on_second_instance::<AppHandle<R>>,
    ))
}

/// The chat's commands and event forwarding: the screen calls the commands, and the app sends it
/// `chat:event`, `chat:status` and `chat:ask`.
#[cfg(not(test))]
mod chat {
    use parti_lib::claude::events::ChatEvent;
    use parti_lib::claude::session::{
        app_data_dir, python_command, Outcome, Session, SessionOptions,
    };
    use parti_lib::hooks::{
        set_read_only_tools, status_of, AskRequest, Board, Decision, HookServer, Status,
    };
    use parti_lib::keeper::{AppState, DoneTracker, Keeper};
    use parti_lib::projects::{self, Project};
    use parti_lib::setup;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::sync::Mutex;
    use std::time::Duration;
    use tauri::{AppHandle, Builder, Emitter, Manager, State, Wry};
    use uuid::Uuid;

    /// Shown when Claude did not start (the session is kept).
    const DID_NOT_START: &str = "Claude לא התחיל. נסו לשלוח שוב.";

    /// One chat: the app's hook server, and the `claude` session (started by the first message).
    pub struct Chat {
        hooks: HookServer,
        folder: PathBuf,
        session_id: Uuid,
        started: bool,
        session: Option<Session>,
    }

    pub type ChatState = Mutex<Chat>;

    /// Adds the chat state and its commands to the app.
    pub fn install(builder: Builder<Wry>) -> Builder<Wry> {
        builder
            .invoke_handler(tauri::generate_handler![
                send_message,
                answer_permission,
                stop_turn,
                apps_status,
                connect_app,
                setup_state,
                install_claude,
                sign_in,
                mac_permission_cards,
                open_setting,
                confirm_mac_permissions,
                add_project,
                list_projects,
                remove_project,
                open_project
            ])
            .setup(|app| {
                let hooks = HookServer::start();
                // The keeper's own list of read-only tools; on failure the built-in list stays.
                std::thread::spawn(|| {
                    if let Some(names) = Keeper::from_env(&python_command()).read_only_tools() {
                        set_read_only_tools(names);
                    }
                });
                let handle = app.handle().clone();
                hooks.set_asker(move |request: &AskRequest| {
                    let _ = handle.emit("chat:ask", request);
                });
                let folder = app_data_dir().join("chat");
                let _ = std::fs::create_dir_all(&folder);
                app.manage(Mutex::new(Chat {
                    hooks,
                    folder,
                    session_id: Uuid::new_v4(),
                    started: false,
                    session: None,
                }));
                Ok(())
            })
    }

    /// Sends one message. The first message (or the first after the process ended) starts `claude`;
    /// later ones continue the same conversation.
    #[tauri::command]
    fn send_message(
        app: AppHandle,
        chat: State<'_, ChatState>,
        text: String,
    ) -> Result<(), String> {
        let mut chat = chat
            .lock()
            .map_err(|_| "the chat is not available".to_string())?;
        let id = chat.session_id.to_string();
        let running = chat.session.is_some() && chat.hooks.status(&id) != Status::Exited;
        if running {
            if let Some(session) = chat.session.as_mut() {
                session.send(&text);
            }
        } else {
            launch(&app, &mut chat, &text);
        }
        Ok(())
    }

    /// Starts `claude` for the chat's project (resuming it if it has started) and sends the
    /// message. `started` is set only when Claude confirms the session (see `forward`).
    fn launch(app: &AppHandle, chat: &mut Chat, text: &str) {
        chat.session = None;
        let id = chat.session_id.to_string();
        let resumed = chat.started;
        let options = SessionOptions {
            folder: chat.folder.clone(),
            session_id: chat.session_id,
            resume: resumed,
        };
        let mut session = Session::start(options, &chat.hooks);
        let events = session.events();
        let outcome = session.outcome();
        let board = chat.hooks.board();
        let (app, text_again) = (app.clone(), text.to_string());
        std::thread::spawn(move || {
            forward(&app, &events, &board, &id, resumed, &outcome, text_again)
        });
        session.send(text);
        chat.session = Some(session);
    }

    /// Which step of the first-run setup the person is on. Runs off the main thread.
    #[tauri::command]
    async fn setup_state() -> Result<setup::SetupStep, String> {
        tauri::async_runtime::spawn_blocking(setup::setup_state)
            .await
            .map_err(|e| e.to_string())
    }

    /// Installs Claude with no window; the error is one plain line.
    #[tauri::command]
    async fn install_claude() -> Result<(), String> {
        tauri::async_runtime::spawn_blocking(setup::install_claude)
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())
    }

    /// Starts the sign-in; only the browser shows.
    #[tauri::command]
    async fn sign_in() -> Result<(), String> {
        tauri::async_runtime::spawn_blocking(setup::sign_in)
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())
    }

    #[tauri::command]
    fn mac_permission_cards() -> Vec<setup::PermissionCard> {
        setup::mac_permission_cards()
    }

    #[tauri::command]
    fn open_setting(id: String) -> Result<(), String> {
        setup::open_setting(&id).map_err(|e| e.to_string())
    }

    #[tauri::command]
    fn confirm_mac_permissions() -> Result<(), String> {
        setup::confirm_mac_permissions().map_err(|e| e.to_string())
    }

    #[tauri::command]
    fn add_project(folder: String) -> Result<Project, String> {
        projects::add_project(&PathBuf::from(folder.trim())).map_err(|e| e.to_string())
    }

    #[tauri::command]
    fn list_projects() -> Vec<Project> {
        projects::list_projects()
    }

    /// Takes the project off the list; the folder stays.
    #[tauri::command]
    fn remove_project(session_id: String) -> Result<(), String> {
        let id = Uuid::parse_str(&session_id).map_err(|e| e.to_string())?;
        projects::remove_project(id).map_err(|e| e.to_string())
    }

    /// Makes this project the chat: its folder and its one session, resumed if it has started.
    #[tauri::command]
    fn open_project(chat: State<'_, ChatState>, session_id: String) -> Result<(), String> {
        let id = Uuid::parse_str(&session_id).map_err(|e| e.to_string())?;
        let project = projects::list_projects()
            .into_iter()
            .find(|p| p.session_id == id)
            .ok_or_else(|| "הפרויקט לא נמצא".to_string())?;
        let mut chat = chat
            .lock()
            .map_err(|_| "the chat is not available".to_string())?;
        chat.hooks.deny_pending();
        if let Some(mut session) = chat.session.take() {
            session.stop();
        }
        chat.folder = project.folder;
        chat.session_id = project.session_id;
        chat.started = project.started;
        Ok(())
    }

    /// Gives the person's answer to a change that waits for it.
    #[tauri::command]
    fn answer_permission(
        chat: State<'_, ChatState>,
        id: String,
        allow: bool,
    ) -> Result<(), String> {
        let chat = chat
            .lock()
            .map_err(|_| "the chat is not available".to_string())?;
        let decision = if allow {
            Decision::Allow
        } else {
            Decision::Deny
        };
        if chat.hooks.answer(&id, decision) {
            Ok(())
        } else {
            Err("that change is no longer waiting".to_string())
        }
    }

    /// Stops the turn: waiting changes are refused and the process ends. The next message resumes
    /// the same conversation.
    #[tauri::command]
    fn stop_turn(chat: State<'_, ChatState>) -> Result<(), String> {
        let mut chat = chat
            .lock()
            .map_err(|_| "the chat is not available".to_string())?;
        chat.hooks.deny_pending();
        if let Some(mut session) = chat.session.take() {
            session.stop();
        }
        Ok(())
    }

    /// Every app's state for the panel. The keeper runs off the main thread.
    #[tauri::command]
    async fn apps_status() -> Result<BTreeMap<String, AppState>, String> {
        tauri::async_runtime::spawn_blocking(|| Keeper::from_env(&python_command()).status())
            .await
            .map_err(|e| e.to_string())
    }

    /// Connects one app. A step the person must do is sent to the screen as `apps:step`
    /// (`{app, state}`) while the app waits for live mode; the final state is the answer.
    #[tauri::command]
    async fn connect_app(app_handle: AppHandle, app: String) -> Result<AppState, String> {
        tauri::async_runtime::spawn_blocking(move || {
            let name = app.clone();
            Keeper::from_env(&python_command()).connect_flow(&app, |state| {
                let _ = app_handle.emit(
                    "apps:step",
                    serde_json::json!({"app": name, "state": state}),
                );
            })
        })
        .await
        .map_err(|e| e.to_string())
    }

    /// Sends the chat's events to the screen, and the status whenever it changes, until the
    /// session's event stream closes.
    fn forward(
        app: &AppHandle,
        events: &Receiver<ChatEvent>,
        board: &Board,
        session: &str,
        resumed: bool,
        outcome: &Outcome,
        text: String,
    ) {
        let mut shown: Option<Status> = None;
        let mut confirmed = false;
        let uuid = Uuid::parse_str(session).ok();
        let mut tracker = DoneTracker::default();
        loop {
            let closed = match events.recv_timeout(Duration::from_millis(200)) {
                Ok(event) => {
                    if let (Some(id), false) = (uuid, confirmed) {
                        if matches!(event, ChatEvent::Init { .. }) {
                            confirmed = true;
                            let _ = projects::confirm_started(id, &event);
                            if let Ok(mut chat) = app.state::<ChatState>().lock() {
                                if chat.session_id == id {
                                    chat.started = true;
                                }
                            }
                        }
                    }
                    let _ = app.emit("chat:event", event);
                    false
                }
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => true,
            };
            let now = status_of(board, session);
            if shown != Some(now) {
                shown = Some(now);
                let _ = app.emit("chat:status", now);
                // Claude is done (or gone): end live mode so the blue frame goes away.
                if tracker.should_end_live(now) {
                    std::thread::spawn(|| {
                        Keeper::from_env(&python_command()).done();
                    });
                }
            }
            if closed {
                // Only Claude's own "no conversation found" on a resume starts the project
                // afresh (new session id, same folder) and sends the message again; any other
                // failure keeps the session and tells the person.
                if let Some(id) = uuid {
                    match projects::after_close(id, resumed, confirmed, outcome) {
                        Ok(projects::AfterClose::StartFresh(fresh)) => {
                            if let Ok(mut chat) = app.state::<ChatState>().lock() {
                                if chat.session_id == id {
                                    chat.session_id = fresh.session_id;
                                    chat.started = false;
                                    launch(app, &mut chat, &text);
                                }
                            }
                        }
                        Ok(projects::AfterClose::DidNotStart) | Err(_) => {
                            let _ = app.emit("chat:notice", DID_NOT_START);
                        }
                        Ok(projects::AfterClose::Nothing) => {}
                    }
                }
                break;
            }
        }
    }
}

#[cfg(not(test))]
fn main() {
    // Claude runs `parti hook <event>` for each hook. That is a short relay, not a second app:
    // it must never open a window or reach the single-instance rule.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("hook") {
        run_hook(args.get(2).map(String::as_str).unwrap_or(""));
        return;
    }
    chat::install(with_single_instance(Builder::default()).plugin(tauri_plugin_dialog::init()))
        .build(tauri::generate_context!())
        .expect("Parti failed to start")
        .run(|_app, event| {
            // Quitting ends live mode too (the keeper call has a 10 s limit, so quit cannot hang).
            if let tauri::RunEvent::Exit = event {
                parti_lib::keeper::end_live_on_quit(&parti_lib::keeper::Keeper::from_env(
                    &parti_lib::claude::session::python_command(),
                ));
            }
        });
}

/// The payload comes on stdin; what the app answers is printed for Claude (nothing for now).
#[cfg(not(test))]
fn run_hook(event: &str) {
    use std::io::{Read, Write};
    let mut payload = String::new();
    let _ = std::io::stdin().read_to_string(&mut payload);
    let url = std::env::var("ARCHAPP_URL").unwrap_or_default();
    let token = std::env::var("ARCHAPP_TOKEN").unwrap_or_default();
    let answer = parti_lib::hooks::relay(&url, &token, event, &payload);
    print!("{answer}");
    let _ = std::io::stdout().flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Records the calls made on it, in order. Clones share the same record.
    #[derive(Clone, Default)]
    struct Recorder {
        calls: Rc<RefCell<Vec<&'static str>>>,
    }

    impl MainWindowControl for Recorder {
        fn unminimize(&self) {
            self.calls.borrow_mut().push("unminimize");
        }
        fn show(&self) {
            self.calls.borrow_mut().push("show");
        }
        fn set_focus(&self) {
            self.calls.borrow_mut().push("set_focus");
        }
    }

    /// Stands in for the app: has a main window or not.
    struct FakeApp {
        window: Option<Recorder>,
    }

    impl MainWindowSource for FakeApp {
        type Window = Recorder;
        fn main_window(&self) -> Option<Recorder> {
            self.window.clone()
        }
    }

    #[test]
    fn second_instance_focuses_first() {
        let window = Recorder::default();
        let app = FakeApp {
            window: Some(window.clone()),
        };
        on_second_instance(&app, vec!["archapp".to_string()], String::new());
        assert_eq!(
            *window.calls.borrow(),
            vec!["unminimize", "show", "set_focus"],
            "a second launch must restore, show and focus the first window"
        );
    }

    #[test]
    fn second_instance_without_window_does_nothing() {
        let app = FakeApp { window: None };
        on_second_instance(&app, Vec::new(), String::new());
    }

    #[test]
    fn second_instance_focuses_mock_window() {
        let app = with_single_instance(tauri::test::mock_builder())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("app builds with the single-instance rule");
        tauri::WebviewWindowBuilder::new(
            &app,
            MAIN_WINDOW,
            tauri::WebviewUrl::App("index.html".into()),
        )
        .build()
        .expect("main window");
        on_second_instance(app.handle(), Vec::new(), String::new());
        assert!(app.handle().main_window().is_some());
    }
}
