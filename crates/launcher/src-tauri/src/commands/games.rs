use tauri::Emitter;
use tauri::Manager;
use tauri::State;
use tauri_plugin_opener::OpenerExt;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::discovery;
use crate::discovery::ScanOutcome;
use crate::models::{Game, GameSource};
use crate::state::AppState;

#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "a Tauri command receives its arguments by value"
)]
pub(crate) fn get_games(state: State<'_, AppState>) -> Vec<Game> {
    let launcher = state.launcher.lock();
    launcher.games.clone()
}

/// Fold the scans of one run into the stored library, always carrying
/// `play_time`, `last_played` and the fields this build does not know across.
///
/// A scan speaks only for its own source, so games of a source without a scan
/// are always kept, and one it does not list goes only when the scan says so
/// (`ScanOutcome::takes_out`). Dropping any other permanently erases its
/// playtime, unattended, because `scan_on_startup` defaults to true.
fn merge_scan(existing: &[Game], mut outcomes: Vec<ScanOutcome>) -> Vec<Game> {
    let mut games: Vec<Game> = Vec::new();
    for outcome in &mut outcomes {
        for mut new_game in std::mem::take(&mut outcome.games) {
            if let Some(prev) = existing.iter().find(|g| g.id == new_game.id) {
                new_game.last_played.clone_from(&prev.last_played);
                new_game.play_time_minutes = prev.play_time_minutes;
                new_game.unknown.clone_from(&prev.unknown);
                // What only a file other accounts may write said about a game
                // is not kept for one the user's own log lists.
                let is_as_trusted = !prev.from_shared_file || new_game.from_shared_file;
                if is_as_trusted && outcome.undescribed.contains(&prev.id) {
                    new_game.name.clone_from(&prev.name);
                    new_game.cover_art_path.clone_from(&prev.cover_art_path);
                    new_game.source_id.clone_from(&prev.source_id);
                }
            }
            games.push(new_game);
        }
    }

    let scanned: std::collections::HashSet<&str> = games.iter().map(|g| g.id.as_str()).collect();
    let mut kept: Vec<Game> = existing
        .iter()
        .filter(|g| !scanned.contains(g.id.as_str()))
        .filter(|g| !outcomes.iter().any(|outcome| outcome.takes_out(g)))
        .cloned()
        .collect();
    for outcome in &outcomes {
        let unreached = kept.iter().filter(|g| g.source == outcome.source).count();
        if unreached > 0 {
            let source = String::from(outcome.source.clone());
            tracing::warn!("Keeping {unreached} stored {source} game(s) the scan did not reach");
        }
    }
    games.append(&mut kept);
    games.sort_by_key(|g| g.name.to_lowercase());
    games
}

/// One source's scan and the name it has in the log.
type Scan = (&'static str, Box<dyn FnOnce() -> ScanOutcome + Send>);

#[tauri::command]
pub(crate) async fn scan_games(app: tauri::AppHandle) -> Result<Vec<Game>, String> {
    let mut scans: Vec<Scan> = vec![("Steam", Box::new(discovery::steam::discover_steam_games))];
    match app.path().local_data_dir() {
        Ok(local_data) => {
            let program_data = std::env::var_os("ProgramData")
                .map_or_else(|| r"C:\ProgramData".into(), std::path::PathBuf::from);
            let folders = discovery::epic::Folders::below(&local_data, &program_data);
            let stored = app.state::<AppState>().launcher.lock().games.clone();
            scans.push((
                "Epic",
                Box::new(move || discovery::epic::discover_epic_games(&folders, &stored)),
            ));
        }
        Err(e) => tracing::warn!("Epic's games are not looked for: {e}"),
    }
    Ok(store_scan(&app, run_scans(scans).await?))
}

/// Run `scans` side by side, each on a thread of its own. One that fails is
/// left out, so its stored games stay and the others' results still count.
async fn run_scans(scans: Vec<Scan>) -> Result<Vec<ScanOutcome>, String> {
    let running: Vec<_> = scans
        .into_iter()
        .map(|(source, scan)| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                if tx.send(scan()).is_err() {
                    tracing::warn!("{source} scan finished after the caller went away");
                }
            });
            (source, rx)
        })
        .collect();
    let mut outcomes = Vec::new();
    let mut failure = None;
    for (source, rx) in running {
        match rx.await {
            Ok(outcome) => {
                tracing::info!("scan_games: {source}: {} games", outcome.games.len());
                outcomes.push(outcome);
            }
            Err(e) => {
                tracing::error!("{source} scan failed: {e}");
                failure = Some(format!("Scan task failed: {e}"));
            }
        }
    }
    match failure {
        Some(failure) if outcomes.is_empty() => Err(failure),
        _ => Ok(outcomes),
    }
}

/// Fold `outcomes` into the library and save it; the games the page shows.
fn store_scan<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    outcomes: Vec<ScanOutcome>,
) -> Vec<Game> {
    let state = app.state::<AppState>();
    let mut launcher = state.launcher.lock();
    launcher.games = merge_scan(&launcher.games, outcomes);
    let games = launcher.games.clone();
    drop(launcher);
    state.save_or_notify(app, "The scanned library");
    games
}

