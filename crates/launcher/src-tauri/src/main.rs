//! Desktop launcher and in-game AI companion overlay.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ai;
mod chat_store;
mod commands;
mod discovery;
mod models;
#[cfg(test)]
mod npm_lock_policy;
mod overlay;
mod overlay_capture;
mod placement;
mod process_watch;
mod region;
mod secrets;
mod shots;
mod state;
mod trust;
mod util;

use ai::AiState;
use commands::settings::HotkeyStatus;
use overlay::OverlayState;
use state::AppState;
use tauri::{
    Manager, WebviewWindowBuilder,
    menu::{MenuBuilder, MenuItemBuilder},
    tray::TrayIconBuilder,
};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

/// The overlay hotkeys in registration order -- Ctrl+Shift plus the key: toggle,
/// translate, quick ask -- with the label shown when one cannot be registered.
/// Modifier chords, not bare F-keys, and not Ctrl+Alt (which equals `AltGr` on
/// international keyboards).
const HOTKEYS: [(Code, &str); 3] = [
    (Code::KeyG, "Ctrl+Shift+G"),
    (Code::KeyT, "Ctrl+Shift+T"),
    (Code::KeyA, "Ctrl+Shift+A"),
];

/// Bring the main launcher window to the foreground (restore + focus).
fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        util::log_if_err("show main window", window.show());
        util::log_if_err("unminimize main window", window.unminimize());
        util::log_if_err("focus main window", window.set_focus());
    }
}

