use std::collections::BTreeMap;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use parking_lot::Mutex;

use crate::models::{GamePrefs, LauncherSettings, LauncherState};

/// Reads of the state file, in total, before it counts as unreadable: about a
/// second, for a scanner that holds the file open without read sharing.
pub(crate) const READ_ATTEMPTS: u32 = 5;
pub(crate) const READ_RETRY_DELAY: Duration = Duration::from_millis(200);
/// The event that carries a failed save's message to the main window, which
/// shows it as a notice.
pub(crate) const SAVE_FAILED: &str = "state-save-failed";
/// Backups go to `.json.bak`, then `.json.bak.1` ... `.json.bak.<this>`.
const MAX_BACKUP_SUFFIX: u32 = 99;

pub(crate) struct AppState {
    pub launcher: Mutex<LauncherState>,
    pub state_path: PathBuf,
    /// Game ids with an active play session (a launch or a running process
    /// being watched). Guards against launching the same game twice.
    pub active_sessions: Mutex<BTreeMap<String, crate::process_watch::Session>>,
    /// Serializes `save()` so the watcher thread and command threads cannot
    /// interleave writes to the shared temp file.
    save_lock: Mutex<()>,
    /// Why this run must not write the state file: set when the file found at
    /// load was neither fully loaded nor preserved. `None` means writable.
    load_error: Option<String>,
    /// Whether the settings in memory are the user's: the file was absent, or
    /// every value in its `settings` was read.
    settings_read: bool,
    /// What the main window tells the user once about a library file that was
    /// not fully read but kept in a backup; taken by the first `health()`.
    notice: Mutex<Option<String>>,
}

/// What the main window learns about the library file at start, as sent over
/// IPC.
#[derive(Debug, serde::Serialize)]
pub(crate) struct StateHealth {
    /// Why nothing is saved this run, or `None` when the state is writable.
    pub read_only: Option<String>,
    /// A notice that part or all of the file could not be read and where its
    /// copy was kept; given once per run.
    pub notice: Option<String>,
}

/// The result of reading the state file at start.
struct Loaded {
    state: LauncherState,
    /// See `AppState::load_error`.
    load_error: Option<String>,
    /// See `AppState::settings_read`.
    settings_read: bool,
    /// See `AppState::notice`.
    notice: Option<String>,
}

impl AppState {
    pub(crate) fn load(state_path: PathBuf) -> Self {
        // Recover from an interrupted atomic write (a .tmp left behind), but
        // only over a state file that is really absent. `Path::exists()` is
        // false for any metadata error too, and renaming over a file that is
        // merely unreadable would destroy it.
        let tmp_path = state_path.with_extension("json.tmp");
        let probe = std::fs::metadata(&state_path);
        // Through the writes' retries: a scanner holding the `.tmp` for a
        // moment must not make the whole run read-only.
        let promoted = if should_promote_tmp(probe.err().map(|e| e.kind()), tmp_path.exists()) {
            rename_with_retry(
                &tmp_path,
                &state_path,
                READ_ATTEMPTS,
                READ_RETRY_DELAY,
                |from, to| std::fs::rename(from, to),
                |attempt, e| {
                    tracing::warn!(
                        "Recovering {} failed (attempt {attempt} of {READ_ATTEMPTS}): {e}",
                        tmp_path.display()
                    );
                },
            )
        } else {
            Ok(())
        };

        let loaded = match promoted {
            Ok(()) => read_state(&state_path),
            // The `.tmp` is then the only copy of the library: reading on would
            // find no state file and start an empty, writable library whose
            // first save truncates that `.tmp`.
            Err(e) => Loaded {
                state: LauncherState::default(),
                load_error: Some(format!(
                    "could not recover the interrupted state write {}: {e}",
                    tmp_path.display()
                )),
                settings_read: false,
                notice: None,
            },
        };
        if let Some(reason) = &loaded.load_error {
            tracing::error!("Launcher state is read-only this run: {reason}");
        }
        Self {
            launcher: Mutex::new(loaded.state),
            state_path,
            active_sessions: Mutex::new(BTreeMap::new()),
            save_lock: Mutex::new(()),
            load_error: loaded.load_error,
            settings_read: loaded.settings_read,
            notice: Mutex::new(loaded.notice),
        }
    }

    /// Why saving is refused this run, or `None` when the state is writable.
    pub(crate) fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    /// The state file's health for the main window. The notice is handed out
    /// once, so it is shown once per run.
    pub(crate) fn health(&self) -> StateHealth {
        StateHealth {
            read_only: self.load_error.clone(),
            notice: self.notice.lock().take(),
        }
    }

    /// The launch-on-startup value to apply to the OS at start, or `None` to
    /// leave the autostart entry alone: the settings in memory are then not
    /// the user's, and applying them would delete an entry the user asked for.
    pub(crate) fn autostart_setting(&self) -> Option<bool> {
        if self.load_error.is_some() || !self.settings_read {
            return None;
        }
        Some(self.launcher.lock().settings.launch_on_startup)
    }

    pub(crate) fn save(&self) -> Result<(), String> {
        // Read-only: the file on disk was neither fully loaded nor preserved,
        // so anything written now would replace data this run never saw.
        if let Some(reason) = self.load_error() {
            return Err(reason.to_owned());
        }
        // Serialize concurrent saves so they cannot clobber each other's temp file.
        let _write = self.save_lock.lock();
        // Clone state and drop lock before file I/O
        let state = self.launcher.lock().clone();
        let json = serde_json::to_string_pretty(&state).map_err(|e| e.to_string())?;
        // Atomic write: write to temp file, flush it to disk, then rename.
        // Without the fsync the rename can commit while the tmp file's data is
        // still dirty, so a power loss leaves a directory entry pointing at
        // unwritten bytes -- and the next start would back that garbage up as
        // the "last good" copy.
        let tmp_path = self.state_path.with_extension("json.tmp");
        {
            let mut file = std::fs::File::create(&tmp_path).map_err(|e| e.to_string())?;
            file.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
            file.sync_all().map_err(|e| e.to_string())?;
        }
        rename_with_retry(
            &tmp_path,
            &self.state_path,
            READ_ATTEMPTS,
            READ_RETRY_DELAY,
            |from, to| std::fs::rename(from, to),
            |attempt, e| {
                tracing::warn!(
                    "Replacing {} failed (attempt {attempt} of {READ_ATTEMPTS}): {e}",
                    self.state_path.display()
                );
            },
        )
        .map_err(|e| e.to_string())
    }

    /// Save, and when that fails after its retries tell the main window what
    /// was not saved -- `lost`, for the user, as "The play time of X". A
    /// read-only run is not reported again: its banner already says nothing is
    /// saved.
    pub(crate) fn save_or_notify<R: tauri::Runtime>(&self, app: &tauri::AppHandle<R>, lost: &str) {
        use tauri::Emitter as _;

        let Err(e) = self.save() else {
            return;
        };
        let message = format!("{lost} could not be saved: {e}");
        tracing::error!("{message}");
        if self.load_error.is_none() {
            crate::util::log_if_err("emit state-save-failed", app.emit(SAVE_FAILED, message));
        }
    }

    /// A copy of the values stored for the game `key`; the defaults when
    /// nothing is stored for it.
    pub(crate) fn game_prefs(&self, key: &str) -> GamePrefs {
        self.launcher
            .lock()
            .game_prefs
            .get(key)
            .cloned()
            .unwrap_or_default()
    }

    /// The one write path for a settings setter. Refuses in read-only mode
    /// before changing memory, so a refused value is never in effect; else
    /// applies `edit` in one lock hold, releases it and saves.
    pub(crate) fn edit_settings(
        &self,
        edit: impl FnOnce(&mut LauncherSettings),
    ) -> Result<(), String> {
        if let Some(reason) = self.load_error() {
            return Err(reason.to_owned());
        }
        edit(&mut self.launcher.lock().settings);
        self.save()
    }
}

/// Read the state file and decide whether this run may write it: the state to
/// run on, the reason when the file must be left alone, whether every setting
/// was read, and the notice for a file kept in a backup.
///
/// Writable: parsed with nothing dropped; absent; or corrupt / partly
/// unreadable with its bytes now in a backup. Read-only: unreadable after every
/// retry, or corrupt / partly unreadable with no backup written.
fn read_state(state_path: &Path) -> Loaded {
    let contents = match read_state_file(state_path) {
        Ok(contents) => contents,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Loaded {
                state: LauncherState::default(),
                load_error: None,
                settings_read: true,
                notice: None,
            };
        }
        Err(e) => {
            return Loaded {
                state: LauncherState::default(),
                load_error: Some(format!("could not read {}: {e}", state_path.display())),
                settings_read: false,
                notice: None,
            };
        }
    };
    // The backups below keep the file's own bytes.
    match parse_state(&contents) {
        Ok((text, state)) => keep_readable(state_path, &contents, text, state),
        Err(parse_error) => start_empty(state_path, &contents, &parse_error),
    }
}

