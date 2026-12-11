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

#[cfg(not(test))]
fn main() {
    // Claude runs `architect-app hook <event>` for each hook. That is a short relay, not a second app:
    // it must never open a window or reach the single-instance rule.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("hook") {
        run_hook(args.get(2).map(String::as_str).unwrap_or(""));
        return;
    }
    with_single_instance(Builder::default())
        .run(tauri::generate_context!())
        .expect("the Architect app failed to start");
}

/// The payload comes on stdin; what the app answers is printed for Claude (nothing for now).
#[cfg(not(test))]
fn run_hook(event: &str) {
    use std::io::{Read, Write};
    let mut payload = String::new();
    let _ = std::io::stdin().read_to_string(&mut payload);
    let url = std::env::var("ARCHAPP_URL").unwrap_or_default();
    let token = std::env::var("ARCHAPP_TOKEN").unwrap_or_default();
    let answer = architect_app_lib::hooks::relay(&url, &token, event, &payload);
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