/// Manage the last states, then open the windows named in `tauri.conf.json`.
///
/// The config marks each window `create: false`. Otherwise Tauri creates them
/// before the setup hook, and on Windows creating the second one lets the first
/// one's page load and call commands: `get_games` was answered with "state not
/// managed". The states come in by value, so no window can open before the
/// library is read and the hotkeys are registered.
fn open_windows<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    app_state: AppState,
    hotkeys: HotkeyStatus,
) -> tauri::Result<()> {
    app.manage(app_state);
    app.manage(chat_store::ChatStore::new(chat_store::chats_dir(app)));
    app.manage(hotkeys);
    for config in &app.config().app.windows {
        let window = WebviewWindowBuilder::from_config(app, config)?.build()?;
        if window.label() == "overlay" {
            // The smallest panel that keeps its tab bar, input and Send usable.
            util::log_if_err(
                "set overlay minimum size",
                window.set_min_size(Some(tauri::LogicalSize::new(
                    placement::MIN_WIDTH,
                    placement::MIN_HEIGHT,
                ))),
            );
        }
    }
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "Tauri builder + setup is one long, linear wiring"
)]
#[expect(
    clippy::allow_attributes,
    reason = "version-dependent: clippy::exit fires here on the pinned toolchain but not on newer ones; \
              the toolchain bump that makes it uniform deletes this and the allow below"
)]
#[allow(
    clippy::exit,
    reason = "background threads (CLI detection, global-shortcut) keep the process alive unless it force-exits; \
              allow, not expect: newer clippy no longer lints exit inside main"
)]
#[expect(
    clippy::print_stderr,
    reason = "these two sites run before the tracing logger is initialised"
)]
fn main() {
    let [toggle, translate, quick_ask] =
        HOTKEYS.map(|(code, _)| Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), code));

    let context = tauri::generate_context!();
    // Tauri loads `devUrl` exactly when it is built without `custom-protocol`,
    // whatever the profile, so that is when the dev server's pages are the app's.
    let dev_url = if tauri::is_dev() {
        context.config().build.dev_url.clone()
    } else {
        None
    };

    let built = tauri::Builder::default()
        // Must be registered first. Two instances would otherwise share one
        // state file with only a per-process lock: their temp-file writes and
        // renames interleave, one publishes the other's snapshot or a truncated
        // file, and the next start treats it as corrupt and resets to defaults
        // -- every game, playtime total and setting gone. `minimize_to_tray`
        // defaults to true, so "closed the window, relaunched from the
        // shortcut" is the normal way to end up here.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show_main_window(app);
        }))
        .plugin(trust::navigation_guard(dev_url))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(move |app, shortcut, event| {
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }
                    if shortcut == &toggle {
                        overlay::toggle(app);
                    } else if shortcut == &translate {
                        overlay::trigger(app, shots::ShotSlot::Translate);
                    } else if shortcut == &quick_ask {
                        overlay::trigger(app, shots::ShotSlot::Chat);
                    }
                })
                .build(),
        )
        .manage(OverlayState::default())
        .manage(AiState::default())
        .manage(shots::ShotStore::default())
        .setup(move |app| {
            // Under `windows_subsystem = "windows"` there is no console and no
            // dialog, so panicking here kills the launcher with no visible
            // output at all. An unwritable %APPDATA% (roaming profile issues,
            // disk full, AV lock) costs logging, not the whole app.
            let app_dir = app.path().app_data_dir().map_err(|e| {
                format!("Failed to resolve the app data directory: {e}. Cannot continue.")
            })?;
            if let Err(e) = std::fs::create_dir_all(&app_dir) {
                eprintln!("Failed to create {}: {e}", app_dir.display());
            }

            match open_log(&app_dir) {
                Ok(log_file) => tracing_subscriber::fmt()
                    .with_writer(std::sync::Mutex::new(log_file))
                    .with_ansi(false)
                    .init(),
                Err(e) => {
                    eprintln!("Failed to open launcher.log: {e}; logging to stderr");
                    tracing_subscriber::fmt().with_ansi(false).init();
                }
            }

            // A Codex screenshot left behind by a crash, a killed process or a
            // failed delete is removed at the next start.
            if let Some(dir) = ai::shots_dir(app.handle()) {
                let removed = ai::sweep_shots(&dir);
                if removed > 0 {
                    tracing::info!("Removed {removed} leftover screenshot file(s)");
                }
            }

            let state_path = app_dir.join("launcher-state.json");
            let app_state = AppState::load(state_path);

            // Apply launch_on_startup from saved settings, only when they are
            // the user's.
            match app_state.autostart_setting() {
                None => tracing::warn!(
                    "The launch-on-startup setting was not read; leaving autostart unchanged"
                ),
                Some(true) => util::log_if_err("enable autostart", app.autolaunch().enable()),
                Some(false) => {
                    if let Err(err) = app.autolaunch().disable() {
                        // Disabling when no registry entry exists is the normal
                        // case on a fresh install, so this is not worth a
                        // warning on every start.
                        tracing::debug!("disable autostart: {err}");
                    }
                }
            }

            // Register the overlay hotkeys. A failure is logged and recorded, so
            // the main window can say which chord is unavailable. A press does
            // nothing until the panel's window exists.
            let mut failed_hotkeys = Vec::new();
            for (shortcut, (_, label)) in [toggle, translate, quick_ask].into_iter().zip(HOTKEYS) {
                if let Err(e) = app.global_shortcut().register(shortcut) {
                    tracing::warn!("hotkey registration failed for {label}: {e}");
                    failed_hotkeys.push(label.to_owned());
                }
            }

            // Detect CLI provider availability off the main thread (probing the
            // claude/codex binaries can take a moment, especially via WSL).
            let detect_handle = app.handle().clone();
            std::thread::spawn(move || {
                detect_handle.state::<AiState>().refresh_providers(
                    ai::gemini_presence(),
                    || ai::detect_all(ai::local_data_dir(&detect_handle).as_deref()),
                    || ai::notify_providers_changed(&detect_handle),
                );
            });

            // Build system tray (always present, shown/hidden based on setting)
            let show = MenuItemBuilder::with_id("show", "Show").build(app)?;
            let quit = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
            let menu = MenuBuilder::new(app).items(&[&show, &quit]).build()?;

            TrayIconBuilder::new()
                .icon(
                    app.default_window_icon()
                        .cloned()
                        .ok_or("the bundled window icon is missing")?,
                )
                .tooltip("AI Game Companion")
                .menu(&menu)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "show" => show_main_window(app),
                    "quit" => quit_launcher(app),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let tauri::tray::TrayIconEvent::DoubleClick { .. } = event {
                        show_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            open_windows(
                app.handle(),
                app_state,
                HotkeyStatus(failed_hotkeys.into()),
            )?;
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                let mode = chat_store::store_mode(&handle.state::<AppState>());
                handle
                    .state::<chat_store::ChatStore>()
                    .startup_pass(mode, time::OffsetDateTime::now_utc());
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                // The overlay window only hides, handing focus back to the
                // game; the main window drives the launcher's tray / exit
                // behaviour.
                if window.label() == "overlay" {
                    api.prevent_close();
                    overlay::hide(window.app_handle());
                    return;
                }
                let state = window.state::<AppState>();
                let minimize_to_tray = state.launcher.lock().settings.minimize_to_tray;
                if minimize_to_tray {
                    // Hide to tray instead of closing.
                    api.prevent_close();
                    util::log_if_err("hide main window", window.hide());
                } else {
                    // Real close: force exit so any background threads (CLI
                    // detection, global-shortcut) do not keep the process alive.
                    quit_launcher(window.app_handle());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::games::get_games,
            commands::games::scan_games,
            commands::games::launch_game,
            commands::games::open_game_logs,
            commands::settings::get_settings,
            commands::settings::update_settings,
            commands::settings::state_health,
            commands::settings::hotkey_status,
            commands::settings::open_url,
            commands::settings::open_config_folder,
            commands::settings::set_hints_first,
            commands::settings::set_web_search,
            commands::ai::ask_sage,
            commands::ai::cancel_sage,
            commands::ai::available_providers,
            commands::ai::set_active_provider,
            commands::ai::translate_screen,
            commands::ai::set_gemini_key,
            commands::ai::recheck_clis,
            commands::chat::load_chat,
            commands::chat::clear_chat,
            commands::chat::delete_saved_chats,
            overlay::hide_overlay,
            overlay::link_game,
            shots::take_shot,
            shots::shot_png,
            shots::drop_shot,
        ])
        .build(context);

    let app = match built {
        Ok(app) => app,
        Err(err) => {
            tracing::error!("the Tauri runtime exited with an error: {err}");
            std::process::exit(1);
        }
    };
    app.run(|handle, event| {
        // The exit below runs no destructors and ends the playtime watchers,
        // so the running play sessions are booked first.
        if matches!(event, tauri::RunEvent::Exit) {
            process_watch::book_running_sessions(handle);
        }
    });

    // Tauri's event loop has exited (all windows closed). Force-terminate so no
    // background thread keeps the process alive.
    std::process::exit(0);
}

/// Open a fresh `launcher.log` in `dir`, first keeping the previous run's log
/// as `launcher.old.log` in place of an older one: after a crash or a hang the
/// user restarts, and the failed run's log is the one "Open logs" is for.
#[expect(
    clippy::print_stderr,
    reason = "this runs before the tracing logger is initialised"
)]
fn open_log(dir: &std::path::Path) -> std::io::Result<std::fs::File> {
    let log = dir.join("launcher.log");
    match std::fs::rename(&log, dir.join("launcher.old.log")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            eprintln!("Failed to keep the previous launcher.log: {e}");
        }
        _ => {}
    }
    std::fs::File::create(log)
}