/// The run on a state file that parsed as `text` into `state`: writable when
/// nothing was dropped, else only with the file's `contents` in a backup.
fn keep_readable(state_path: &Path, contents: &[u8], text: &str, state: LauncherState) -> Loaded {
    // One malformed game, per-game entry or setting is dropped rather
    // than failing the whole file, so a parse can succeed and still
    // lose data.
    let dropped = dropped_entries(text, &state);
    let settings_read =
        serde_json::from_str(text).is_ok_and(|raw| dropped_settings(&raw, &state.settings) == 0);
    if dropped == 0 {
        return Loaded {
            state,
            load_error: None,
            settings_read,
            notice: None,
        };
    }
    tracing::warn!("{dropped} unreadable entries in {}", state_path.display());
    let (load_error, notice) = match back_up(state_path, contents) {
        Ok(kept) => {
            log_kept_state(&kept);
            (
                None,
                Some(format!(
                    "Part of your game library file could not be read and was left out. \
                     A copy of the file was kept at {}.",
                    kept.path.display()
                )),
            )
        }
        Err(e) => (
            Some(format!(
                "{dropped} entries in {} could not be read, and it could not be backed up: {e}",
                state_path.display()
            )),
            None,
        ),
    };
    Loaded {
        state,
        load_error,
        settings_read,
        notice,
    }
}

/// The run on a corrupt state file: an empty library, writable only with the
/// file's `contents` in a backup.
fn start_empty(state_path: &Path, contents: &[u8], parse_error: &str) -> Loaded {
    tracing::error!(
        "Corrupt launcher state at {}: {parse_error}",
        state_path.display()
    );
    let (load_error, notice) = match back_up(state_path, contents) {
        Ok(kept) => {
            log_kept_state(&kept);
            (
                None,
                Some(format!(
                    "Your game library file could not be read, so the launcher started \
                     with an empty library. A copy of the file was kept at {}.",
                    kept.path.display()
                )),
            )
        }
        Err(e) => (
            Some(format!(
                "{} is not valid ({parse_error}), and it could not be backed up: {e}",
                state_path.display()
            )),
            None,
        ),
    };
    Loaded {
        state: LauncherState::default(),
        load_error,
        settings_read: false,
        notice,
    }
}

/// The state file's JSON text and the state it holds. A UTF-8 byte order
/// mark, as some Windows editors write, is not JSON and is skipped; bytes that
/// are not UTF-8 (an editor's UTF-16 save) fail like JSON that does not parse.
fn parse_state(contents: &[u8]) -> Result<(&str, LauncherState), String> {
    let unmarked = contents.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(contents);
    let text = std::str::from_utf8(unmarked).map_err(|e| e.to_string())?;
    let state = serde_json::from_str(text).map_err(|e| e.to_string())?;
    Ok((text, state))
}

/// The state file's bytes, read with retries, each retry logged.
fn read_state_file(state_path: &Path) -> std::io::Result<Vec<u8>> {
    read_with_retry(
        state_path,
        READ_ATTEMPTS,
        READ_RETRY_DELAY,
        |path| std::fs::read(path),
        |attempt, e| {
            tracing::warn!(
                "Reading {} failed (attempt {attempt} of {READ_ATTEMPTS}): {e}",
                state_path.display()
            );
        },
    )
}

/// Call `read` up to `attempts` times, `delay` apart, until it succeeds or
/// fails with `NotFound` or `InvalidData` -- an absent file will not appear by
/// waiting, nor will bytes that are not text become text, but a lock held by
/// another process usually goes away. `on_retry` hears each failed attempt
/// that will be tried again, with its number; logging is the caller's, so each
/// store words its own lines.
pub(crate) fn read_with_retry<T>(
    path: &Path,
    attempts: u32,
    delay: Duration,
    mut read: impl FnMut(&Path) -> std::io::Result<T>,
    on_retry: impl FnMut(u32, &std::io::Error),
) -> std::io::Result<T> {
    retry(attempts, delay, || read(path), on_retry)
}

/// Rename `from` over `to` with `read_with_retry`'s policy: the rename that
/// ends an atomic write fails while another program has the target open
/// without delete sharing, which usually lets go within the retry window.
/// The last error is returned.
pub(crate) fn rename_with_retry(
    from: &Path,
    to: &Path,
    attempts: u32,
    delay: Duration,
    mut rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    on_retry: impl FnMut(u32, &std::io::Error),
) -> std::io::Result<()> {
    retry(attempts, delay, || rename(from, to), on_retry)
}

/// The loop both retrying helpers share; see `read_with_retry`.
fn retry<T>(
    attempts: u32,
    delay: Duration,
    mut op: impl FnMut() -> std::io::Result<T>,
    mut on_retry: impl FnMut(u32, &std::io::Error),
) -> std::io::Result<T> {
    let mut attempt = 1;
    loop {
        match op() {
            Err(e)
                if !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidData)
                    && attempt < attempts =>
            {
                on_retry(attempt, &e);
                std::thread::sleep(delay);
                attempt += 1;
            }
            result => return result,
        }
    }
}

/// Whether a leftover `.tmp` may become the state file: only when probing the
/// state file said it does not exist. Any other probe error means a file may be
/// there that could not be read.
pub(crate) const fn should_promote_tmp(state_error: Option<ErrorKind>, tmp_exists: bool) -> bool {
    tmp_exists && matches!(state_error, Some(ErrorKind::NotFound))
}

/// Entries the load dropped as unreadable: the file's `games` beyond the loaded
/// games, plus its `game_prefs` entries beyond the loaded ones, plus its
/// unreadable settings, where a `games`, `game_prefs` or `settings` of the
/// wrong kind counts as one.
fn dropped_entries(contents: &str, state: &LauncherState) -> usize {
    let Ok(raw) = serde_json::from_str::<serde_json::Value>(contents) else {
        return 0;
    };
    let games = raw.get("games").map_or(0, |value| {
        value
            .as_array()
            .map_or(1, |entries| entries.len().saturating_sub(state.games.len()))
    });
    let prefs = raw.get("game_prefs").map_or(0, |value| {
        value.as_object().map_or(1, |entries| {
            entries.len().saturating_sub(state.game_prefs.len())
        })
    });
    games + prefs + dropped_settings(&raw, &state.settings)
}

/// Values in the file's `settings` that did not load: each one whose loaded
/// value differs from the file's, or one for a `settings` that is not an object.
fn dropped_settings(raw: &serde_json::Value, settings: &LauncherSettings) -> usize {
    let Some(stored) = raw.get("settings") else {
        return 0;
    };
    let Some(stored) = stored.as_object() else {
        return 1;
    };
    let loaded = serde_json::to_value(settings).unwrap_or_default();
    stored
        .iter()
        .filter(|&(key, value)| loaded.get(key) != Some(value))
        .count()
}

/// Write `bytes` -- what the load already read, never a second read of a file
/// that may not be readable -- to a backup name that does not exist yet:
/// `.json.bak`, else the first free `.json.bak.1` ... `.json.bak.99`. Never
/// replaces an existing file, which may be the only copy of an older library.
/// A backup that already holds these bytes is reused: a file nothing has saved
/// since is met again on every start, and a copy per start would use up every
/// name and leave the next start read-only. Logs nothing: the caller words the
/// line for its own store.
pub(crate) fn back_up(state_path: &Path, bytes: &[u8]) -> std::io::Result<Backup> {
    let backup_name = |n: u32| {
        if n == 0 {
            state_path.with_extension("json.bak")
        } else {
            state_path.with_extension(format!("json.bak.{n}"))
        }
    };
    if let Some(kept) = (0..=MAX_BACKUP_SUFFIX)
        .map(backup_name)
        .find(|candidate| std::fs::read(candidate).is_ok_and(|kept| kept == bytes))
    {
        return Ok(Backup {
            path: kept,
            reused: true,
        });
    }
    let mut last_error = None;
    for n in 0..=MAX_BACKUP_SUFFIX {
        let candidate = backup_name(n);
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => file,
            Err(e) => {
                last_error = Some(e);
                continue;
            }
        };
        if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
            drop(file);
            crate::util::log_if_err(
                "remove the incomplete backup",
                std::fs::remove_file(&candidate),
            );
            return Err(e);
        }
        return Ok(Backup {
            path: candidate,
            reused: false,
        });
    }
    Err(last_error.unwrap_or_else(|| std::io::Error::other("no backup name was tried")))
}

/// A copy `back_up` holds: its path, and whether an earlier copy with the same
/// bytes was found there instead of a new one being written.
pub(crate) struct Backup {
    pub(crate) path: PathBuf,
    pub(crate) reused: bool,
}

/// The launcher state's line for a copy `back_up` holds.
fn log_kept_state(kept: &Backup) {
    if kept.reused {
        tracing::info!(
            "The launcher state is already kept at {}",
            kept.path.display()
        );
    } else {
        tracing::warn!(
            "Kept a copy of the launcher state at {}",
            kept.path.display()
        );
    }
}