#[tauri::command]
pub(crate) async fn launch_game<R: tauri::Runtime>(
    game_id: String,
    app: tauri::AppHandle<R>,
) -> Result<String, String> {
    let token = crate::process_watch::reserve(&app.state::<AppState>(), &game_id)?;

    match do_launch(&app, &game_id, token) {
        Ok(()) => Ok("launching".to_string()),
        Err(e) => {
            // Release the reservation so the game can be launched again.
            crate::process_watch::release(&app.state::<AppState>(), &game_id, token);
            Err(e)
        }
    }
}

/// Launch the game and attach the playtime watcher. The caller has already
/// reserved `game_id` as the launch `token`; on `Err` the caller releases it,
/// and on the no-watcher path this releases it after emitting a terminal event.
fn do_launch<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    game_id: &str,
    token: u64,
) -> Result<(), String> {
    let state = app.state::<AppState>();

    let game = {
        let launcher = state.launcher.lock();
        launcher
            .games
            .iter()
            .find(|g| g.id == game_id)
            .cloned()
            .ok_or_else(|| format!("Game not found: {game_id}"))?
    };

    // Launch via Steam protocol URL for Steam games
    if game.source == GameSource::Steam {
        let source_id = game
            .source_id
            .as_ref()
            .ok_or_else(|| format!("Missing Steam app ID for game: {}", game.name))?;
        if source_id.chars().all(|c| c.is_ascii_digit()) && !source_id.is_empty() {
            let url = format!("steam://rungameid/{source_id}");
            app.opener()
                .open_url(&url, None::<&str>)
                .map_err(|e| format!("Failed to launch: {e}"))?;
        } else {
            return Err(format!("Invalid source_id: {source_id}"));
        }
    } else if game.source == GameSource::Epic {
        let is_registered = crate::process_watch::is_scheme_registered;
        start_epic_game(&game, is_registered, |link| {
            app.opener()
                .open_url(link, None::<&str>)
                .map_err(|e| format!("Failed to launch: {e}"))
        })?;
    } else {
        // For any other game, launch via exe_path directly
        let exe_path = stored_exe(&game)?;
        app.opener()
            .open_path(exe_path, None::<&str>)
            .map_err(|e| format!("Failed to launch: {e}"))?;
    }

    after_start(app, &game, token);
    Ok(())
}

/// Have Epic's launcher start `game`, by its link and nothing else: the program
/// Epic lists comes from a file other accounts of the PC may be able to write.
fn start_epic_game(
    game: &Game,
    is_registered: impl FnOnce(&str) -> bool,
    open: impl FnOnce(&str) -> Result<(), String>,
) -> Result<(), String> {
    let link = epic_link(game)?;
    if !is_registered(EPIC_SCHEME) {
        return Err(format!(
            "Epic is not set up on this PC, so {} cannot be started from here.",
            game.name
        ));
    }
    open(&link)
}

/// The scheme of the links Epic's launcher opens.
const EPIC_SCHEME: &str = "com.epicgames.launcher";

/// The link that starts `game`. The stored id is checked again, because the
/// library is a file too.
fn epic_link(game: &Game) -> Result<String, String> {
    let id = game.source_id.as_deref().unwrap_or_default();
    let parts: Vec<&str> = id.split(':').collect();
    match parts.as_slice() {
        [namespace, item, app] if parts.iter().all(|part| discovery::epic::is_id_part(part)) => Ok(
            format!("{EPIC_SCHEME}://apps/{namespace}%3A{item}%3A{app}?action=launch&silent=true"),
        ),
        _ => Err(format!("The stored Epic id of {} is not valid", game.name)),
    }
}

/// The executable a game of no store is launched by, or why it cannot
/// be: the file must exist and be an `.exe`.
fn stored_exe(game: &Game) -> Result<&str, String> {
    let exe_path = game
        .exe_path
        .as_deref()
        .ok_or_else(|| format!("No executable path for game: {}", game.name))?;
    let path = std::path::Path::new(exe_path);
    if !path.exists() {
        return Err(format!("Executable not found: {exe_path}"));
    }
    let is_exe = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
    if !is_exe {
        return Err(format!("Invalid executable: {exe_path}"));
    }
    Ok(exe_path)
}

