//! Tauri glue: window setup, single-instance rule and commands. Thin on purpose;
//! the logic lives in the library crate and this file is excluded from coverage.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use tauri::{AppHandle, Builder, Manager, Runtime, WebviewWindow};

/// Label of the one window the app has.
pub const MAIN_WINDOW: &str = "main";

/// The three window calls that bring the main window to the front.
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

/// Unminimizes, shows and focuses the window, in that order.
pub fn bring_to_front(window: &impl MainWindowControl) {
    window.unminimize();
    window.show();
    window.set_focus();
}

/// Finds the window with `find` and brings it to the front. Returns `false` if it is missing.
pub fn focus_with<W: MainWindowControl>(find: impl FnOnce() -> Option<W>) -> bool {
    match find() {
        Some(window) => {
            bring_to_front(&window);
            true
        }
        None => false,
    }
}

/// Brings the main window to the front. Returns `false` if it does not exist.
pub fn focus_main<R: Runtime>(app: &AppHandle<R>) -> bool {
    focus_with(|| app.get_webview_window(MAIN_WINDOW))
}

/// The single-instance callback: a second launch focuses the first window.
pub fn on_second_instance<R: Runtime>(app: &AppHandle<R>, _argv: Vec<String>, _cwd: String) {
    focus_main(app);
}

/// Registers the single-instance rule: a second launch focuses the first window
/// instead of starting another app (and another `claude` process).
pub fn with_single_instance<R: Runtime>(builder: Builder<R>) -> Builder<R> {
    builder.plugin(tauri_plugin_single_instance::init(on_second_instance))
}

#[cfg(not(test))]
fn main() {
    with_single_instance(Builder::default())
        .run(tauri::generate_context!())
        .expect("the Architect app failed to start");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Records the calls made on it, in order.
    #[derive(Default)]
    struct Recorder {
        calls: RefCell<Vec<&'static str>>,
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

    #[test]
    fn second_instance_focuses_first() {
        let window = Recorder::default();
        assert!(focus_with(|| Some(&window)));
        assert_eq!(
            *window.calls.borrow(),
            vec!["unminimize", "show", "set_focus"],
            "a second launch must restore, show and focus the first window"
        );
    }

    #[test]
    fn focus_reports_missing_window() {
        assert!(!focus_with::<Recorder>(|| None));
    }

    #[test]
    fn second_instance_callback_focuses_mock_window() {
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
        assert!(focus_main(app.handle()));
    }
}