/// Open `path` the way a scanner or backup tool does -- sharing read and write
/// but not delete, so a rename over it fails -- and let go after `hold`. The
/// tests of every store that writes through `rename_with_retry` share it.
#[cfg(all(test, windows))]
pub(crate) fn hold_without_delete_sharing(
    path: &Path,
    hold: Duration,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2;

    let reader = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ_WRITE)
        .open(path)?;
    Ok(std::thread::spawn(move || {
        std::thread::sleep(hold);
        drop(reader);
    }))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::models::{Game, GameSource};
    use crate::placement::{MonitorArea, OverlayPlacement, Placed, PlacedFrom, Rect, place};
    use std::path::Path;

    /// A mock app whose state loaded writable, and whose every later save
    /// fails past its retries: a folder now stands where the state file was.
    pub(crate) struct FailingSaves {
        pub app: tauri::App<tauri::test::MockRuntime>,
        /// Every failed-save message the app emitted to the page.
        pub reported: std::sync::mpsc::Receiver<String>,
        dir: PathBuf,
    }

    impl Drop for FailingSaves {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.dir));
        }
    }

    pub(crate) fn failing_saves(label: &str, json: &str) -> FailingSaves {
        use tauri::{Listener as _, Manager as _};

        let dir = std::env::temp_dir().join(format!(
            "aigc_launcher_failing_saves_{}_{label}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("launcher-state.json");
        std::fs::write(&path, json).unwrap();
        let state = AppState::load(path.clone());
        assert_eq!(state.load_error(), None);
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(path.join("in-the-way")).unwrap();

        let app = tauri::test::mock_app();
        app.manage(state);
        let (tx, reported) = std::sync::mpsc::channel();
        app.listen_any(SAVE_FAILED, move |event| {
            drop(tx.send(serde_json::from_str::<String>(event.payload()).unwrap_or_default()));
        });
        FailingSaves { app, reported, dir }
    }

    /// Unique temp path per test (process id + label) so parallel tests
    /// never collide on the same file. Cleans any leftover first.
    fn temp_state_path(label: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "aigc_launcher_state_{}_{label}.json",
            std::process::id()
        ));
        cleanup(&p);
        p
    }

    fn cleanup(path: &Path) {
        drop(std::fs::remove_file(path));
        drop(std::fs::remove_dir(path));
        drop(std::fs::remove_file(path.with_extension("json.tmp")));
        for name in backup_names(path) {
            drop(std::fs::remove_file(&name));
            drop(std::fs::remove_dir(&name));
        }
    }

    /// `.json.bak`, then `.json.bak.1` ... `.json.bak.99`.
    fn backup_names(path: &Path) -> Vec<PathBuf> {
        std::iter::once(path.with_extension("json.bak"))
            .chain((1..=99).map(|n| path.with_extension(format!("json.bak.{n}"))))
            .collect()
    }

    /// A directory at every backup name, so no backup can be written.
    fn occupy_every_backup_name(path: &Path) {
        for name in backup_names(path) {
            std::fs::create_dir(&name).unwrap();
        }
    }

    const ONE_GAME: &str =
        r#"{"games":[{"id":"g1","name":"Foo","play_time_minutes":900}],"settings":{}}"#;

    #[test]
    fn load_returns_default_when_file_absent() {
        let path = temp_state_path("absent");
        let app = AppState::load(path.clone());
        let st = app.launcher.lock();
        assert!(st.games.is_empty());
        assert!(
            st.settings.scan_on_startup,
            "default scan_on_startup is true"
        );
        drop(st);
        cleanup(&path);
    }

    #[test]
    fn save_then_load_round_trips_games() {
        let path = temp_state_path("round_trip");
        let app = AppState::load(path.clone());
        app.launcher.lock().games.push(Game {
            id: "g1".to_owned(),
            name: "Test Game".to_owned(),
            ..Default::default()
        });
        app.save().unwrap();

        let reloaded = AppState::load(path.clone());
        let st = reloaded.launcher.lock();
        assert_eq!(st.games.len(), 1);
        assert_eq!(st.games[0].id, "g1");
        assert_eq!(st.games[0].name, "Test Game");
        drop(st);
        cleanup(&path);
    }

    #[test]
    fn load_fills_defaults_for_fields_missing_in_old_json() {
        let path = temp_state_path("schema_evo");
        // Older on-disk shape: the game lacks play_time_minutes/source and the
        // settings object lacks launch_on_startup. Game and LauncherSettings
        // are #[serde(default)], so missing fields fall back to defaults rather
        // than wiping the whole state.
        let json = r#"{"games":[{"id":"g1","name":"Old","exe_name":"g.exe"}],"settings":{"scan_on_startup":false}}"#;
        std::fs::write(&path, json).unwrap();

        let app = AppState::load(path.clone());
        let st = app.launcher.lock();
        assert_eq!(st.games.len(), 1);
        assert_eq!(st.games[0].play_time_minutes, 0); // defaulted
        assert_eq!(st.games[0].source, GameSource::Manual); // defaulted
        assert!(!st.settings.scan_on_startup); // explicit value preserved
        assert!(!st.settings.launch_on_startup); // defaulted to false
        assert!(st.settings.minimize_to_tray); // defaulted to true
        drop(st);
        cleanup(&path);
    }

    /// The previous schema-evolution test supplied BOTH top-level keys, so it
    /// only ever exercised `Game` and `LauncherSettings` -- which were already
    /// protected. The container was not, and that is where a real upgrade
    /// breaks: adding one field made every existing file fail to parse.
    #[test]
    fn load_tolerates_missing_top_level_fields() {
        let path = temp_state_path("toplevel_evo");
        std::fs::write(&path, r#"{"games":[{"id":"g1","name":"Old"}]}"#).unwrap();
        let app = AppState::load(path.clone());
        let st = app.launcher.lock();
        assert_eq!(st.games.len(), 1, "missing `settings` must not lose games");
        assert!(
            st.settings.scan_on_startup,
            "settings fall back to defaults"
        );
        drop(st);
        cleanup(&path);
    }

    #[test]
    fn load_tolerates_unknown_game_source() {
        let path = temp_state_path("unknown_source");
        std::fs::write(
            &path,
            r#"{"games":[{"id":"g1","name":"Future","source":"xbox"}],"settings":{}}"#,
        )
        .unwrap();
        let app = AppState::load(path.clone());
        let st = app.launcher.lock();
        assert_eq!(
            st.games.len(),
            1,
            "a newer source must not wipe the library"
        );
        assert_eq!(st.games[0].source, GameSource::Other("xbox".to_owned()));
        drop(st);
        cleanup(&path);
    }

    /// One malformed entry costs that entry, not the whole library.
    #[test]
    fn load_drops_only_the_unreadable_game_entry() {
        let path = temp_state_path("bad_entry");
        std::fs::write(
            &path,
            r#"{"games":[{"id":"ok","name":"Good"},{"id":"bad","play_time_minutes":"lots"}],"settings":{}}"#,
        )
        .unwrap();
        let app = AppState::load(path.clone());
        let st = app.launcher.lock();
        assert_eq!(st.games.len(), 1);
        assert_eq!(st.games[0].id, "ok");
        drop(st);
        cleanup(&path);
    }

    #[test]
    fn corrupt_state_falls_back_to_default_and_backs_up() {
        let path = temp_state_path("corrupt");
        std::fs::write(&path, "{ this is not valid json").unwrap();

        let app = AppState::load(path.clone());
        assert!(
            app.launcher.lock().games.is_empty(),
            "corrupt state resets to default"
        );

        let backup = path.with_extension("json.bak");
        assert!(
            backup.exists(),
            "corrupt state must be backed up before reset"
        );
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "{ this is not valid json"
        );
        cleanup(&path);
    }

    /// A file that was not fully read but kept in a backup used to go
    /// unannounced: the user saw an empty or shorter library and nothing said
    /// where the old one was. The main window now gets the copy's path, once.
    #[test]
    fn a_kept_copy_is_named_to_the_main_window_once() {
        let corrupt = temp_state_path("notice_corrupt");
        std::fs::write(&corrupt, "{ this is not valid json").unwrap();
        // `.json.bak` holds an older library, so the copy goes to `.json.bak.1`.
        std::fs::write(corrupt.with_extension("json.bak"), ONE_GAME).unwrap();
        let partial = temp_state_path("notice_partial");
        std::fs::write(
            &partial,
            r#"{"games":[{"id":"ok","name":"Good"},{"id":"bad","play_time_minutes":"lots"}],"settings":{}}"#,
        )
        .unwrap();
        let clean = temp_state_path("notice_clean");
        std::fs::write(&clean, ONE_GAME).unwrap();

        let mut wrong = Vec::new();
        for (path, kept, empty) in [
            (&corrupt, Some(corrupt.with_extension("json.bak.1")), true),
            (&partial, Some(partial.with_extension("json.bak")), false),
            (&clean, None, false),
        ] {
            let app = AppState::load(path.clone());
            let first = serde_json::to_value(app.health()).unwrap();
            let second = serde_json::to_value(app.health()).unwrap();
            println!("{}: {first}", path.display());
            let names_kept = match (first["notice"].as_str(), &kept) {
                (Some(notice), Some(kept)) => {
                    notice.contains(&kept.display().to_string())
                        && notice.contains("empty library") == empty
                }
                (None, None) => true,
                _ => false,
            };
            if !names_kept || !first["read_only"].is_null() || !second["notice"].is_null() {
                wrong.push(format!("{}: {first} then {second}", path.display()));
            }
            cleanup(path);
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn recovers_state_from_leftover_tmp_when_main_missing() {
        let path = temp_state_path("tmp_recovery");
        let tmp = path.with_extension("json.tmp");
        // Simulate an interrupted atomic write: only the .tmp survived.
        let json = r#"{"games":[{"id":"recovered","name":"R","exe_name":"r.exe"}],"settings":{}}"#;
        std::fs::write(&tmp, json).unwrap();

        let app = AppState::load(path.clone());
        assert!(
            path.exists(),
            "tmp should be promoted to the main state file"
        );
        assert!(!tmp.exists(), "tmp should be renamed away after recovery");
        assert_eq!(app.launcher.lock().games[0].id, "recovered");
        cleanup(&path);
    }

    /// The run a failed promotion leaves: read-only, naming the `.tmp`, and
    /// the `.tmp` -- the only copy of the library -- unchanged by a save.
    fn assert_promotion_failure_is_read_only(app: &AppState, tmp: &Path, library: &str) {
        let reason = app
            .load_error()
            .expect("a failed promotion must be read-only");
        assert!(
            reason.contains(&tmp.display().to_string()),
            "the reason must name the .tmp: {reason}"
        );
        assert!(app.save().is_err(), "save must refuse");
        assert_eq!(std::fs::read_to_string(tmp).unwrap(), library);
    }

    /// A folder that refuses the rename stands in for a promotion that fails.
    #[cfg(unix)]
    #[test]
    fn failed_tmp_promotion_makes_the_run_read_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "aigc_launcher_state_{}_promotion_dir",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("launcher-state.json");
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, ONE_GAME).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::File::create(dir.join("probe")).is_ok() {
            println!("skipped: running as root");
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            drop(std::fs::remove_dir_all(&dir));
            return;
        }

        let app = AppState::load(path);
        // The folder's mode is restored even when an assertion fails.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            assert_promotion_failure_is_read_only(&app, &tmp, ONE_GAME);
        }));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        drop(std::fs::remove_dir_all(&dir));
        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic);
        }
    }

    /// Another program holds the `.tmp` open without delete sharing while the
    /// launcher starts, and lets go within the rename's retries: the run
    /// promotes it and stays writable.
    #[cfg(windows)]
    #[test]
    fn tmp_held_briefly_at_start_is_promoted() {
        let path = temp_state_path("promotion_held_briefly");
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, ONE_GAME).unwrap();
        let release = hold_without_delete_sharing(&tmp, Duration::from_millis(300)).unwrap();

        let app = AppState::load(path.clone());
        release.join().unwrap();

        assert_eq!(
            app.load_error(),
            None,
            "a brief hold must not make the run read-only"
        );
        assert_eq!(app.launcher.lock().games[0].id, "g1");
        assert!(!tmp.exists(), "the .tmp should be promoted");
        assert_eq!(app.save(), Ok(()));
        cleanup(&path);
    }

    /// The same hold kept past every retry: the run is read-only.
    #[cfg(windows)]
    #[test]
    fn tmp_held_past_the_retries_makes_the_run_read_only() {
        let path = temp_state_path("promotion_held");
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, ONE_GAME).unwrap();
        let hold = READ_RETRY_DELAY * READ_ATTEMPTS + Duration::from_secs(1);
        let release = hold_without_delete_sharing(&tmp, hold).unwrap();

        let app = AppState::load(path.clone());
        release.join().unwrap();

        assert_promotion_failure_is_read_only(&app, &tmp, ONE_GAME);
        assert!(!path.exists(), "nothing may be written over the library");
        cleanup(&path);
    }

    #[cfg(windows)]
    #[test]
    fn save_waits_out_a_reader_without_delete_sharing() {
        let path = temp_state_path("save_held");
        std::fs::write(&path, ONE_GAME).unwrap();
        let app = AppState::load(path.clone());
        app.launcher.lock().games[0].play_time_minutes = 960;

        let release = hold_without_delete_sharing(&path, Duration::from_millis(300)).unwrap();
        let saved = app.save();
        release.join().unwrap();

        assert_eq!(saved, Ok(()));
        let next = AppState::load(path.clone());
        assert_eq!(next.launcher.lock().games[0].play_time_minutes, 960);
        assert!(!path.with_extension("json.tmp").exists());
        cleanup(&path);
    }

    /// An unreadable file used to load as an empty library, and the next save
    /// replaced it with that empty library.
    #[cfg(unix)]
    #[test]
    fn unreadable_state_is_never_overwritten() {
        use std::os::unix::fs::PermissionsExt;

        let path = temp_state_path("unreadable");
        let original = ONE_GAME;
        std::fs::write(&path, original).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&path).is_ok() {
            println!("skipped: running as root");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            cleanup(&path);
            return;
        }

        let app = AppState::load(path.clone());
        let saved = app.save();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        assert!(saved.is_err(), "save must refuse, got {saved:?}");
        assert!(
            !path.with_extension("json.tmp").exists(),
            "save must not create a .tmp"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        cleanup(&path);
    }

    /// Runs on every platform: a directory where the file should be cannot be
    /// read, and must not be taken for "no state yet".
    #[test]
    fn read_error_makes_state_read_only() {
        let path = temp_state_path("read_error");
        std::fs::create_dir(&path).unwrap();

        let app = AppState::load(path.clone());

        assert!(app.load_error().is_some(), "a read error must be read-only");
        assert!(app.save().is_err());
        assert!(!path.with_extension("json.tmp").exists());
        assert!(path.is_dir());
        cleanup(&path);
    }

    #[test]
    fn corrupt_state_without_backup_is_read_only() {
        let path = temp_state_path("corrupt_no_backup");
        std::fs::write(&path, "{ not json").unwrap();
        occupy_every_backup_name(&path);

        let app = AppState::load(path.clone());

        assert!(
            app.load_error().is_some(),
            "an unpreserved file is read-only"
        );
        assert!(app.save().is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
        cleanup(&path);
    }

    /// The main window listens for failed saves, and a read-only run -- whose
    /// banner already says nothing is saved -- reports none of its refusals.
    #[test]
    fn only_a_writable_runs_failed_saves_reach_the_page() {
        use tauri::{Listener as _, Manager as _};

        let path = temp_state_path("refused_not_reported");
        std::fs::create_dir(&path).unwrap();
        let app = tauri::test::mock_app();
        app.manage(AppState::load(path.clone()));
        let (tx, rx) = std::sync::mpsc::channel();
        app.listen_any(SAVE_FAILED, move |_| {
            crate::util::log_if_err("report the event", tx.send(()));
        });

        let state = app.state::<AppState>();
        assert!(state.load_error().is_some());
        state.save_or_notify(app.handle(), "The play time");
        let reported = rx.recv_timeout(Duration::from_millis(300)).is_ok();
        cleanup(&path);
        assert!(!reported, "a read-only run reported a refused save");

        let listener = format!("listen<string>('{SAVE_FAILED}'");
        let scan = crate::util::count_in_frontend(&[listener.as_str()]);
        println!("page listeners: {:?}", scan.hits[0]);
        assert_eq!(scan.hits[0].len(), 1, "one page listener for {SAVE_FAILED}");
    }

    #[test]
    fn writable_outcomes_stay_writable() {
        let absent = temp_state_path("writable_absent");
        let parsed = temp_state_path("writable_parsed");
        std::fs::write(&parsed, ONE_GAME).unwrap();
        let corrupt = temp_state_path("writable_corrupt");
        std::fs::write(&corrupt, "{ not json").unwrap();

        for path in [absent, parsed, corrupt] {
            let app = AppState::load(path.clone());
            assert_eq!(app.load_error(), None, "{}", path.display());
            app.save().unwrap();
            cleanup(&path);
        }
    }

    #[test]
    fn read_retries_transient_errors_only() {
        use std::io::{Error, ErrorKind};
        let path = Path::new("unused");

        let mut calls = 0;
        let read = read_with_retry(
            path,
            READ_ATTEMPTS,
            Duration::ZERO,
            |_| {
                calls += 1;
                if calls <= 2 {
                    Err(Error::from(ErrorKind::PermissionDenied))
                } else {
                    Ok("content".to_owned())
                }
            },
            |_, _| {},
        );
        assert_eq!(read.unwrap(), "content");
        assert_eq!(calls, 3);

        // Neither an absent file nor bytes that are not text change by waiting.
        for kind in [ErrorKind::NotFound, ErrorKind::InvalidData] {
            let mut calls = 0;
            let read: std::io::Result<()> = read_with_retry(
                path,
                READ_ATTEMPTS,
                Duration::ZERO,
                |_| {
                    calls += 1;
                    Err(Error::from(kind))
                },
                |_, _| {},
            );
            assert_eq!(read.unwrap_err().kind(), kind);
            assert_eq!(calls, 1);
        }

        let mut calls = 0;
        let mut retried = Vec::new();
        let read: std::io::Result<()> = read_with_retry(
            path,
            READ_ATTEMPTS,
            Duration::ZERO,
            |_| {
                calls += 1;
                Err(Error::other(format!("failure {calls}")))
            },
            |attempt, _| retried.push(attempt),
        );
        assert_eq!(read.unwrap_err().to_string(), "failure 5");
        assert_eq!(calls, 5);
        assert_eq!(retried.len(), READ_ATTEMPTS as usize - 1);
        assert_eq!(retried, [1, 2, 3, 4]);
    }

    #[test]
    fn rename_retries_transient_errors_only() {
        use std::io::{Error, ErrorKind};
        let (from, to) = (Path::new("from"), Path::new("to"));

        let mut calls = 0;
        let mut retried = Vec::new();
        let renamed = rename_with_retry(
            from,
            to,
            READ_ATTEMPTS,
            Duration::ZERO,
            |a, b| {
                assert_eq!((a, b), (from, to));
                calls += 1;
                if calls <= 2 {
                    Err(Error::from(ErrorKind::PermissionDenied))
                } else {
                    Ok(())
                }
            },
            |attempt, _| retried.push(attempt),
        );
        assert!(renamed.is_ok(), "{renamed:?}");
        assert_eq!(calls, 3);
        assert_eq!(retried, [1, 2]);

        let mut calls = 0;
        let renamed = rename_with_retry(
            from,
            to,
            READ_ATTEMPTS,
            Duration::ZERO,
            |_, _| {
                calls += 1;
                Err(Error::from(ErrorKind::NotFound))
            },
            |_, _| {},
        );
        assert_eq!(renamed.unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(calls, 1);

        let mut calls = 0;
        let renamed = rename_with_retry(
            from,
            to,
            READ_ATTEMPTS,
            Duration::ZERO,
            |_, _| {
                calls += 1;
                Err(Error::other(format!("failure {calls}")))
            },
            |_, _| {},
        );
        assert_eq!(renamed.unwrap_err().to_string(), "failure 5");
        assert_eq!(calls, 5);
    }

    #[test]
    fn tmp_is_promoted_only_when_state_is_absent() {
        use std::io::ErrorKind;
        assert!(should_promote_tmp(Some(ErrorKind::NotFound), true));
        assert!(!should_promote_tmp(Some(ErrorKind::PermissionDenied), true));
        assert!(!should_promote_tmp(None, true));
        assert!(!should_promote_tmp(Some(ErrorKind::NotFound), false));
    }

    #[test]
    fn shared_file_helpers_do_not_log() {
        // Another store reads and backs up its files with these helpers, so
        // they must leave every log line -- with its path and wording -- to
        // their callers.
        let source = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/state.rs"));
        let mut logging = Vec::new();
        for needle in [
            "fn read_with_retry<T>(",
            "fn rename_with_retry(",
            "fn retry<T>(",
            "fn should_promote_tmp(",
            "fn back_up(",
        ] {
            let (_, rest) = source
                .split_once(needle)
                .unwrap_or_else(|| panic!("{needle} is not in state.rs"));
            let body: Vec<&str> = rest.lines().take_while(|line| *line != "}").collect();
            println!("{needle} {} lines", body.len());
            assert!(!body.is_empty(), "{needle} has no body");
            if body.iter().any(|line| line.contains("tracing::")) {
                logging.push(needle);
            }
        }
        assert!(logging.is_empty(), "these helpers still log: {logging:?}");
    }

    #[test]
    fn dropped_entries_are_preserved() {
        let original = r#"{"games":[{"id":"ok","name":"Good"},{"id":"bad","play_time_minutes":"lots"}],"settings":{}}"#;

        let path = temp_state_path("dropped_backed_up");
        std::fs::write(&path, original).unwrap();
        let app = AppState::load(path.clone());
        assert_eq!(app.launcher.lock().games.len(), 1);
        assert_eq!(app.load_error(), None);
        assert_eq!(
            std::fs::read_to_string(path.with_extension("json.bak")).unwrap(),
            original
        );
        cleanup(&path);

        let path = temp_state_path("dropped_no_backup");
        std::fs::write(&path, original).unwrap();
        occupy_every_backup_name(&path);
        let app = AppState::load(path.clone());
        assert_eq!(app.launcher.lock().games.len(), 1);
        assert!(
            app.load_error().is_some(),
            "an unpreserved file is read-only"
        );
        assert!(app.save().is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        cleanup(&path);
    }

    /// A library saved with one game listed twice under one id (an older scan
    /// of two libraries) loads it once -- the entry launches already used --
    /// and the file as it was is kept in a backup.
    #[test]
    fn a_stored_duplicate_id_loads_once() {
        let original = r#"{"games":[{"id":"steam_10","name":"Ten","play_time_minutes":300},{"id":"manual_1","name":"One"},{"id":"steam_10","name":"Ten","play_time_minutes":20}],"settings":{}}"#;
        let path = temp_state_path("duplicate_id");
        std::fs::write(&path, original).unwrap();

        let app = AppState::load(path.clone());
        let loaded: Vec<(String, u64)> = app
            .launcher
            .lock()
            .games
            .iter()
            .map(|g| (g.id.clone(), g.play_time_minutes))
            .collect();
        let kept = std::fs::read_to_string(path.with_extension("json.bak"));
        cleanup(&path);

        assert_eq!(
            loaded,
            [("steam_10".to_owned(), 300), ("manual_1".to_owned(), 0)]
        );
        assert_eq!(app.load_error(), None);
        assert_eq!(kept.unwrap(), original);
    }

    #[test]
    fn game_prefs_load_save_and_backup() {
        readable_game_prefs_load_and_save();

        // An unreadable entry is dropped, after the file is backed up.
        let mixed = r#"{"games":[{"id":"g1","name":"Foo"}],"game_prefs":{"library:x":5,"library:y":{}},"settings":{}}"#;
        let path = temp_state_path("prefs_mixed");
        std::fs::write(&path, mixed).unwrap();
        let app = AppState::load(path.clone());
        let kept: Vec<String> = app.launcher.lock().game_prefs.keys().cloned().collect();
        println!(
            "one unreadable entry: {} dropped, kept {kept:?}",
            dropped_entries(mixed, &app.launcher.lock())
        );
        assert_eq!(kept, ["library:y"]);
        assert_eq!(app.launcher.lock().games.len(), 1);
        assert_eq!(
            std::fs::read_to_string(path.with_extension("json.bak")).unwrap(),
            mixed
        );
        assert_eq!(app.load_error(), None);
        cleanup(&path);

        // With no backup possible, the run is read-only and the file kept.
        let path = temp_state_path("prefs_mixed_no_backup");
        std::fs::write(&path, mixed).unwrap();
        occupy_every_backup_name(&path);
        let app = AppState::load(path.clone());
        println!("no backup possible: {:?}", app.load_error());
        assert!(
            app.load_error().is_some(),
            "an unpreserved file is read-only"
        );
        app.save().unwrap_err();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mixed);
        cleanup(&path);

        // A record that is not an object loads empty, after a backup.
        let scalar = r#"{"game_prefs":5}"#;
        let path = temp_state_path("prefs_scalar");
        std::fs::write(&path, scalar).unwrap();
        let app = AppState::load(path.clone());
        println!(
            "not an object: {} dropped",
            dropped_entries(scalar, &app.launcher.lock())
        );
        assert!(app.launcher.lock().game_prefs.is_empty());
        assert_eq!(
            std::fs::read_to_string(path.with_extension("json.bak")).unwrap(),
            scalar
        );
        assert_eq!(app.load_error(), None);
        cleanup(&path);
    }

    /// `game_prefs_load_save_and_backup`' files that lose nothing.
    fn readable_game_prefs_load_and_save() {
        // No record in the file: empty, and the rest loads intact.
        let path = temp_state_path("prefs_absent");
        std::fs::write(&path, ONE_GAME).unwrap();
        let app = AppState::load(path.clone());
        println!(
            "no record: {} dropped",
            dropped_entries(ONE_GAME, &app.launcher.lock())
        );
        let st = app.launcher.lock();
        assert!(st.game_prefs.is_empty());
        assert_eq!(st.games.len(), 1);
        assert_eq!(st.games[0].play_time_minutes, 900);
        assert!(st.settings.scan_on_startup);
        drop(st);
        assert_eq!(app.load_error(), None);
        assert!(!path.with_extension("json.bak").exists());
        cleanup(&path);

        // One readable entry survives a save and a reload unchanged.
        let one = r#"{"game_prefs":{"library:x":{}}}"#;
        let path = temp_state_path("prefs_one");
        std::fs::write(&path, one).unwrap();
        let app = AppState::load(path.clone());
        let loaded = app.launcher.lock().game_prefs.clone();
        println!(
            "one entry: {} dropped, loaded {loaded:?}",
            dropped_entries(one, &app.launcher.lock())
        );
        assert_eq!(loaded.keys().collect::<Vec<_>>(), ["library:x"]);
        assert_eq!(loaded.get("library:x"), Some(&GamePrefs::default()));
        app.save().unwrap();
        assert_eq!(
            AppState::load(path.clone()).launcher.lock().game_prefs,
            loaded
        );
        cleanup(&path);
    }

    /// A stored region that is not a region inside the window drops its whole
    /// entry, like any unreadable entry: the file is backed up first, else the
    /// run is read-only. It never loads as no region, which would widen the
    /// next translate screenshot to the whole window.
    #[test]
    fn unreadable_region_drops_its_entry() {
        let original = r#"{"games":[{"id":"g1","name":"Foo"}],"game_prefs":{"library:x":{"translate_region":{"x":0.5,"y":0,"w":0.6,"h":1}},"library:y":{"translate_region":{"x":0,"y":0.5,"w":1,"h":0.5}}},"settings":{}}"#;

        let path = temp_state_path("region_backed_up");
        std::fs::write(&path, original).unwrap();
        let app = AppState::load(path.clone());
        let kept: Vec<String> = app.launcher.lock().game_prefs.keys().cloned().collect();
        println!(
            "unreadable region: {} dropped, kept {kept:?}",
            dropped_entries(original, &app.launcher.lock())
        );
        assert_eq!(kept, ["library:y"], "only the readable entry is kept");
        assert!(app.game_prefs("library:y").translate_region.is_some());
        assert_eq!(app.launcher.lock().games.len(), 1);
        assert_eq!(app.load_error(), None, "a preserved file stays writable");
        assert_eq!(
            std::fs::read_to_string(path.with_extension("json.bak")).unwrap(),
            original
        );
        app.save().unwrap();
        cleanup(&path);

        let path = temp_state_path("region_no_backup");
        std::fs::write(&path, original).unwrap();
        occupy_every_backup_name(&path);
        let app = AppState::load(path.clone());
        println!("no backup possible: {:?}", app.load_error());
        assert!(
            app.load_error().is_some(),
            "an unpreserved file is read-only"
        );
        app.save().unwrap_err();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        cleanup(&path);
    }

    #[test]
    fn game_prefs_reads_a_clone_or_default() {
        let stored = r#"{"game_prefs":{"library:x":{"translate_region":{"x":0.25,"y":0.5,"w":0.5,"h":0.25}}}}"#;
        let path = temp_state_path("prefs_read");
        std::fs::write(&path, stored).unwrap();
        let app = AppState::load(path.clone());
        let mut read = app.game_prefs("library:x");
        println!("stored entry: {read:?}");
        assert!(read.translate_region.is_some(), "the stored entry");
        read.translate_region = None;
        assert_ne!(
            app.game_prefs("library:x"),
            read,
            "changing the copy leaves the store alone"
        );
        assert_eq!(
            app.game_prefs(r"exe:c:\games\other\other.exe"),
            GamePrefs::default(),
            "a key with no entry reads the defaults"
        );
        assert_eq!(
            app.launcher.lock().game_prefs.len(),
            1,
            "a read adds no entry"
        );
        cleanup(&path);
    }

    /// Outside the store's own files, code reads per-game values through the
    /// store's accessors, never the field.
    #[test]
    fn game_prefs_field_stays_in_the_store() {
        let uses = crate::util::count_in_sources_by_file(concat!(".game", "_prefs"));
        let calls = crate::util::count_in_sources_by_file(concat!(".game", "_prefs("));
        println!("{} files scanned", uses.len());
        assert!(!uses.is_empty(), "the source scan found no files");
        assert_eq!(uses.len(), calls.len(), "both scans read the same files");
        let mut outside = Vec::new();
        for ((file, all), (_, accessor_calls)) in uses.iter().zip(&calls) {
            let access = all - accessor_calls;
            println!("{}: {access}", file.display());
            if access > 0 && file != Path::new("state.rs") && file != Path::new("models.rs") {
                outside.push((file.clone(), access));
            }
        }
        assert!(
            outside.is_empty(),
            "game_prefs field access outside state.rs and models.rs: {outside:?}"
        );
    }

    /// A state file of one game and one setting, with `placement` as its overlay
    /// position.
    fn state_with(placement: &str) -> String {
        format!(
            r#"{{"games":[{{"id":"g1","name":"Foo"}}],"settings":{{"scan_on_startup":false}},"overlay_placement":{placement}}}"#
        )
    }

    /// An unreadable overlay position costs only the position: it loads as
    /// none, with the library and settings intact, no backup and no read-only
    /// run. A readable one survives a save unchanged.
    #[test]
    fn overlay_position_loads_leniently() {
        let path = temp_state_path("placement_absent");
        std::fs::write(&path, ONE_GAME).unwrap();
        let app = AppState::load(path.clone());
        let st = app.launcher.lock();
        println!("no record: {:?}", st.overlay_placement);
        assert_eq!(st.overlay_placement, None);
        assert_eq!(st.games.len(), 1);
        drop(st);
        assert_eq!(app.load_error(), None);
        cleanup(&path);

        for (label, placement, expected) in [
            ("empty", "{}", Some(OverlayPlacement::default())),
            ("string", r#""x""#, None),
            ("bad_field", r#"{"panel":{"x":"a"}}"#, None),
            ("null", "null", None),
        ] {
            let path = temp_state_path(&format!("placement_{label}"));
            std::fs::write(&path, state_with(placement)).unwrap();
            let app = AppState::load(path.clone());
            let st = app.launcher.lock();
            println!("{placement}: {:?}", st.overlay_placement);
            assert_eq!(st.overlay_placement, expected, "{placement}");
            assert_eq!(st.games.len(), 1, "{placement}: the library is intact");
            assert!(
                !st.settings.scan_on_startup,
                "{placement}: the settings are intact"
            );
            drop(st);
            assert_eq!(app.load_error(), None, "{placement}: writable");
            assert!(
                !path.with_extension("json.bak").exists(),
                "{placement}: not the corrupt path"
            );
            // Whatever loaded, the next show uses the default placement.
            let work = Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1040,
            };
            let loaded = app.launcher.lock().overlay_placement.clone();
            let placed = place(
                loaded.as_ref(),
                work,
                1.0,
                &[MonitorArea { work, scale: 1.0 }],
            );
            println!("{placement}: next show {placed:?}");
            assert_eq!(
                placed,
                Placed {
                    rect: Rect {
                        x: 1520,
                        y: 0,
                        w: 400,
                        h: 1040
                    },
                    from: PlacedFrom::Default,
                },
                "{placement}"
            );
            cleanup(&path);
        }

        a_valid_overlay_position_survives_a_save();
    }

    /// `overlay_position_loads_leniently`'s readable record.
    fn a_valid_overlay_position_survives_a_save() {
        let valid = r#"{"panel":{"x":1500,"y":20,"w":420,"h":900},"reference":{"x":0,"y":0,"w":1920,"h":1040},"scale":1.25}"#;
        let record = OverlayPlacement {
            panel: Rect {
                x: 1500,
                y: 20,
                w: 420,
                h: 900,
            },
            reference: Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1040,
            },
            scale: 1.25,
            ..OverlayPlacement::default()
        };
        let path = temp_state_path("placement_valid");
        std::fs::write(&path, state_with(valid)).unwrap();
        let app = AppState::load(path.clone());
        let loaded = app.launcher.lock().overlay_placement.clone();
        println!("valid: {loaded:?}");
        assert_eq!(loaded, Some(record.clone()));
        app.save().unwrap();
        let reloaded = AppState::load(path.clone())
            .launcher
            .lock()
            .overlay_placement
            .clone();
        assert_eq!(reloaded, Some(record), "survives a save and a reload");
        cleanup(&path);
    }

    #[test]
    fn backup_never_replaces_an_existing_one() {
        let path = temp_state_path("backup_kept");
        std::fs::write(path.with_extension("json.bak"), "older backup").unwrap();
        std::fs::write(&path, "{ not json").unwrap();

        let app = AppState::load(path.clone());

        assert_eq!(app.load_error(), None);
        assert_eq!(
            std::fs::read_to_string(path.with_extension("json.bak")).unwrap(),
            "older backup"
        );
        assert_eq!(
            std::fs::read_to_string(path.with_extension("json.bak.1")).unwrap(),
            "{ not json"
        );
        cleanup(&path);
    }

    /// With nothing saving the cleaned file (scan on startup off), every start
    /// meets the same bytes. One copy is enough; a new one per start used up
    /// every backup name and made a readable file read-only.
    #[test]
    fn same_bytes_are_backed_up_once_across_starts() {
        let dropped = r#"{"games":[{"id":"ok","name":"Good"},{"id":"bad","play_time_minutes":"lots"}],"settings":{"scan_on_startup":false}}"#;
        for (label, text) in [("dropped_once", dropped), ("corrupt_once", "{ not json")] {
            let path = temp_state_path(label);
            std::fs::write(&path, text).unwrap();
            for start in 1..=3 {
                let app = AppState::load(path.clone());
                assert_eq!(
                    app.load_error(),
                    None,
                    "{label}: start {start} is read-only"
                );
            }
            let kept: Vec<_> = backup_names(&path)
                .into_iter()
                .filter(|p| p.exists())
                .collect();
            assert_eq!(
                kept,
                [path.with_extension("json.bak")],
                "{label}: the same bytes were backed up again"
            );
            cleanup(&path);
        }
    }

    /// A copy already kept under any backup name counts, even past a gap
    /// left by a deleted one.
    #[test]
    fn backup_reuses_an_identical_copy_past_a_gap() {
        let path = temp_state_path("backup_gap");
        std::fs::write(path.with_extension("json.bak"), "older backup").unwrap();
        std::fs::write(path.with_extension("json.bak.2"), "{ not json").unwrap();
        std::fs::write(&path, "{ not json").unwrap();

        let app = AppState::load(path.clone());

        assert_eq!(app.load_error(), None);
        assert!(!path.with_extension("json.bak.1").exists());
        cleanup(&path);
    }

    /// The antivirus case: another handle holds the file with no read sharing
    /// for the whole load.
    #[cfg(windows)]
    #[test]
    fn locked_state_is_read_only() {
        use std::os::windows::fs::OpenOptionsExt;
        let path = temp_state_path("locked");
        std::fs::write(&path, ONE_GAME).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();

        let app = AppState::load(path.clone());
        let saved = app.save();
        drop(lock);

        assert!(app.load_error().is_some(), "a held file must be read-only");
        assert!(saved.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), ONE_GAME);
        cleanup(&path);
    }

    #[cfg(windows)]
    #[test]
    fn transient_lock_is_retried() {
        use std::os::windows::fs::OpenOptionsExt;
        let path = temp_state_path("transient_lock");
        std::fs::write(&path, ONE_GAME).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(lock);
        });

        let app = AppState::load(path.clone());
        release.join().unwrap();

        assert_eq!(app.load_error(), None);
        assert_eq!(app.launcher.lock().games.len(), 1);
        cleanup(&path);
    }

    #[test]
    fn edit_settings_refuses_before_changing_memory() {
        let path = temp_state_path("edit_settings_read_only");
        std::fs::create_dir(&path).unwrap();
        let app = AppState::load(path.clone());
        let before = serde_json::to_string(&*app.launcher.lock()).unwrap();
        let refused = app
            .edit_settings(|settings| settings.gemini_model = "changed".to_owned())
            .unwrap_err();
        println!("read-only: refused with {refused:?}");
        assert_eq!(
            serde_json::to_string(&*app.launcher.lock()).unwrap(),
            before,
            "a refused edit changed memory"
        );
        assert!(!path.with_extension("json.tmp").exists());
        cleanup(&path);

        let path = temp_state_path("edit_settings_writable");
        let app = AppState::load(path.clone());
        app.edit_settings(|settings| settings.gemini_model = "changed".to_owned())
            .unwrap();
        assert_eq!(app.launcher.lock().settings.gemini_model, "changed");
        let reloaded = AppState::load(path.clone());
        println!(
            "writable: memory and file hold {:?}",
            reloaded.launcher.lock().settings.gemini_model
        );
        assert_eq!(reloaded.launcher.lock().settings.gemini_model, "changed");
        cleanup(&path);
    }

    /// Outside this file, only Save's merge assigns the settings, and no code
    /// borrows them mutably or assigns one of their fields: every other write
    /// goes through `edit_settings`, which refuses before changing memory.
    #[test]
    fn settings_are_written_only_by_their_writers() {
        let count = |needle: &str| -> Vec<(PathBuf, usize)> {
            crate::util::count_in_sources_by_file(needle)
                .into_iter()
                .filter(|(file, _)| file != Path::new("state.rs"))
                .collect()
        };
        let hits = |counts: &[(PathBuf, usize)]| -> Vec<(PathBuf, usize)> {
            counts.iter().filter(|(_, n)| *n > 0).cloned().collect()
        };
        let assigned = count(concat!("launcher.settings", " = "));
        println!("{} files scanned (state.rs excluded)", assigned.len());
        assert!(!assigned.is_empty(), "the source scan found no files");
        let mut wrong = Vec::new();
        println!("launcher.settings = : {:?}", hits(&assigned));
        if hits(&assigned) != [(PathBuf::from("commands/settings.rs"), 1)] {
            wrong.push(format!(
                "launcher.settings = is allowed once, in commands/settings.rs: {:?}",
                hits(&assigned)
            ));
        }
        let mut needles = vec![concat!("&mut launcher", ".settings").to_owned()];
        let fields = serde_json::to_value(LauncherSettings::default()).unwrap();
        for field in fields.as_object().unwrap().keys() {
            needles.push(format!(".settings.{field} = "));
            needles.push(format!(".settings.{field}.clone_from("));
        }
        for needle in &needles {
            let found = hits(&count(needle));
            println!("{needle}: {found:?}");
            if !found.is_empty() {
                wrong.push(format!("{needle} outside state.rs: {found:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn save_is_atomic_and_leaves_no_tmp() {
        let path = temp_state_path("atomic");
        let app = AppState::load(path.clone());
        app.launcher.lock().games.push(Game {
            id: "x".to_owned(),
            ..Default::default()
        });
        app.save().unwrap();

        assert!(path.exists());
        assert!(
            !path.with_extension("json.tmp").exists(),
            "atomic save must not leave a .tmp behind"
        );
        let contents = std::fs::read_to_string(&path).unwrap();
        serde_json::from_str::<serde_json::Value>(&contents).unwrap();
        cleanup(&path);
    }

    const TWO_GAMES: &str = r#""games":[{"id":"steam_1","name":"Foo","source":"steam","source_id":"1","play_time_minutes":900},{"id":"steam_2","name":"Bar","source":"steam","source_id":"2","play_time_minutes":4000}]"#;

    /// One value outside `games[]` that this build cannot read -- a setting of
    /// the wrong type, a null `settings` or `games` -- used to fail the whole
    /// file, load an empty library and let the next save write it over.
    #[test]
    fn one_unreadable_value_keeps_the_library_and_every_readable_setting() {
        let cases = [
            (
                "bad_setting",
                format!(
                    r#"{{{TWO_GAMES},"settings":{{"scan_on_startup":"yes","launch_on_startup":true,"gemini_model":"gemini-x"}}}}"#
                ),
            ),
            (
                "null_settings",
                format!(r#"{{{TWO_GAMES},"settings":null}}"#),
            ),
            (
                "null_games",
                r#"{"games":null,"settings":{"launch_on_startup":true,"gemini_model":"gemini-x"}}"#
                    .to_owned(),
            ),
        ];
        for (label, text) in cases {
            let path = temp_state_path(&format!("one_unreadable_{label}"));
            std::fs::write(&path, &text).unwrap();
            let app = AppState::load(path.clone());
            let st = app.launcher.lock().clone();
            let minutes: Vec<u64> = st.games.iter().map(|g| g.play_time_minutes).collect();
            println!(
                "{label}: minutes={minutes:?} launch_on_startup={} gemini_model={:?} load_error={:?} autostart={:?}",
                st.settings.launch_on_startup,
                st.settings.gemini_model,
                app.load_error(),
                app.autostart_setting()
            );
            assert_eq!(app.load_error(), None, "{label}");
            let backup = std::fs::read_to_string(path.with_extension("json.bak"));
            assert_eq!(
                backup.ok().as_deref(),
                Some(text.as_str()),
                "{label}: the file is kept as it was"
            );
            match label {
                "bad_setting" => {
                    assert_eq!(minutes, [900, 4000]);
                    assert!(st.settings.launch_on_startup, "a readable setting is kept");
                    assert_eq!(st.settings.gemini_model, "gemini-x");
                    assert!(
                        st.settings.scan_on_startup,
                        "the unreadable one is the default"
                    );
                    assert_eq!(
                        app.autostart_setting(),
                        None,
                        "settings that were not all read leave autostart alone"
                    );
                }
                "null_settings" => {
                    assert_eq!(minutes, [900, 4000]);
                    assert_eq!(app.autostart_setting(), None);
                }
                _ => {
                    assert_eq!(minutes, Vec::<u64>::new());
                    assert_eq!(st.settings.gemini_model, "gemini-x");
                    assert_eq!(app.autostart_setting(), Some(true));
                }
            }
            cleanup(&path);
        }
    }

    /// A leading UTF-8 byte order mark, as some Windows editors and shells
    /// write, is not part of the JSON and must not make the file unreadable.
    #[test]
    fn a_leading_bom_loads_the_same_file() {
        let path = temp_state_path("leading_bom");
        let text = format!("\u{feff}{{{TWO_GAMES},\"settings\":{{\"launch_on_startup\":true}}}}");
        std::fs::write(&path, &text).unwrap();
        let app = AppState::load(path.clone());
        let minutes: Vec<u64> = app
            .launcher
            .lock()
            .games
            .iter()
            .map(|g| g.play_time_minutes)
            .collect();
        println!(
            "bom: minutes={minutes:?} load_error={:?} autostart={:?}",
            app.load_error(),
            app.autostart_setting()
        );
        assert_eq!(minutes, [900, 4000]);
        assert_eq!(app.autostart_setting(), Some(true));
        assert!(
            backup_names(&path).iter().all(|name| !name.exists()),
            "nothing was dropped, so nothing is backed up"
        );
        cleanup(&path);
    }

    /// The file as an editor's "Unicode" save leaves it: UTF-16 LE with a
    /// byte order mark.
    pub(crate) fn utf16le(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    /// A file that is not UTF-8 is a damaged file: kept in a backup as it
    /// was, with a notice, and the run stays writable.
    #[test]
    fn a_file_that_is_not_utf8_is_kept_and_the_run_writable() {
        let path = temp_state_path("utf16");
        let bytes = utf16le(ONE_GAME);
        std::fs::write(&path, &bytes).unwrap();

        let app = AppState::load(path.clone());
        let health = app.health();
        println!(
            "utf16: load_error={:?} notice={:?}",
            health.read_only, health.notice
        );

        assert_eq!(
            health.read_only, None,
            "a re-encoded file left the run read-only"
        );
        assert!(health.notice.is_some(), "no notice for the kept copy");
        assert_eq!(
            std::fs::read(path.with_extension("json.bak")).unwrap(),
            bytes
        );
        app.save().unwrap();
        cleanup(&path);
    }

    /// The autostart entry follows only a setting read from the user's file
    /// (or a new install's default), never a default that stands in for one.
    #[test]
    fn autostart_follows_only_settings_that_were_read() {
        let absent = temp_state_path("autostart_absent");
        let read = temp_state_path("autostart_read");
        std::fs::write(&read, r#"{"settings":{"launch_on_startup":true}}"#).unwrap();
        let corrupt = temp_state_path("autostart_corrupt");
        std::fs::write(&corrupt, r#"{"settings":{"launch_on_startup":true}"#).unwrap();
        for (path, expected) in [(absent, Some(false)), (read, Some(true)), (corrupt, None)] {
            let app = AppState::load(path.clone());
            println!("{}: {:?}", path.display(), app.autostart_setting());
            assert_eq!(app.autostart_setting(), expected, "{}", path.display());
            cleanup(&path);
        }
    }

    /// A file written by a newer build, then opened by this one: fields this
    /// build does not know -- at the top level, in `settings`, on a game and in
    /// a game's preferences -- come back unchanged from a load and a save, and
    /// the fields it knows are written once.
    #[test]
    fn unknown_fields_survive_a_load_and_a_save() {
        let newer = r#"{"games":[{"id":"steam_1","name":"Foo","source":"steam","source_id":"1","play_time_minutes":900,"notes":"my notes"}],"settings":{"launch_on_startup":true,"voice_input":{"key":"F8"}},"game_prefs":{"library:steam_1":{"translate_region":{"x":0.25,"y":0.5,"w":0.5,"h":0.25},"future_pref":7}},"journals":[{"text":"entry"}]}"#;
        let path = temp_state_path("unknown_fields");
        std::fs::write(&path, newer).unwrap();
        let app = AppState::load(path.clone());
        assert_eq!(app.load_error(), None);
        assert_eq!(
            app.autostart_setting(),
            Some(true),
            "an unknown setting is not an unreadable one"
        );
        assert!(
            app.game_prefs("library:steam_1").translate_region.is_some(),
            "a known per-game value loads beside an unknown one"
        );
        app.save().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&text).unwrap();
        let original: serde_json::Value = serde_json::from_str(newer).unwrap();
        let mut lost = Vec::new();
        for pointer in [
            "/journals",
            "/settings/voice_input",
            "/games/0/notes",
            "/game_prefs/library:steam_1/translate_region",
            "/game_prefs/library:steam_1/future_pref",
        ] {
            println!("{pointer}: {:?}", saved.pointer(pointer));
            if saved.pointer(pointer) != original.pointer(pointer) {
                lost.push(pointer);
            }
        }
        let backups: Vec<PathBuf> = backup_names(&path)
            .into_iter()
            .filter(|name| name.exists())
            .collect();
        cleanup(&path);
        assert!(lost.is_empty(), "lost on save: {lost:?}");
        assert_eq!(backups, Vec::<PathBuf>::new(), "nothing was dropped");
        for key in [
            "\"games\"",
            "\"settings\"",
            "\"launch_on_startup\"",
            "\"play_time_minutes\"",
            "\"notes\"",
            "\"journals\"",
            "\"translate_region\"",
            "\"future_pref\"",
        ] {
            assert_eq!(text.matches(key).count(), 1, "{key} in {text}");
        }

        // A known setting that could not be read is dropped, never kept
        // beside its default as an unknown one.
        let path = temp_state_path("unreadable_known_field");
        std::fs::write(&path, r#"{"settings":{"scan_on_startup":"yes"}}"#).unwrap();
        let app = AppState::load(path.clone());
        app.save().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        cleanup(&path);
        assert_eq!(text.matches("\"scan_on_startup\"").count(), 1, "{text}");
    }

    /// `save_chats` loads like every other setting: a value of the wrong type
    /// keeps the library and the readable settings and loads saving on, and a
    /// file from before the field existed loads saving on and is saved back
    /// with everything this build does not know.
    #[test]
    fn save_chats_loads_leniently() {
        let path = temp_state_path("save_chats_wrong_type");
        let text =
            format!(r#"{{{TWO_GAMES},"settings":{{"save_chats":"no","launch_on_startup":true}}}}"#);
        std::fs::write(&path, &text).unwrap();
        let app = AppState::load(path.clone());
        let st = app.launcher.lock().clone();
        let minutes: Vec<u64> = st.games.iter().map(|g| g.play_time_minutes).collect();
        let backup = std::fs::read_to_string(path.with_extension("json.bak")).ok();
        println!(
            "wrong type: minutes={minutes:?} save_chats={} launch_on_startup={} load_error={:?}",
            st.settings.save_chats,
            st.settings.launch_on_startup,
            app.load_error()
        );
        cleanup(&path);
        assert_eq!(app.load_error(), None);
        assert_eq!(minutes, [900, 4000], "the library is kept");
        assert!(st.settings.launch_on_startup, "a readable setting is kept");
        assert!(
            st.settings.save_chats,
            "the unreadable value is the default"
        );
        assert_eq!(
            backup.as_deref(),
            Some(text.as_str()),
            "the file is kept as it was"
        );

        let path = temp_state_path("save_chats_older_file");
        let older = format!(
            r#"{{{TWO_GAMES},"settings":{{"hints_first":false,"voice_input":{{"key":"F8"}}}},"journals":[{{"text":"entry"}}]}}"#
        );
        std::fs::write(&path, &older).unwrap();
        let app = AppState::load(path.clone());
        let settings = app.launcher.lock().settings.clone();
        app.save().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let backups: Vec<PathBuf> = backup_names(&path)
            .into_iter()
            .filter(|name| name.exists())
            .collect();
        cleanup(&path);
        let saved: serde_json::Value = serde_json::from_str(&text).unwrap();
        let original: serde_json::Value = serde_json::from_str(&older).unwrap();
        println!(
            "older file: save_chats={} saved settings={}",
            settings.save_chats, saved["settings"]
        );
        assert!(settings.save_chats, "a file without the field saves chats");
        assert!(!settings.hints_first, "the stored settings are kept");
        for pointer in [
            "/journals",
            "/settings/voice_input",
            "/games/1/play_time_minutes",
        ] {
            assert_eq!(
                saved.pointer(pointer),
                original.pointer(pointer),
                "{pointer} changed on save"
            );
        }
        assert_eq!(saved.pointer("/settings/save_chats"), Some(&true.into()));
        assert_eq!(text.matches("\"save_chats\"").count(), 1, "{text}");
        assert_eq!(backups, Vec::<PathBuf>::new(), "nothing was dropped");
    }

    /// A game source a newer build added was rewritten as "manual" on the
    /// next save. It is now written back as stored, and this build still
    /// treats the game as one it did not scan.
    #[test]
    fn a_source_this_build_does_not_know_is_saved_back_unchanged() {
        let path = temp_state_path("unknown_source_saved");
        std::fs::write(
            &path,
            r#"{"games":[{"id":"a","source":"elsewhere"},{"id":"b","source":"steam"},{"id":"c","source":"manual"}]}"#,
        )
        .unwrap();
        let app = AppState::load(path.clone());
        let steam = app
            .launcher
            .lock()
            .games
            .iter()
            .map(|game| game.source == GameSource::Steam)
            .collect::<Vec<_>>();
        app.save().unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let backups = backup_names(&path).iter().any(|name| name.exists());
        cleanup(&path);
        let sources = saved["games"]
            .as_array()
            .unwrap()
            .iter()
            .map(|game| game["source"].clone())
            .collect::<Vec<_>>();
        println!("saved sources {sources:?}, steam {steam:?}");
        assert_eq!(sources, ["elsewhere", "steam", "manual"]);
        assert_eq!(steam, [false, true, false]);
        assert!(!backups, "nothing was dropped");
    }
}