/// The game `game` was started as the launch `token`: record the launch, then
/// attach the session watcher. The last played time goes first because the
/// page reloads the library on the `game-finished` that ends an unwatched
/// launch.
fn after_start<R: tauri::Runtime>(app: &tauri::AppHandle<R>, game: &Game, token: u64) {
    let state = app.state::<AppState>();
    let game_id = game.id.as_str();
    record_launch(app, game_id, &game.name);
    // Attach the session watcher. Steam games are watched via Steam's own
    // running-flag (keyed by appid): authoritative, and no exe guessing. The
    // launch branch above already validated the appid is present + all-digits.
    if game.source == GameSource::Steam {
        let app_id = game.source_id.clone().unwrap_or_default();
        crate::process_watch::spawn_steam_watch(app.clone(), game_id.to_owned(), app_id, token);
    } else if game.source == GameSource::Epic
        && let Some(dir) = &game.install_dir
    {
        // The program Epic lists may only start the game, so its folder counts.
        let listed = game.exe_path.as_deref().unwrap_or_default();
        crate::process_watch::spawn_folder_watch(
            app.clone(),
            game_id.to_owned(),
            dir,
            listed,
            token,
        );
    } else {
        // Non-Steam: watch by executable name, resolving it on demand if needed.
        let mut exe_name = game.exe_name.clone();
        if exe_name.is_empty()
            && let Some(dir) = &game.install_dir
        {
            let (resolved_name, resolved_path) =
                discovery::steam::resolve_game_exe(std::path::Path::new(dir));
            exe_name = resolved_name;
            // Cache the resolved exe for next time.
            let mut launcher = state.launcher.lock();
            if let Some(g) = launcher.games.iter_mut().find(|g| g.id == game_id) {
                g.exe_name.clone_from(&exe_name);
                g.exe_path = resolved_path;
            }
            drop(launcher);
            state.save_or_notify(app, &format!("The executable found for {}", game.name));
        }
        // No process name to watch -- reset to idle (the game did launch).
        if exe_name.is_empty() {
            crate::util::log_if_err("emit game-finished", app.emit("game-finished", game_id));
            crate::process_watch::release(&state, game_id, token);
        } else {
            crate::process_watch::spawn_game_watch(
                app.clone(),
                game_id.to_owned(),
                exe_name,
                token,
            );
        }
    }
}

/// Set the last played time of `game_id`, named `name`, to now and save it.
/// The local offset cannot be read on a multi-threaded Unix process; UTC reads
/// the same to the frontend.
fn record_launch<R: tauri::Runtime>(app: &tauri::AppHandle<R>, game_id: &str, name: &str) {
    let state = app.state::<AppState>();
    {
        let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
        let mut launcher = state.launcher.lock();
        if let Some(g) = launcher.games.iter_mut().find(|g| g.id == game_id)
            && let Ok(text) = now.format(&Rfc3339)
        {
            g.last_played = Some(text);
        }
    }
    state.save_or_notify(app, &format!("The last played time of {name}"));
}

