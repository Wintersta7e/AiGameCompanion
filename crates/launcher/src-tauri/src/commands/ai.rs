//! Overlay AI commands: streaming dispatch, cancellation, provider availability,
//! and persisting the selected provider.

use tauri::ipc::Channel;
use tauri::{AppHandle, Manager as _, State};

use crate::ai::{AiState, ChatArgs, Provider, ProviderAvailability, SageEvent};
use crate::state::AppState;

/// The Gemini model chosen in Settings. The lock is released on return, so no
/// caller holds it across an await or another lock.
fn settings_model(state: &AppState) -> String {
    state.launcher.lock().settings.gemini_model.clone()
}

/// Report which providers can currently serve a request (for the UI dropdown).
/// Re-reads the Gemini key and the legacy config file first, so a key or file
/// changed outside the launcher shows up here.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "a Tauri command receives its arguments by value"
)]
pub(crate) fn available_providers(
    ai: State<'_, AiState>,
    state: State<'_, AppState>,
) -> ProviderAvailability {
    ai.set_gemini(crate::ai::gemini_presence());
    ai.availability(&settings_model(&state))
}

/// Start a streaming chat request; its history comes from the game's saved
/// chat. Tokens arrive on `channel`; a newer chat request cancels this one,
/// and a recap is refused while an answer is still streaming. A refusal
/// arrives on `channel` as its one error event. Returns whether the request
/// started, so the overlay knows whether the screenshot went.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "a Tauri command receives its arguments by value"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "a Tauri command takes each IPC argument as its own parameter"
)]
pub(crate) fn ask_sage<R: tauri::Runtime>(
    app: AppHandle<R>,
    request_id: u64,
    conversation_id: u64,
    provider: Provider,
    channel: Channel<SageEvent>,
    question: String,
    shot_id: Option<u64>,
    search: bool,
    hints: bool,
    recap: bool,
) -> bool {
    crate::ai::ask(
        &app,
        ChatArgs {
            request_id,
            conversation_id,
            provider,
            question,
            shot_id,
            search,
            hints,
            recap,
        },
        &channel,
    )
}

/// Cancel the in-flight request if it matches `request_id` (Stop button).
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "a Tauri command receives its arguments by value"
)]
pub(crate) fn cancel_sage(ai: State<'_, AiState>, request_id: u64) {
    ai.cancel(request_id);
}

/// Persist the user's selected provider so it survives restarts. A refused
/// save (a read-only run) announces nothing: the stored provider did not
/// change, and a window that re-read it would put the old one back.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "a Tauri command receives its arguments by value"
)]
pub(crate) fn set_active_provider<R: tauri::Runtime>(
    app: AppHandle<R>,
    provider: Provider,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.edit_settings(|settings| provider.as_str().clone_into(&mut settings.active_provider))?;
    crate::ai::notify_providers_changed(&app);
    Ok(())
}

/// Translate the on-screen foreign text of the translate screenshot `shot_id`,
/// the one the overlay shows, to English. One-shot (not part of the streaming
/// chat slot).
#[tauri::command]
pub(crate) async fn translate_screen(
    app: AppHandle,
    shot_id: u64,
) -> Result<crate::ai::Translation, String> {
    crate::ai::translate_held(&app, crate::ai::Providers::SHIPPED, shot_id).await
}

/// Store (or clear, when empty) the Gemini API key in OS secret storage. Returns
/// the refreshed availability so the UI can flip the Gemini pill without a
/// restart. The key is never returned or logged.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "a Tauri command receives its arguments by value"
)]
pub(crate) fn set_gemini_key(
    app: AppHandle,
    ai: State<'_, AiState>,
    state: State<'_, AppState>,
    key: String,
) -> Result<ProviderAvailability, String> {
    crate::secrets::set_gemini_key(key.trim())?;
    ai.set_gemini(crate::ai::gemini_presence());
    crate::ai::notify_providers_changed(&app);
    Ok(ai.availability(&settings_model(&state)))
}

