//! Tauri glue: window setup, single-instance rule and commands. Thin on purpose;
//! the logic lives in the library crate and this file is excluded from coverage.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use tauri::{AppHandle, Builder, Manager, Runtime};

/// Label of the one window the app has.
pub const MAIN_WINDOW: &str = "main";

/// Brings the main window to the front. Returns `false` if it does not exist.
pub fn focus_main<R: Runtime>(app: &AppHandle<R>) -> bool {
    match app.get_webview_window(MAIN_WINDOW) {
        Some(window) => {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            true
        }
        None => false,
    }
}

/// Registers the single-instance rule: a second launch focuses the first window
/// instead of starting another app (and another `claude` process).
pub fn with_single_instance<R: Runtime>(builder: Builder<R>) -> Builder<R> {
    builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        focus_main(app);
    }))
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

    #[test]
    fn second_instance_focuses_first() {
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
        assert!(focus_main(app.handle()));
    }
}
