//! The overlay's saved chat.

use tauri::{AppHandle, Emitter, Manager};

use crate::chat_store::{self, ChatStore, ChatView, StoreMode};
use crate::overlay::{self, GameInfo};
use crate::state::AppState;
use crate::util;

/// What the overlay shows when clearing the chat did not run to its end.
const CLEAR_FAILED: &str = "The chat could not be cleared.";

/// The store mode now. Without the launcher state nothing may be written, and
/// with the setting unknown no chat file is read.
pub(crate) fn mode_of<R: tauri::Runtime>(app: &AppHandle<R>) -> StoreMode {
    app.try_state::<AppState>().map_or(
        StoreMode {
            read_only: true,
            saving: false,
        },
        |state| chat_store::store_mode(&state),
    )
}

/// The key of the chat the overlay may show for the window it displayed as
/// `hwnd`/`pid`: only when the stored target is still that window and linked.
fn shown_key(target: Option<&GameInfo>, hwnd: i64, pid: u32) -> Option<String> {
    target
        .filter(|game| game.hwnd == hwnd && game.pid == pid)
        .and_then(overlay::game_key)
}

/// The saved chat of the linked window the overlay shows, which then counts as
/// the chat on screen. `None` for any other window than the overlay, a window
/// that is not linked, or one replaced while the chat was read; such a call
/// takes its own chat off screen, never the linked target's.
#[tauri::command]
pub(crate) async fn load_chat<R: tauri::Runtime>(
    app: AppHandle<R>,
    window: tauri::WebviewWindow<R>,
    hwnd: i64,
    pid: u32,
) -> Option<ChatView> {
    if window.label() != "overlay" {
        return None;
    }
    let store = app.try_state::<ChatStore>()?;
    let linked = overlay::linked_game(&app);
    let Some(key) = shown_key(linked.as_ref(), hwnd, pid) else {
        // A call for a window that is no longer the target leaves the linked
        // target's chat to its own load.
        if linked.as_ref().and_then(overlay::game_key).is_none() {
            store.hide();
        }
        return None;
    };
    let mode = mode_of(&app);
    let worker = app.clone();
    let loading = key.clone();
    let loaded = tauri::async_runtime::spawn_blocking(move || {
        if let Some(store) = worker.try_state::<ChatStore>() {
            store.load(&loading, mode);
        }
    })
    .await;
    let still_shown = shown_key(overlay::linked_game(&app).as_ref(), hwnd, pid);
    if loaded.is_err() || still_shown.as_deref() != Some(key.as_str()) {
        store.hide_if(&key);
        return None;
    }
    Some(store.show(&key, mode))
}

/// New chat: empty the linked game's chat on screen and delete its saved
/// copy. Refused when the game, or the chat on screen, changed since the
/// page's `display_generation`.
#[tauri::command]
pub(crate) async fn clear_chat<R: tauri::Runtime>(
    app: AppHandle<R>,
    display_generation: u64,
) -> Result<ChatView, String> {
    let key = overlay::linked_game(&app)
        .as_ref()
        .and_then(overlay::game_key);
    clear_shown(app, key, display_generation).await
}

/// `clear_chat` for the linked game's `key`; without one it is refused.
async fn clear_shown<R: tauri::Runtime>(
    app: AppHandle<R>,
    key: Option<String>,
    display_generation: u64,
) -> Result<ChatView, String> {
    let mode = mode_of(&app);
    tauri::async_runtime::spawn_blocking(move || {
        app.try_state::<ChatStore>().map_or_else(
            || Err(CLEAR_FAILED.to_owned()),
            |store| store.clear(key.as_deref(), display_generation, mode),
        )
    })
    .await
    .unwrap_or_else(|_| Err(CLEAR_FAILED.to_owned()))
}