/// Re-run CLI detection (claude/codex) off the UI thread and return the refreshed
/// availability.
#[tauri::command]
pub(crate) async fn recheck_clis(
    app: AppHandle,
    ai: State<'_, AiState>,
    state: State<'_, AppState>,
) -> Result<ProviderAvailability, String> {
    let model = settings_model(&state);
    let worker = app.clone();
    tokio::task::spawn_blocking(move || {
        worker.state::<AiState>().refresh_providers(
            crate::ai::gemini_presence(),
            || crate::ai::detect_all(crate::ai::local_data_dir(&worker).as_deref()),
            || crate::ai::notify_providers_changed(&worker),
        );
    })
    .await
    .map_err(|error| format!("CLI re-check failed: {error}"))?;
    Ok(ai.availability(&model))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::{GameInfo, OverlayState};
    use crate::shots::{Prepared, ShotSlot, ShotStore};
    use tauri::Listener as _;

    /// A refused question tells the page so, once and why, and says that its
    /// screenshot did not go; that screenshot is still held.
    #[test]
    fn a_refused_question_is_answered_and_keeps_its_screenshot() {
        // No window has the handle 0, so that target counts as closed.
        let closed = GameInfo {
            exe: "Lanternfall.exe".to_owned(),
            linked: true,
            ..GameInfo::default()
        };
        for (stored, reason) in [
            (None, crate::overlay::NO_LINKED_GAME),
            (Some(closed), crate::shots::WINDOW_CLOSED),
        ] {
            let app = tauri::test::mock_app();
            app.manage(OverlayState::default());
            *app.state::<OverlayState>().target() = stored;
            app.manage(AiState::default());
            let shots = ShotStore::default();
            let prepared = Prepared {
                png: vec![7; 4],
                width: 2,
                height: 1,
            };
            shots
                .complete(shots.begin(ShotSlot::Chat), (0, 0), None, prepared)
                .unwrap()
                .unwrap();
            // The first screenshot of a store has the id 1.
            let shot = 1;
            app.manage(shots);
            let (tx, events) = std::sync::mpsc::channel();
            let channel = Channel::new(move |body| {
                tx.send(body.deserialize::<serde_json::Value>()?).unwrap();
                Ok(())
            });

            let started = ask_sage(
                app.handle().clone(),
                7,
                8,
                Provider::Claude,
                channel,
                "Where next?".to_owned(),
                Some(shot),
                false,
                false,
                false,
            );
            let events: Vec<_> = events.try_iter().collect();
            println!("started: {started}, events: {events:?}");
            assert!(!started, "a refused question counted as sent");
            assert_eq!(events.len(), 1, "one event ends the request");
            assert_eq!(events[0]["kind"], "error");
            assert_eq!(events[0]["message"], reason);
            assert_eq!(events[0]["requestId"], 7);
            assert_eq!(events[0]["conversationId"], 8);
            assert!(
                app.state::<ShotStore>().png(shot).is_some(),
                "the screenshot of a refused question was given up"
            );
        }
    }

    /// The pages get what the app holds, the panel's switches are stored, and Stop
    /// ends the request that runs.
    #[test]
    fn the_small_commands_reach_the_app_state() {
        use crate::commands::{games::get_games, settings};
        let dir = std::env::temp_dir().join(format!("aigc-test-small-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("launcher-state.json");
        std::fs::write(
            &path,
            r#"{"games":[{"id":"g1","name":"Foo","source":"manual"}],
                "settings":{"gemini_model":"gemini-x","hints_first":true}}"#,
        )
        .unwrap();
        let app = tauri::test::mock_app();
        app.manage(AppState::load(path.clone()));
        let taken = vec!["Ctrl+Shift+T".to_owned()];
        app.manage(settings::HotkeyStatus(parking_lot::Mutex::new(
            taken.clone(),
        )));
        app.manage(AiState::default());

        let names: Vec<_> = get_games(app.state()).into_iter().map(|g| g.name).collect();
        assert_eq!(names, ["Foo"]);
        assert_eq!(settings::get_settings(app.state()).gemini_model, "gemini-x");
        assert_eq!(settings_model(&app.state()), "gemini-x");
        assert_eq!(settings::hotkey_status(app.state()), taken);

        settings::set_hints_first(false, app.state()).unwrap();
        settings::set_web_search(true, app.state()).unwrap();
        let next_start = AppState::load(path);
        assert!(!next_start.launcher.lock().settings.hints_first);
        assert!(next_start.launcher.lock().settings.web_search);
        std::fs::remove_dir_all(&dir).unwrap();

        let (alive, ended) = std::sync::mpsc::channel::<()>();
        let request = tauri::async_runtime::spawn(async move {
            let _alive = alive;
            std::future::pending::<()>().await;
        });
        app.state::<AiState>().run_chat(7, request);
        cancel_sage(app.state(), 7);
        assert_eq!(
            ended.recv_timeout(std::time::Duration::from_secs(10)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected),
            "the request still runs"
        );
    }

    #[test]
    fn a_refused_provider_pick_announces_no_change() {
        let dir =
            std::env::temp_dir().join(format!("aigc-test-refused-pick-{}", std::process::id()));
        // A folder where the state file belongs cannot be read, so this run
        // is read-only and refuses every save.
        let path = dir.join("launcher-state.json");
        std::fs::create_dir_all(&path).unwrap();
        let app = tauri::test::mock_app();
        app.manage(AppState::load(path));
        let (tx, rx) = std::sync::mpsc::channel();
        app.listen_any("providers-changed", move |_| {
            tx.send(()).unwrap();
        });

        let refused = set_active_provider(app.handle().clone(), Provider::Claude, app.state());
        let announced = rx
            .recv_timeout(std::time::Duration::from_millis(500))
            .is_ok();
        std::fs::remove_dir_all(&dir).unwrap();
        println!("refused: {refused:?}, announced: {announced}");
        assert!(refused.is_err(), "a read-only run saved the provider");
        assert!(
            !announced,
            "a refused pick announced a change, so every window re-read the old provider"
        );
    }
}