/// Quit from the tray or the main window. `std::process::exit` runs no
/// destructors, so the running play sessions are booked, and the running AI
/// request is ended and its screenshot deleted, first.
#[expect(
    clippy::exit,
    reason = "background threads (CLI detection, global-shortcut) keep the process alive unless it force-exits"
)]
fn quit_launcher(app: &tauri::AppHandle) -> ! {
    process_watch::book_running_sessions(app);
    app.state::<AiState>()
        .stop_for_exit(ai::shots_dir(app).as_deref());
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::{AppState, HOTKEYS, HotkeyStatus, open_log, open_windows};
    use crate::chat_store::{ChatStore, tests::temp_dir};
    use parking_lot::Mutex;
    use std::sync::Arc;
    use tauri::Manager;
    use tauri::test::{MockRuntime, mock_builder};
    use tauri_plugin_global_shortcut::Code;

    /// Runs the real window config through Tauri's own start. A page can call
    /// a command as soon as its window exists, so by then the library, the
    /// chats and the hotkey status must be there.
    #[test]
    fn no_window_opens_before_the_state_its_page_asks_for() {
        let dir = temp_dir("start_order");
        let mut context = crate::trust::tests::app_context();
        // Joined to the user's folder; an absolute path takes its place.
        dir.to_str()
            .unwrap()
            .clone_into(&mut context.config_mut().identifier);
        let library = dir.join("launcher-state.json");
        let opened = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&opened);
        let app = mock_builder()
            .plugin(
                tauri::plugin::Builder::<MockRuntime>::new("start-order")
                    .on_webview_ready(move |webview| {
                        seen.lock().push((
                            webview.label().to_owned(),
                            webview.try_state::<AppState>().is_some(),
                            webview.try_state::<ChatStore>().is_some(),
                            webview.try_state::<HotkeyStatus>().is_some(),
                        ));
                    })
                    .build(),
            )
            .setup(move |app| {
                let hotkeys = HotkeyStatus(Mutex::default());
                open_windows(app.handle(), AppState::load(library), hotkeys)?;
                Ok(())
            })
            .build(context)
            .unwrap();
        app.run_return(|app, event| {
            if matches!(event, tauri::RunEvent::Ready) {
                let windows: Vec<_> = app.webview_windows().into_values().collect();
                // The mock loop ends with its last window, so never without one.
                assert!(!windows.is_empty(), "the start opened no window");
                for window in &windows {
                    window.destroy().unwrap();
                }
            }
        });
        drop(std::fs::remove_dir_all(&dir));

        let ready = |label: &str| (label.to_owned(), true, true, true);
        assert_eq!(
            *opened.lock(),
            [ready("main"), ready("overlay")],
            "(window, library, chats, hotkey status) as each window opened"
        );
    }

    /// After a crash or a hang the user restarts the launcher, and the failed
    /// run's log is the one they need: it is kept as `launcher.old.log`.
    #[test]
    fn the_previous_log_is_kept_at_start() {
        let dir = std::env::temp_dir().join(format!("aigc_launcher_log_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("launcher.old.log"), "two runs ago").unwrap();
        std::fs::write(dir.join("launcher.log"), "the run that failed").unwrap();

        let opened = open_log(&dir).map(drop);
        let old = std::fs::read_to_string(dir.join("launcher.old.log"));
        let new = std::fs::read_to_string(dir.join("launcher.log"));
        // With no log yet, the first start opens one and keeps nothing.
        let first = dir.join("first");
        std::fs::create_dir_all(&first).unwrap();
        let first_opened = open_log(&first).map(drop);
        let first_files = std::fs::read_dir(&first).unwrap().count();
        drop(std::fs::remove_dir_all(&dir));

        assert!(opened.is_ok(), "{opened:?}");
        assert_eq!(old.unwrap(), "the run that failed");
        assert_eq!(new.unwrap(), "", "the new log starts empty");
        assert!(first_opened.is_ok(), "{first_opened:?}");
        assert_eq!(first_files, 1, "only launcher.log");
    }

    #[test]
    fn hotkey_labels_are_the_documented_chords() {
        let labels: Vec<&str> = HOTKEYS.iter().map(|(_, label)| *label).collect();
        assert_eq!(labels, ["Ctrl+Shift+G", "Ctrl+Shift+T", "Ctrl+Shift+A"]);
        let codes: Vec<Code> = HOTKEYS.iter().map(|(code, _)| *code).collect();
        assert_eq!(codes, [Code::KeyG, Code::KeyT, Code::KeyA]);
    }
}