/// Settings: delete every game's saved chat. The overlay is told, as the
/// chat it shows may be gone, unless nothing could be deleted.
#[tauri::command]
pub(crate) async fn delete_saved_chats<R: tauri::Runtime>(
    app: AppHandle<R>,
) -> Result<u32, String> {
    let mode = mode_of(&app);
    let worker = app.clone();
    let deleted = tauri::async_runtime::spawn_blocking(move || {
        worker
            .try_state::<ChatStore>()
            .map_or(Ok(0), |store| store.delete_all(mode))
    })
    .await
    .unwrap_or_else(|_| Err(chat_store::DELETE_PARTIAL.to_owned()));
    if !mode.read_only {
        util::log_if_err(
            "Telling the overlay the saved chats changed",
            app.emit_to("overlay", "saved-chats-changed", ()),
        );
    }
    deleted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_store::tests::{exchange, path_of, store_holding, temp_dir};
    use std::path::PathBuf;
    use tauri::async_runtime::block_on;

    const KEY: &str = r"exe:c:\games\foo\foo.exe";

    /// A mock app with one saved exchange of `KEY`'s chat on screen.
    struct ChatApp {
        app: tauri::App<tauri::test::MockRuntime>,
        dir: PathBuf,
    }

    impl Drop for ChatApp {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.dir));
        }
    }

    impl ChatApp {
        fn new(label: &str, read_only: bool) -> Self {
            let dir = temp_dir(label);
            let library = dir.join("launcher-state.json");
            if read_only {
                // A folder where the state file belongs cannot be read.
                std::fs::create_dir(&library).unwrap();
            }
            let app = tauri::test::mock_app();
            app.manage(AppState::load(library));
            app.manage(overlay::OverlayState::default());
            let saved = exchange("Which way?", time::OffsetDateTime::now_utc());
            app.manage(store_holding(&dir, KEY, &[saved]));
            assert_eq!(mode_of(app.handle()).read_only, read_only);
            Self { app, dir }
        }

        fn on_screen(&self) -> bool {
            self.app
                .state::<ChatStore>()
                .snapshot(KEY, crate::ai::Provider::Gemini)
                .displayed
        }

        fn saved(&self) -> bool {
            path_of(&self.dir, KEY).exists()
        }
    }

    /// Only the overlay shows chats: a load from another window leaves the one
    /// on screen, while the overlay's own load without a linked window hides it.
    #[test]
    fn another_window_cannot_take_the_chat_off_screen() {
        let chat = ChatApp::new("foreign_load", false);
        for (label, kept) in [("main", true), ("overlay", false)] {
            let window =
                tauri::WebviewWindowBuilder::new(&chat.app, label, tauri::WebviewUrl::default())
                    .build()
                    .unwrap();
            let loaded = block_on(load_chat(chat.app.handle().clone(), window, 42, 7));
            println!("{label}: chat still on screen {}", chat.on_screen());
            assert!(loaded.is_none(), "{label} was given a chat");
            assert_eq!(chat.on_screen(), kept, "{label}: the chat on screen");
        }
    }

    /// New chat deletes the saved copy only when the page still shows what the
    /// store does: not after a change it has not seen, nor without a linked game.
    #[test]
    fn a_stale_new_chat_keeps_the_saved_one() {
        let chat = ChatApp::new("stale_clear", false);
        let app = || chat.app.handle().clone();
        let current = chat.app.state::<ChatStore>().display_generation();

        let stale = block_on(clear_shown(app(), Some(KEY.to_owned()), current - 1));
        assert!(stale.is_err(), "a page behind the store cleared the chat");
        assert!(chat.saved(), "a refused clear deleted the saved chat");
        let unlinked = block_on(clear_chat(app(), current));
        assert!(
            unlinked.is_err(),
            "a chat was cleared without a linked game"
        );
        assert!(chat.saved(), "a refused clear deleted the saved chat");

        let cleared = block_on(clear_shown(app(), Some(KEY.to_owned()), current));
        assert!(cleared.is_ok(), "the chat on screen was not cleared");
        assert!(!chat.saved(), "the cleared chat is still saved");
    }

    /// With the library unreadable nothing is deleted, and the overlay is not
    /// told that its chat may be gone.
    #[test]
    fn a_read_only_run_deletes_no_saved_chat() {
        for read_only in [true, false] {
            let chat = ChatApp::new(&format!("delete_{read_only}"), read_only);
            let (tx, told) = std::sync::mpsc::channel();
            tauri::Listener::listen_any(&chat.app, "saved-chats-changed", move |_| {
                tx.send(()).unwrap();
            });
            let deleted = block_on(delete_saved_chats(chat.app.handle().clone()));
            // Listeners run inside the emit, so an event sent is here by now.
            let told = told.try_recv().is_ok();
            println!("read-only {read_only}: {deleted:?}, overlay told {told}");
            assert_eq!(deleted.is_err(), read_only);
            assert_eq!(chat.saved(), read_only, "the saved chat");
            assert_eq!(told, !read_only, "the overlay was told");
        }
    }

    fn shown(linked: bool) -> GameInfo {
        GameInfo {
            hwnd: 42,
            pid: 7,
            exe: r"C:\Games\Foo\foo.exe".to_owned(),
            name: "Real Name".to_owned(),
            linked,
            game_key: KEY.to_owned(),
            ..GameInfo::default()
        }
    }

    #[test]
    fn load_needs_the_shown_linked_window() {
        let linked = shown(true);
        let unlinked = shown(false);
        let rows = [
            ("no target", None, 42, 7, None),
            ("an unlinked target", Some(&unlinked), 42, 7, None),
            ("another window", Some(&linked), 43, 7, None),
            ("another process", Some(&linked), 42, 8, None),
            ("the linked window shown", Some(&linked), 42, 7, Some(KEY)),
        ];
        for (name, target, hwnd, pid, expected) in rows {
            let key = shown_key(target, hwnd, pid);
            println!("{name}: {}", if key.is_some() { "a key" } else { "none" });
            assert_eq!(key.as_deref(), expected, "{name}");
        }
    }
}