#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "a Tauri command receives its arguments by value"
)]
pub(crate) fn open_game_logs(app: tauri::AppHandle) -> Result<(), String> {
    let log_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Cannot determine log directory: {e}"))?;
    let log_path = log_dir.join("launcher.log");
    if log_path.exists() {
        app.opener()
            .open_path(log_path.to_string_lossy().as_ref(), None::<&str>)
            .map_err(|e| format!("Failed to open log: {e}"))
    } else {
        Err(format!("launcher.log not found in {}", log_dir.display()))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{merge_scan, run_scans};
    use crate::discovery::{Removes, ScanOutcome};
    use crate::models::{Game, GameSource};

    /// A Steam scan that found `games`, having read every library or not.
    pub(super) fn steam_scan(games: Vec<Game>, complete: bool) -> ScanOutcome {
        if complete {
            ScanOutcome {
                source: GameSource::Steam,
                games,
                removes: Removes::Unlisted,
                undescribed: BTreeSet::new(),
            }
        } else {
            ScanOutcome::partial(GameSource::Steam, games)
        }
    }

    fn game(id: &str, name: &str, minutes: u64) -> Game {
        Game {
            id: id.to_owned(),
            name: name.to_owned(),
            source: GameSource::Steam,
            play_time_minutes: minutes,
            last_played: Some("2026-09-15".to_owned()),
            ..Game::default()
        }
    }

    #[test]
    fn complete_scan_carries_playtime_across() {
        let stored = vec![game("steam_1", "One", 300)];
        let merged = merge_scan(
            &stored,
            vec![steam_scan(vec![game("steam_1", "One", 0)], true)],
        );
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].play_time_minutes, 300);
        assert_eq!(merged[0].last_played.as_deref(), Some("2026-09-15"));
    }

    #[test]
    fn complete_scan_drops_uninstalled_games() {
        let stored = vec![game("steam_1", "One", 300), game("steam_2", "Two", 50)];
        let merged = merge_scan(
            &stored,
            vec![steam_scan(vec![game("steam_1", "One", 0)], true)],
        );
        assert_eq!(merged.len(), 1, "a complete scan is authoritative");
        assert_eq!(merged[0].id, "steam_1");
    }

    /// A Steam scan knows nothing of other launchers: a complete one drops the
    /// Steam games it omits, never a game from another source.
    #[test]
    fn complete_scan_keeps_other_sources() {
        let mut manual = game("manual_1", "Alpha", 40);
        manual.source = GameSource::Manual;
        let mut epic = game("epic_1", "Zeta", 20);
        epic.source = GameSource::Epic;
        let stored = vec![
            manual,
            game("steam_1", "One", 300),
            game("steam_2", "Two", 50),
            epic,
        ];
        let merged = merge_scan(
            &stored,
            vec![steam_scan(vec![game("steam_1", "One", 0)], true)],
        );
        let ids: Vec<&str> = merged.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(ids, ["manual_1", "steam_1", "epic_1"], "sorted by name");
        let minutes: Vec<u64> = merged.iter().map(|g| g.play_time_minutes).collect();
        assert_eq!(minutes, [40, 300, 20]);
    }

    /// Each scan decides for its own source: one that saw everything takes out
    /// what it omits there and nothing of the other, whichever comes first.
    #[test]
    fn per_source_a_complete_scan_removes_nothing_of_the_other() {
        let stored = || {
            let mut epic = game("epic_1", "Zeta", 20);
            epic.source = GameSource::Epic;
            vec![game("steam_1", "One", 300), epic]
        };
        let saw_all = |source: GameSource| ScanOutcome {
            source,
            games: Vec::new(),
            removes: Removes::Unlisted,
            undescribed: BTreeSet::new(),
        };
        let partial = |source: GameSource| ScanOutcome::partial(source, Vec::new());
        for (label, scans, expected) in [
            ("steam alone", vec![saw_all(GameSource::Steam)], "epic_1"),
            ("epic alone", vec![saw_all(GameSource::Epic)], "steam_1"),
            (
                "steam whole, epic partial",
                vec![saw_all(GameSource::Steam), partial(GameSource::Epic)],
                "epic_1",
            ),
            (
                "steam partial, epic whole",
                vec![partial(GameSource::Steam), saw_all(GameSource::Epic)],
                "steam_1",
            ),
        ] {
            let merged = merge_scan(&stored(), scans);
            let ids: Vec<&str> = merged.iter().map(|g| g.id.as_str()).collect();
            assert_eq!(ids, [expected], "{label}");
        }
    }

    /// What the scan could only guess never replaces what a better scan stored;
    /// what it read itself does.
    #[test]
    fn kept_values_of_a_game_the_source_could_not_describe() {
        let epic = |name: &str, cover: Option<&str>, app: &str, dir: &str| Game {
            source: GameSource::Epic,
            source_id: Some(format!("ns:1:{app}")),
            cover_art_path: cover.map(str::to_owned),
            install_dir: Some(dir.to_owned()),
            ..game("epic_1", name, 0)
        };
        let stored = [Game {
            play_time_minutes: 40,
            ..epic("Title", Some("cover"), "App", "old")
        }];
        for (undescribed, name, cover, source_id) in [
            (true, "Title", Some("cover"), "ns:1:App"),
            (false, "Folder", None, "ns:1:Build"),
        ] {
            let mut scan =
                ScanOutcome::partial(GameSource::Epic, vec![epic("Folder", None, "Build", "new")]);
            if undescribed {
                scan.undescribed.insert("epic_1".to_owned());
            }
            let merged = merge_scan(&stored, vec![scan]);
            assert_eq!(merged.len(), 1);
            assert_eq!(merged[0].name, name);
            assert_eq!(merged[0].cover_art_path.as_deref(), cover);
            assert_eq!(merged[0].source_id.as_deref(), Some(source_id));
            assert_eq!(merged[0].install_dir.as_deref(), Some("new"));
            assert_eq!(merged[0].play_time_minutes, 40);
        }
    }

    /// A file other accounts may write named the game before the user's own log
    /// did: its name, cover and start link must not become the log's. Only play
    /// time, last played and unknown fields are the user's own either way.
    #[test]
    fn a_trusted_scan_keeps_no_description_from_a_shared_file() {
        let epic = |text: &str, from_shared_file: bool| Game {
            source: GameSource::Epic,
            source_id: Some(format!("ns:1:{text}")),
            cover_art_path: Some(text.to_owned()),
            from_shared_file,
            last_played: None,
            ..game("epic_1", text, 0)
        };
        for (stored_shared, listed_shared, expected) in [
            (true, false, "Listed"),
            (true, true, "Stored"),
            (false, true, "Stored"),
            (false, false, "Stored"),
        ] {
            let mut stored = epic("Stored", stored_shared);
            stored.play_time_minutes = 40;
            stored.last_played = Some("2026-09-15".to_owned());
            stored.unknown.insert("notes".to_owned(), "mine".into());
            let mut scan =
                ScanOutcome::partial(GameSource::Epic, vec![epic("Listed", listed_shared)]);
            scan.undescribed.insert("epic_1".to_owned());

            let merged = merge_scan(&[stored], vec![scan]);
            let label = format!("stored shared {stored_shared}, listed shared {listed_shared}");
            assert_eq!(merged.len(), 1, "{label}");
            let found = &merged[0];
            assert_eq!(found.name, expected, "{label}");
            assert_eq!(found.cover_art_path.as_deref(), Some(expected), "{label}");
            let source_id = format!("ns:1:{expected}");
            assert_eq!(found.source_id, Some(source_id), "{label}");
            assert_eq!(found.play_time_minutes, 40, "{label}");
            assert_eq!(found.last_played.as_deref(), Some("2026-09-15"), "{label}");
            assert_eq!(found.unknown["notes"], "mine", "{label}");
        }
    }

    /// Who vouches for a game is what the latest scan that lists it says, in
    /// both directions; one that does not list it changes nothing.
    #[test]
    fn a_scan_says_anew_who_vouches_for_a_game() {
        let epic = |from_shared_file: bool| Game {
            source: GameSource::Epic,
            from_shared_file,
            ..game("epic_1", "One", 40)
        };
        for (stored, listed, expected) in [
            (true, Some(false), false),
            (false, Some(true), true),
            (true, None, true),
            (false, None, false),
        ] {
            let found = listed.map(&epic).into_iter().collect();
            let scan = ScanOutcome::partial(GameSource::Epic, found);
            let merged = merge_scan(&[epic(stored)], vec![scan]);
            assert_eq!(merged.len(), 1);
            assert_eq!(
                merged[0].from_shared_file, expected,
                "stored {stored}, listed {listed:?}"
            );
        }
    }

    /// A scan that dies takes neither the other's games nor its own stored
    /// ones with it; only when none is left does the page hear of a failure.
    #[test]
    fn per_source_a_failed_scan_leaves_the_other_result() {
        let died = || -> ScanOutcome { panic!("a scan that dies") };
        let outcomes = tauri::async_runtime::block_on(run_scans(vec![
            ("one", Box::new(died)),
            (
                "two",
                Box::new(|| steam_scan(vec![game("steam_1", "One", 0)], true)),
            ),
        ]))
        .unwrap();
        let mut epic = game("epic_1", "Zeta", 20);
        epic.source = GameSource::Epic;
        let merged = merge_scan(&[epic], outcomes);
        let ids: Vec<&str> = merged.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(ids, ["steam_1", "epic_1"], "sorted by name");

        let none = tauri::async_runtime::block_on(run_scans(vec![("one", Box::new(died))]));
        assert!(none.is_err_and(|e| e.starts_with("Scan task failed: ")));
    }

    /// The regression that matters: a library on an unavailable drive must not
    /// erase those games or their playtime.
    #[test]
    fn partial_scan_keeps_games_it_did_not_reach() {
        let stored = vec![game("steam_1", "One", 300), game("steam_2", "Two", 50)];
        let merged = merge_scan(
            &stored,
            vec![steam_scan(vec![game("steam_1", "One", 0)], false)],
        );
        assert_eq!(merged.len(), 2, "partial scan must not drop stored games");
        let two = merged.iter().find(|g| g.id == "steam_2").unwrap();
        assert_eq!(two.play_time_minutes, 50);
    }

    /// Steam entirely unreachable: the scan is empty AND partial, which is the
    /// startup case that silently wiped the library.
    #[test]
    fn empty_partial_scan_keeps_the_whole_library() {
        let stored = vec![game("steam_1", "One", 300), game("steam_2", "Two", 50)];
        let merged = merge_scan(&stored, vec![steam_scan(Vec::new(), false)]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged.iter().map(|g| g.play_time_minutes).sum::<u64>(), 350);
    }

    #[test]
    fn empty_complete_scan_clears_the_library() {
        let stored = vec![game("steam_1", "One", 300)];
        let merged = merge_scan(&stored, vec![steam_scan(Vec::new(), true)]);
        assert!(merged.is_empty(), "a clean scan finding nothing is truth");
    }

    /// A Steam install under the temp dir with one library holding a readable
    /// manifest for app 10 and `second_manifest` as app 20's manifest.
    fn fake_steam_dir(label: &str, second_manifest: &str) -> std::path::PathBuf {
        let steam =
            std::env::temp_dir().join(format!("aigc_fake_steam_{}_{label}", std::process::id()));
        drop(std::fs::remove_dir_all(&steam));
        let apps = steam.join("steamapps");
        std::fs::create_dir_all(&apps).unwrap();
        let library = steam.display().to_string().replace('\\', "\\\\");
        std::fs::write(
            apps.join("libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{library}\"\n\t}}\n}}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            apps.join("appmanifest_10.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"10\"\n\t\"installdir\"\t\t\"Ten\"\n\t\"name\"\t\t\"Ten\"\n}\n",
        )
        .unwrap();
        std::fs::write(apps.join("appmanifest_20.acf"), second_manifest).unwrap();
        steam
    }

    /// Scan the fake install and fold the result into a library where both
    /// games already have playtime.
    fn scan_over_stored(steam: &std::path::Path) -> Vec<Game> {
        let outcome = crate::discovery::steam::scan_steam_dir(
            &steamlocate::SteamDir::from_dir(steam).unwrap(),
        );
        let stored = vec![
            game("steam_10", "Ten", 300),
            game("steam_20", "Twenty", 5000),
        ];
        let merged = merge_scan(&stored, vec![outcome]);
        drop(std::fs::remove_dir_all(steam));
        merged
    }

    /// A manifest Steam is rewriting, or one truncated by a crash, cannot be
    /// read: that game is still installed, so its playtime must survive.
    #[test]
    fn unreadable_manifest_keeps_the_stored_game() {
        let merged = scan_over_stored(&fake_steam_dir("unreadable", ""));
        let twenty = merged.iter().find(|g| g.id == "steam_20");
        assert_eq!(
            twenty.map(|g| g.play_time_minutes),
            Some(5000),
            "a game with an unreadable manifest lost its playtime: {merged:?}"
        );
    }

    /// Steam writes a manifest without a name for a queued install.
    #[test]
    fn nameless_manifest_keeps_the_stored_game() {
        let nameless =
            "\"AppState\"\n{\n\t\"appid\"\t\t\"20\"\n\t\"installdir\"\t\t\"Twenty\"\n}\n";
        let merged = scan_over_stored(&fake_steam_dir("nameless", nameless));
        let twenty = merged.iter().find(|g| g.id == "steam_20");
        assert_eq!(
            twenty.map(|g| g.play_time_minutes),
            Some(5000),
            "a game with a nameless manifest lost its playtime: {merged:?}"
        );
    }

    /// A scan rebuilds each Steam game it finds; a field a newer build stored
    /// on that game must come through the rebuild.
    #[test]
    fn scan_keeps_fields_this_build_does_not_know() {
        let twenty = "\"AppState\"\n{\n\t\"appid\"\t\t\"20\"\n\t\"installdir\"\t\t\"Twenty\"\n\t\"name\"\t\t\"Twenty\"\n}\n";
        let steam = fake_steam_dir("unknown_fields", twenty);
        let outcome = crate::discovery::steam::scan_steam_dir(
            &steamlocate::SteamDir::from_dir(&steam).unwrap(),
        );
        drop(std::fs::remove_dir_all(&steam));
        let stored: Vec<Game> = serde_json::from_str(
            r#"[{"id":"steam_10","name":"Ten","source":"steam","source_id":"10","play_time_minutes":300,"notes":"my notes"}]"#,
        )
        .unwrap();
        let merged = merge_scan(&stored, vec![outcome]);
        let ten = merged.iter().find(|g| g.id == "steam_10").unwrap();
        let saved = serde_json::to_value(ten).unwrap();
        println!("after the scan: {saved}");
        assert_eq!(saved["notes"], "my notes", "lost in the scan: {saved}");
        assert_eq!(saved["play_time_minutes"], 300);
    }
}

