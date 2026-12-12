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
/// `chat:event`, `chat:status`, `chat:notice` and `chat:ask`. The logic is in `parti_lib::chat`.
#[cfg(not(test))]
mod chat {
    use parti_lib::chat::{self as lib_chat, Chat, Screen, SharedChat};
    use parti_lib::claude::events::ChatEvent;
    use parti_lib::claude::session::{python_command, Launch};
    use parti_lib::hooks::{set_read_only_tools, AskRequest, Decision, HookServer, Status};
    use parti_lib::keeper::{AppState, Keeper};
    use parti_lib::projects::{self, Project};
    use parti_lib::setup;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Arc;
    use tauri::{AppHandle, Builder, Emitter, Manager, State, Wry};
    use uuid::Uuid;

    /// The chat, shared by the commands and the threads that follow `claude`.
    pub struct ChatState(SharedChat);

    /// The app's window as the chat's screen.
    struct AppScreen(AppHandle);

    impl Screen for AppScreen {
        fn event(&self, event: &ChatEvent) {
            let _ = self.0.emit("chat:event", event);
        }
        fn status(&self, status: Status) {
            let _ = self.0.emit("chat:status", status);
        }
        fn notice(&self, text: &str) {
            let _ = self.0.emit("chat:notice", text);
        }
        fn check_setup(&self) {
            let _ = self.0.emit("setup:check", ());
        }
        fn claude_done(&self) {
            // Claude is done (or gone): end live mode so the blue frame goes away.
            std::thread::spawn(|| {
                Keeper::from_env(&python_command()).done();
            });
        }
    }

    fn screen(app: &AppHandle) -> Arc<dyn Screen> {
        Arc::new(AppScreen(app.clone()))
    }

    /// The free chat, in the system's Documents folder.
    fn free_chat(app: &AppHandle) -> Project {
        projects::free_chat(app.path().document_dir().ok())
    }

    /// Adds the chat state and its commands to the app. The chat starts as the free chat.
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
                mac_permissions,
                open_setting,
                add_project,
                list_projects,
                remove_project,
                open_project,
                current_chat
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
                let free = free_chat(app.handle());
                // Nothing is made in Documents here: the free chat's folder is made at its first
                // message, so a Mac asks about Documents only when the person starts chatting.
                let chat = Chat::new(
                    hooks,
                    &free,
                    projects::projects_file(),
                    Arc::new(Launch::for_app),
                )
                .with_fallback_folder(projects::app_chat_folder());
                app.manage(ChatState(chat.shared()));
                Ok(())
            })
    }

    /// Sends one message. The first message (or the first after the process ended) starts `claude`.
    /// Runs off the main thread: the first message may make the chat's folder, which on a Mac can
    /// wait for the person to answer the system's Documents question.
    #[tauri::command]
    async fn send_message(
        app: AppHandle,
        chat: State<'_, ChatState>,
        text: String,
    ) -> Result<(), String> {
        let shared = chat.0.clone();
        tauri::async_runtime::spawn_blocking(move || {
            lib_chat::send(&shared, &screen(&app), &text);
        })
        .await
        .map_err(|e| e.to_string())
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

    /// The Mac permissions to offer in the apps panel (none elsewhere).
    #[tauri::command]
    fn mac_permissions() -> Vec<setup::MacPermission> {
        setup::mac_permissions()
    }

    #[tauri::command]
    fn open_setting(id: String) -> Result<(), String> {
        setup::open_setting(&id).map_err(|e| e.to_string())
    }

    /// Adds the folder as a project (the same folder again is the same project) and makes it
    /// the chat.
    #[tauri::command]
    fn add_project(chat: State<'_, ChatState>, folder: String) -> Result<Project, String> {
        let project =
            projects::add_project(&PathBuf::from(folder.trim())).map_err(|e| e.to_string())?;
        lock(&chat).switch_to(&project);
        Ok(project)
    }

    #[tauri::command]
    fn list_projects() -> Vec<Project> {
        projects::list_projects()
    }

    /// The session of the chat on screen.
    #[tauri::command]
    fn current_chat(chat: State<'_, ChatState>) -> String {
        lock(&chat).session_id().to_string()
    }

    /// Takes the project off the list; the folder stays. If it was the chat on screen, the
    /// free chat comes back.
    #[tauri::command]
    fn remove_project(
        app: AppHandle,
        chat: State<'_, ChatState>,
        session_id: String,
    ) -> Result<(), String> {
        let id = Uuid::parse_str(&session_id).map_err(|e| e.to_string())?;
        projects::remove_project(id).map_err(|e| e.to_string())?;
        let mut chat = lock(&chat);
        if chat.session_id() == id {
            chat.switch_to(&free_chat(&app));
        }
        Ok(())
    }

    /// Makes this project (or the free chat) the chat: its folder and its one session.
    #[tauri::command]
    fn open_project(chat: State<'_, ChatState>, session_id: String) -> Result<(), String> {
        let id = Uuid::parse_str(&session_id).map_err(|e| e.to_string())?;
        let project = projects::list_projects()
            .into_iter()
            .find(|p| p.session_id == id)
            .ok_or_else(|| "הפרויקט לא נמצא".to_string())?;
        lock(&chat).switch_to(&project);
        Ok(())
    }

    fn lock<'a>(chat: &'a State<'_, ChatState>) -> std::sync::MutexGuard<'a, Chat> {
        chat.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Gives the person's answer to a change that waits for it.
    #[tauri::command]
    fn answer_permission(
        chat: State<'_, ChatState>,
        id: String,
        allow: bool,
    ) -> Result<(), String> {
        let decision = if allow {
            Decision::Allow
        } else {
            Decision::Deny
        };
        if lock(&chat).hooks().answer(&id, decision) {
            Ok(())
        } else {
            Err("השינוי הזה כבר לא מחכה.".to_string())
        }
    }

    /// Stops the turn: waiting changes are refused and the process ends. The next message resumes
    /// the same conversation.
    #[tauri::command]
    fn stop_turn(chat: State<'_, ChatState>) {
        lock(&chat).stop();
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