#[cfg(test)]
mod event_order_tests {
    use tauri::{Listener as _, Manager as _};

    use super::after_start;
    use crate::models::{Game, GameSource};
    use crate::state::AppState;

    /// A launched game with no process to watch tells the page it ended; the
    /// page then reloads the library, so the last played time must be in the
    /// state by then.
    #[test]
    fn game_finished_follows_the_last_played_time() {
        let dir =
            std::env::temp_dir().join(format!("aigc_launcher_event_order_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("launcher-state.json");
        std::fs::write(
            &path,
            r#"{"games":[{"id":"g1","name":"Foo","source":"manual"}],"settings":{}}"#,
        )
        .unwrap();
        let app = tauri::test::mock_app();
        app.manage(AppState::load(path));
        let handle = app.handle().clone();
        let seen = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
        let record = std::sync::Arc::clone(&seen);
        app.listen_any("game-finished", move |_| {
            let launcher = handle.state::<AppState>().launcher.lock().games[0]
                .last_played
                .clone();
            record.lock().push(launcher);
        });
        let token = crate::process_watch::reserve(&app.state::<AppState>(), "g1").unwrap();
        let game = Game {
            id: "g1".to_owned(),
            name: "Foo".to_owned(),
            source: GameSource::Manual,
            ..Game::default()
        };

        after_start(app.handle(), &game, token);
        drop(std::fs::remove_dir_all(&dir));

        let seen = std::mem::take(&mut *seen.lock());
        assert_eq!(seen.len(), 1, "game-finished was not emitted once");
        assert!(
            seen[0].is_some(),
            "the page reloads before the last played time is set"
        );
        assert!(app.state::<AppState>().active_sessions.lock().is_empty());
    }
}

#[cfg(test)]
mod launch_refusal_tests {
    use tauri::Manager as _;

    use super::{launch_game, stored_exe};
    use crate::models::Game;
    use crate::process_watch::Session;
    use crate::state::AppState;

    /// A mock app whose library is `games`. It has no opener, so a launch that
    /// got past its refusals would panic, not start anything.
    pub(super) fn library(
        dir: &std::path::Path,
        games: &serde_json::Value,
    ) -> tauri::App<impl tauri::Runtime> {
        let path = dir.join("launcher-state.json");
        let text = serde_json::json!({ "games": games, "settings": {} }).to_string();
        std::fs::write(&path, text).unwrap();
        let app = tauri::test::mock_app();
        app.manage(AppState::load(path));
        app
    }

    pub(super) fn fresh_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aigc_launch_refusal_{}_{label}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Each refusal says why, leaves the game free to be launched again and
    /// does not count as a launch.
    #[test]
    fn a_refused_launch_can_be_tried_again() {
        let dir = fresh_dir("again");
        let notes = dir.join("notes.txt");
        std::fs::write(&notes, "").unwrap();
        let missing = dir.join("missing.exe");
        let games = serde_json::json!([
            { "id": "no-app-id", "name": "One", "source": "steam" },
            { "id": "empty-app-id", "name": "Two", "source": "steam", "source_id": "" },
            { "id": "odd-app-id", "name": "Three", "source": "steam", "source_id": "1/x" },
            { "id": "no-exe", "name": "Four", "source": "manual" },
            { "id": "missing-exe", "name": "Five", "source": "manual", "exe_path": missing },
            { "id": "not-an-exe", "name": "Six", "source": "manual", "exe_path": notes },
        ]);
        let app = library(&dir, &games);
        for (id, reason) in [
            ("unknown", "Game not found: unknown".to_owned()),
            ("no-app-id", "Missing Steam app ID for game: One".to_owned()),
            ("empty-app-id", "Invalid source_id: ".to_owned()),
            ("odd-app-id", "Invalid source_id: 1/x".to_owned()),
            ("no-exe", "No executable path for game: Four".to_owned()),
            (
                "missing-exe",
                format!("Executable not found: {}", missing.display()),
            ),
            (
                "not-an-exe",
                format!("Invalid executable: {}", notes.display()),
            ),
        ] {
            let launched =
                tauri::async_runtime::block_on(launch_game(id.to_owned(), app.handle().clone()));
            assert_eq!(launched, Err(reason), "{id}");
            let state = app.state::<AppState>();
            assert!(
                state.active_sessions.lock().is_empty(),
                "{id}: still counted as launching"
            );
            let played = state
                .launcher
                .lock()
                .games
                .iter()
                .any(|g| g.last_played.is_some());
            assert!(!played, "{id}: a refused launch counted as played");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A library that names a bad id for an Epic game opens nothing, and the
    /// game can be launched again.
    #[test]
    fn epic_start_of_a_damaged_id_can_be_tried_again() {
        let dir = fresh_dir("epic");
        let games = serde_json::json!([
            { "id": "epic_a", "name": "One", "source": "epic", "source_id": "ns:a/../b:App" },
            { "id": "epic_b", "name": "Two", "source": "epic" },
        ]);
        let app = library(&dir, &games);
        for (id, name) in [("epic_a", "One"), ("epic_b", "Two")] {
            let launched =
                tauri::async_runtime::block_on(launch_game(id.to_owned(), app.handle().clone()));
            assert_eq!(
                launched,
                Err(format!("The stored Epic id of {name} is not valid"))
            );
            assert!(app.state::<AppState>().active_sessions.lock().is_empty());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Windows does not care about the case of a file name, so neither may the
    /// check that a game's file is a program.
    #[test]
    fn an_exe_named_in_capitals_can_be_launched() {
        let dir = fresh_dir("capitals");
        for (name, program) in [
            ("one.exe", true),
            ("TWO.EXE", true),
            ("exe", false),
            ("three.exe.txt", false),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, "").unwrap();
            let game = Game {
                exe_path: Some(path.display().to_string()),
                ..Game::default()
            };
            let exe = stored_exe(&game);
            println!(
                "{name}: {}",
                if exe.is_ok() { "a program" } else { "refused" }
            );
            assert_eq!(exe.is_ok(), program, "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A second launch of a running game leaves its session, and so the play
    /// time it will book, alone.
    #[test]
    fn a_running_game_is_not_launched_again() {
        let dir = fresh_dir("running");
        let games = serde_json::json!([{ "id": "g1", "name": "Foo", "source": "manual" }]);
        let app = library(&dir, &games);
        let state = app.state::<AppState>();
        state
            .active_sessions
            .lock()
            .insert("g1".to_owned(), Session::running());

        let launched =
            tauri::async_runtime::block_on(launch_game("g1".to_owned(), app.handle().clone()));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(launched, Err("This game is already running".to_owned()));
        assert!(
            state.active_sessions.lock().contains_key("g1"),
            "the running session was dropped"
        );
    }
}

#[cfg(test)]
mod found_program_tests {
    use super::after_start;
    use super::launch_refusal_tests::{fresh_dir, library};
    use crate::state::AppState;
    use tauri::Manager as _;

    /// The program found when a game is launched is remembered for that game,
    /// and no other game is pointed at it.
    #[test]
    fn the_program_found_at_launch_is_kept_for_its_game() {
        let dir = fresh_dir("found");
        let folder = dir.join("two");
        std::fs::create_dir(&folder).unwrap();
        // No process has this name, so the watcher finds nothing to watch.
        let program = folder.join("aigc_found_program_test.exe");
        std::fs::write(&program, "x").unwrap();
        let games = serde_json::json!([
            { "id": "g1", "name": "One", "source": "manual" },
            { "id": "g2", "name": "Two", "source": "manual", "install_dir": folder },
        ]);
        let app = library(&dir, &games);
        let state = app.state::<AppState>();
        let launched = state.launcher.lock().games[1].clone();
        let token = crate::process_watch::reserve(&state, "g2").unwrap();

        after_start(app.handle(), &launched, token);
        // The watcher sees its launch gone and stops.
        crate::process_watch::release(&state, "g2", token);
        std::fs::remove_dir_all(&dir).unwrap();

        let programs: Vec<_> = state
            .launcher
            .lock()
            .games
            .iter()
            .map(|g| (g.exe_name.clone(), g.exe_path.clone()))
            .collect();
        assert_eq!(
            programs,
            [
                (String::new(), None),
                (
                    "aigc_found_program_test.exe".to_owned(),
                    Some(program.display().to_string())
                ),
            ]
        );
    }
}

#[cfg(test)]
mod epic_start_tests {
    use super::{epic_link, start_epic_game};
    use crate::models::{Game, GameSource};

    fn epic_game(source_id: Option<&str>) -> Game {
        Game {
            name: "Foo".to_owned(),
            source: GameSource::Epic,
            source_id: source_id.map(str::to_owned),
            exe_path: Some(r"C:\Games\Foo\Start.exe".to_owned()),
            ..Game::default()
        }
    }

    const LINK: &str =
        "com.epicgames.launcher://apps/ns-1%3Aitem_2%3AApp.3?action=launch&silent=true";

    /// Only ids that need no escaping, and exactly three of them, make a link.
    #[test]
    fn epic_link_takes_checked_parts_only() {
        let link = epic_link(&epic_game(Some("ns-1:item_2:App.3")));
        assert_eq!(link.as_deref(), Ok(LINK));

        let refused = Err("The stored Epic id of Foo is not valid".to_owned());
        assert_eq!(epic_link(&epic_game(None)), refused);
        for id in ["", "ns", "ns:item", "ns:item:App:more", "::"] {
            assert_eq!(epic_link(&epic_game(Some(id))), refused, "{id}");
        }
        let long = "a".repeat(101);
        for bad in [
            "",
            "a\"b",
            "a b",
            "a%b",
            "a/b",
            "..",
            "a?b",
            "a&b",
            long.as_str(),
        ] {
            for id in [
                format!("{bad}:item:App"),
                format!("ns:{bad}:App"),
                format!("ns:item:{bad}"),
            ] {
                assert_eq!(epic_link(&epic_game(Some(&id))), refused, "{id}");
            }
        }
    }

    /// The link is the only way a game of Epic's is started. Where nothing
    /// opens such links the user learns why, and nothing is opened.
    #[test]
    fn epic_start_opens_the_link_or_nothing() {
        for (source_id, registered, opened, result) in [
            ("ns-1:item_2:App.3", true, vec![LINK], Ok(())),
            (
                "ns-1:item_2:App.3",
                false,
                vec![],
                Err("Epic is not set up on this PC, so Foo cannot be started from here."),
            ),
            (
                "ns-1:item 2:App.3",
                true,
                vec![],
                Err("The stored Epic id of Foo is not valid"),
            ),
        ] {
            let mut seen = Vec::new();
            let started = start_epic_game(
                &epic_game(Some(source_id)),
                |scheme| {
                    assert_eq!(scheme, "com.epicgames.launcher");
                    registered
                },
                |link| {
                    seen.push(link.to_owned());
                    Ok(())
                },
            );
            assert_eq!(seen, opened, "{source_id}, registered: {registered}");
            assert_eq!(started, result.map_err(str::to_owned));
        }
        let failed = start_epic_game(
            &epic_game(Some("ns:item:App")),
            |_| true,
            |_| Err("Failed to launch: no".to_owned()),
        );
        assert_eq!(failed, Err("Failed to launch: no".to_owned()));
    }
}

#[cfg(windows)]
#[cfg(test)]
mod epic_watch_tests {
    use std::time::Duration;

    use tauri::{Listener as _, Manager as _};

    use super::after_start;
    use super::launch_refusal_tests::{fresh_dir, library};
    use crate::process_watch::stand_in::StandIn;
    use crate::state::AppState;

    /// The program Epic lists is gone already; another one of the folder is
    /// the game, and the page hears that it runs.
    #[test]
    fn an_epic_game_is_found_by_its_folder() {
        let dir = fresh_dir("epic_watch");
        let folder = dir.join("foo");
        let mut playing = StandIn::start(&folder, "Play.exe", 60);
        let games = serde_json::json!([{
            "id": "epic_a", "name": "Foo", "source": "epic", "exe_name": "Start.exe",
            "exe_path": folder.join("Start.exe"), "install_dir": folder,
        }]);
        let app = library(&dir, &games);
        let (linked, heard) = std::sync::mpsc::channel();
        app.listen_any("game-linked", move |event| {
            drop(linked.send(event.payload().to_owned()));
        });
        let state = app.state::<AppState>();
        let game = state.launcher.lock().games[0].clone();
        let token = crate::process_watch::reserve(&state, "epic_a").unwrap();

        after_start(app.handle(), &game, token);
        let heard = heard.recv_timeout(Duration::from_secs(30));
        // The watcher finds its launch gone and books nothing.
        crate::process_watch::release(&state, "epic_a", token);
        playing.stop();
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(heard.as_deref(), Ok(r#""epic_a""#));
    }
}

#[cfg(test)]
mod failed_save_tests {
    use super::tests::steam_scan;
    use super::{record_launch, store_scan};
    use crate::state::tests::failing_saves;
    use std::time::Duration;

    const ONE_GAME: &str =
        r#"{"games":[{"id":"g1","name":"Foo","source":"manual"}],"settings":{}}"#;

    /// The library a scan found is shown, and the page learns it was not saved.
    #[test]
    fn a_failed_scan_save_reaches_the_page() {
        let saves = failing_saves("scan", ONE_GAME);

        let games = store_scan(saves.app.handle(), vec![steam_scan(Vec::new(), true)]);

        assert_eq!(games.len(), 1, "a manual game is kept by every scan");
        let reported = saves.reported.recv_timeout(Duration::from_secs(5));
        println!("reported: {reported:?}");
        assert!(
            reported.is_ok_and(
                |message| message.starts_with("The scanned library could not be saved: ")
            ),
            "the page was not told the scan was not saved"
        );
    }

    #[test]
    fn a_failed_last_played_save_reaches_the_page() {
        let saves = failing_saves("launch", ONE_GAME);

        record_launch(saves.app.handle(), "g1", "Foo");

        let reported = saves.reported.recv_timeout(Duration::from_secs(5));
        println!("reported: {reported:?}");
        assert!(
            reported
                .is_ok_and(|message| message
                    .starts_with("The last played time of Foo could not be saved: ")),
            "the page was not told the launch was not saved"
        );
    }
}
