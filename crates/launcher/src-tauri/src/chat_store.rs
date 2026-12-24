//! Saved chats: each linked game's exchanges, kept on this PC.
//!
//! One file per game key in the app's local data folder, named by a hash of
//! the key: a key may hold a local path, so it never reaches a file name, a
//! log line or the page. A file this run cannot read is never replaced (the
//! same rule as the launcher state): a damaged one is kept as a backup first,
//! and when that fails the game's chat is not saved this run.
//!
//! Every file operation holds the I/O lock; the memory lock is never held
//! across I/O, and is always taken after the I/O lock, never before.

use std::collections::HashMap;
use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use time::{Duration, OffsetDateTime};

use crate::ai::search::{MAX_SEARCH_REPORT_BYTES, SearchReport, resend_answer};
use crate::ai::{ChatMessage, Provider};
use crate::models::UnknownFields;
use crate::state::{
    AppState, READ_ATTEMPTS, READ_RETRY_DELAY, back_up, read_with_retry, should_promote_tmp,
};

/// Exchanges older than this are removed when a chat is loaded or written.
const EXPIRY_DAYS: i64 = 700;
/// The most exchanges sent again with a question.
const MAX_TAIL_EXCHANGES: usize = 20;
/// The most question and answer bytes sent again with a question.
const MAX_TAIL_BYTES: usize = 32 * 1024;
/// The largest chat file, in bytes of compact JSON; the oldest entries go first.
const MAX_FILE_BYTES: usize = 256 * 1024;

const CLEAR_REFUSED: &str = "The game changed -- the chat was not cleared.";
const DELETE_REFUSED_READ_ONLY: &str = "Nothing can be deleted while the library cannot be read.";
pub(crate) const DELETE_PARTIAL: &str = "Some saved chats could not be deleted.";

/// One finished question and answer, as saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavedExchange {
    #[serde(with = "time::serde::rfc3339")]
    pub(crate) saved_at: OffsetDateTime,
    pub(crate) question: String,
    pub(crate) answer: String,
    pub(crate) provider: Provider,
    pub(crate) model: String,
    /// Whether a screenshot went with the question; the image is never kept.
    pub(crate) screenshot: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) search: Option<SearchReport>,
    /// Asked or answered while saving was off: kept on screen and sent again
    /// for the rest of the run, never written to the chat file.
    #[serde(skip)]
    pub(crate) memory_only: bool,
    /// Fields this build does not know, written back as they were read.
    #[serde(flatten)]
    pub(crate) unknown: UnknownFields,
}

/// One entry of a chat file. An entry of a kind this build does not know is
/// dropped at load, like an unreadable one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ChatEntry {
    Exchange(SavedExchange),
}

/// A chat file as written: the key it belongs to, its entries, and the
/// fields this build does not know.
#[derive(Serialize)]
struct StoredChat<'a> {
    key: &'a str,
    entries: Vec<ChatEntry>,
    #[serde(flatten)]
    unknown: &'a UnknownFields,
}

/// What a request takes from the store when it is admitted.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ChatSnapshot {
    pub(crate) display_generation: u64,
    /// Whether the key's chat is the one on screen.
    pub(crate) displayed: bool,
    /// The key's clear generation: a save made under another is dropped.
    pub(crate) clear_generation: u64,
    /// The saved exchanges sent again with the question, oldest first.
    pub(crate) tail: Vec<ChatMessage>,
    /// How many exchanges the chat holds, sent again or not.
    pub(crate) exchanges: usize,
}

/// Whether this run may change saved chats.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StoreMode {
    /// The launcher state could not be read, so nothing is written this run.
    pub(crate) read_only: bool,
    /// Settings has chat saving on. Off, answers stay in memory until quit and
    /// a chat file is read only to clear it.
    pub(crate) saving: bool,
}

/// The store mode now: read-only whenever the launcher state is, and saving as
/// Settings has it, read at every operation so turning it off stops writes at once.
pub(crate) fn store_mode(state: &AppState) -> StoreMode {
    StoreMode {
        read_only: state.load_error().is_some(),
        saving: state.launcher.lock().settings.save_chats,
    }
}

/// Whether the chat on screen is saved, as the page shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum SaveState {
    On,
    /// Settings has chat saving off: this chat lasts until quit.
    Off,
    ReadOnly {
        reason: ReadOnlyReason,
    },
    /// The last change to this chat's files failed; the chat is kept in memory.
    Failed,
    /// This answer alone is too large to keep, so it was not saved.
    Skipped,
}

/// Why a chat is not saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReadOnlyReason {
    /// The launcher state could not be read: nothing is saved this run.
    Library,
    /// This game's chat file could not be read or kept.
    ChatFile,
}

/// The chat the overlay shows: its exchanges, oldest first, and a number that
/// changes whenever another chat is put on screen.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChatView {
    pub(crate) display_generation: u64,
    pub(crate) exchanges: Vec<SavedExchange>,
    pub(crate) save: SaveState,
    /// Part or all of the chat file could not be read and a copy was kept;
    /// handed out once, so the panel says it once per run.
    pub(crate) notice: Option<ChatNotice>,
}

/// Why the chat on screen holds less than its file did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ChatNotice {
    /// The file was not a chat file: the chat starts empty.
    Damaged,
    /// Some entries could not be read and were left out.
    Partial,
}

/// A chat file's name without its extension: a hash of the game key.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ChatHash(String);

impl fmt::Display for ChatHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// FNV-1a (64-bit) of the key's UTF-8 bytes, as 16 lower-case hex digits.
fn file_hash(key: &str) -> ChatHash {
    let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    ChatHash(format!("{hash:016x}"))
}

/// The chat file of `hash` in `dir`.
fn chat_file(dir: &Path, hash: &ChatHash) -> PathBuf {
    dir.join(format!("{hash}.json"))
}

/// The folder chat files are kept in; `None` when the app's local data folder
/// cannot be found, and then every chat loads as empty.
pub(crate) fn chats_dir<R: tauri::Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    app.path()
        .app_local_data_dir()
        .ok()
        .map(|dir| dir.join("chats"))
        .or_else(|| {
            log_no_folder();
            None
        })
}

/// What a chat file held for the key it was read for.
struct Parsed {
    entries: Vec<SavedExchange>,
    /// The file's fields this build does not know.
    unknown: UnknownFields,
    /// Entries that could not be read and were left out.
    dropped: usize,
    /// Whether the file names the key it was read for.
    key_matches: bool,
    /// Whether the file is not a chat file at all.
    corrupt: bool,
}

/// A chat file as read: the key it names, the entries that read, and how
/// many did not.
struct StoredFile {
    key: String,
    entries: Vec<SavedExchange>,
    unknown: UnknownFields,
    dropped: usize,
}

/// Parse a chat file's text; `None` when it is not a chat file. An entry that
/// does not read -- including one naming a provider or a search note this
/// build does not know -- is dropped and counted, never logged: the error
/// could quote the chat.
fn parse_stored(text: &str) -> Option<StoredFile> {
    let serde_json::Value::Object(mut unknown) = serde_json::from_str(text).ok()? else {
        return None;
    };
    let Some(serde_json::Value::String(key)) = unknown.remove("key") else {
        return None;
    };
    let Some(serde_json::Value::Array(raw)) = unknown.remove("entries") else {
        return None;
    };
    let total = raw.len();
    let entries: Vec<SavedExchange> = raw
        .into_iter()
        .filter_map(|entry| serde_json::from_value::<ChatEntry>(entry).ok())
        .map(|ChatEntry::Exchange(exchange)| exchange)
        .collect();
    Some(StoredFile {
        key,
        dropped: total - entries.len(),
        entries,
        unknown,
    })
}

/// Parse a chat file's text read for `key`.
fn parse_chat_file(text: &str, key: &str) -> Parsed {
    parse_stored(text).map_or_else(
        || Parsed {
            entries: Vec::new(),
            unknown: UnknownFields::new(),
            dropped: 0,
            key_matches: true,
            corrupt: true,
        },
        |file| Parsed {
            key_matches: file.key == key,
            entries: file.entries,
            unknown: file.unknown,
            dropped: file.dropped,
            corrupt: false,
        },
    )
}

/// Remove the exchanges saved more than `EXPIRY_DAYS` before `now`; one saved
/// exactly that long ago stays. Returns how many were removed.
fn prune_expired(entries: &mut Vec<SavedExchange>, now: OffsetDateTime) -> usize {
    let Some(cutoff) = now.checked_sub(Duration::days(EXPIRY_DAYS)) else {
        return 0;
    };
    let before = entries.len();
    entries.retain(|exchange| exchange.saved_at >= cutoff);
    before - entries.len()
}

/// The hash a store file belongs to, and whether it is the chat file itself:
/// `<h>.json`, `<h>.json.tmp`, `<h>.json.bak` or `<h>.json.bak.<n>`, where
/// `<h>` is 16 lower-case hex digits. `None` for any other name.
fn store_file(name: &str) -> Option<(&str, bool)> {
    let (hash, rest) = name.split_at_checked(16)?;
    let hex = hash
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    let rest = rest.strip_prefix(".json").filter(|_| hex)?;
    let known = match rest {
        "" | ".tmp" | ".bak" => true,
        _ => rest
            .strip_prefix(".bak.")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
    };
    known.then_some((hash, rest.is_empty()))
}

/// What deleting store files did.
#[derive(Debug, Default)]
struct Deleted {
    /// Chat files (`<h>.json`) deleted.
    chat_files: u32,
    /// Store files that could not be deleted, or a folder that could not be listed.
    failed: usize,
}

/// Delete every store file in `dir` whose hash `matches`; leave any other
/// file. A missing folder holds none.
fn delete_store_files(dir: &Path, matches: impl Fn(&str) -> bool) -> Deleted {
    let mut deleted = Deleted::default();
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(e) if e.kind() == ErrorKind::NotFound => return deleted,
        Err(e) => {
            log_unlisted(e.kind());
            deleted.failed += 1;
            return deleted;
        }
    };
    for item in listing {
        let Ok(item) = item else {
            deleted.failed += 1;
            continue;
        };
        let name = item.file_name();
        let Some((hash, chat_file)) = name.to_str().and_then(store_file) else {
            continue;
        };
        if !matches(hash) {
            continue;
        }
        match std::fs::remove_file(item.path()) {
            Ok(()) => deleted.chat_files += u32::from(chat_file),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => deleted.failed += 1,
        }
    }
    deleted
}

/// Whether a key's file may be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyStatus {
    /// Read, absent, or kept as a backup first.
    Loaded,
    /// Not read, or not kept: never replaced this run.
    Locked,
    /// First used while saving was off, so its file was not read; it is read
    /// before the chat is next saved or cleared, or loaded with saving on.
    Unread,
}

/// One game's chat in memory.
#[derive(Debug)]
struct KeyEntry {
    entries: Vec<SavedExchange>,
    /// The file's fields this build does not know, written back with it.
    unknown: UnknownFields,
    /// Not yet shown: part or all of the file was left out and kept as a copy.
    notice: Option<ChatNotice>,
    status: KeyStatus,
    /// The last change to its files failed.
    write_failed: bool,
}

impl KeyEntry {
    fn with_status(status: KeyStatus) -> Self {
        Self {
            entries: Vec::new(),
            unknown: UnknownFields::new(),
            notice: None,
            status,
            write_failed: false,
        }
    }

    fn empty() -> Self {
        Self::with_status(KeyStatus::Loaded)
    }

    fn locked() -> Self {
        Self::with_status(KeyStatus::Locked)
    }

    fn unread() -> Self {
        Self::with_status(KeyStatus::Unread)
    }
}

#[derive(Debug, Default)]
struct Memory {
    keys: HashMap<String, KeyEntry>,
    /// Per key, a number that changes when its chat is replaced; never shrinks.
    generations: HashMap<String, u64>,
    /// The key on screen and its generation when it was put there.
    displayed: Option<(String, u64)>,
    /// Counts every change of the chat on screen; the first one makes it 1.
    display_generation: u64,
}

/// Every game's saved chat, read on first use.
#[derive(Debug)]
pub(crate) struct ChatStore {
    dir: Option<PathBuf>,
    io: Mutex<()>,
    memory: Mutex<Memory>,
}

impl ChatStore {
    pub(crate) fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            io: Mutex::new(()),
            memory: Mutex::new(Memory::default()),
        }
    }

    /// Read `key`'s chat into memory, once. With saving off the file is not
    /// read and the chat starts empty; the first load with saving on reads it
    /// then. Blocks on file I/O.
    pub(crate) fn load(&self, key: &str, mode: StoreMode) {
        let held = self.memory.lock().keys.get(key).map(|entry| entry.status);
        match held {
            Some(KeyStatus::Unread) if mode.saving => {
                let io = self.io.lock();
                self.merge_unread(key, mode);
                drop(io);
                return;
            }
            Some(_) => return,
            None => {}
        }
        if !mode.saving {
            self.memory
                .lock()
                .keys
                .entry(key.to_owned())
                .or_insert_with(KeyEntry::unread);
            return;
        }
        let io = self.io.lock();
        if self.memory.lock().keys.contains_key(key) {
            return;
        }
        let entry = self.dir.as_deref().map_or_else(KeyEntry::empty, |dir| {
            read_key(dir, key, mode, OffsetDateTime::now_utc())
        });
        // In memory before the I/O lock goes, so the startup pass skips this file.
        self.memory
            .lock()
            .keys
            .entry(key.to_owned())
            .or_insert(entry);
        drop(io);
    }

    /// Read an Unread `key`'s file the way `load` does, put this session's
    /// exchanges after the file's, and return the key's status. Nothing is
    /// read in read-only mode. The caller holds the I/O lock.
    fn read_unread(&self, key: &str, mode: StoreMode) -> KeyStatus {
        let status = self
            .memory
            .lock()
            .keys
            .get(key)
            .map_or(KeyStatus::Locked, |entry| entry.status);
        if status != KeyStatus::Unread || mode.read_only {
            return status;
        }
        let read = self.dir.as_deref().map_or_else(KeyEntry::empty, |dir| {
            read_key(dir, key, mode, OffsetDateTime::now_utc())
        });
        if let Some(entry) = self.memory.lock().keys.get_mut(key) {
            let session = std::mem::replace(&mut entry.entries, read.entries);
            entry.entries.extend(session);
            entry.unknown = read.unknown;
            entry.notice = read.notice;
            entry.status = read.status;
        }
        read.status
    }

    /// `read_unread` for a load. When the file added exchanges to the chat on
    /// screen, it counts as another chat, so the next `show` gives it a new
    /// generation and the page replaces what it shows. The caller holds the
    /// I/O lock.
    fn merge_unread(&self, key: &str, mode: StoreMode) {
        let held = |memory: &Memory| memory.keys.get(key).map_or(0, |entry| entry.entries.len());
        let before = held(&self.memory.lock());
        self.read_unread(key, mode);
        let mut memory = self.memory.lock();
        let on_screen = memory
            .displayed
            .as_ref()
            .is_some_and(|(shown, _)| shown == key);
        if on_screen && held(&memory) > before {
            memory.displayed = None;
        }
    }

    /// Put `key`'s chat on screen and return it. Showing the chat already on
    /// screen keeps its generation, so the page keeps what it shows.
    pub(crate) fn show(&self, key: &str, mode: StoreMode) -> ChatView {
        let mut memory = self.memory.lock();
        let generation = memory.generations.get(key).copied().unwrap_or(0);
        let on_screen = memory
            .displayed
            .as_ref()
            .is_some_and(|(shown, at)| shown == key && *at == generation);
        if !on_screen {
            memory.display_generation += 1;
            memory.displayed = Some((key.to_owned(), generation));
        }
        let (exchanges, save, notice) = memory.keys.get_mut(key).map_or_else(
            || (Vec::new(), save_state(mode, KeyStatus::Locked, false), None),
            |entry| {
                (
                    entry.entries.clone(),
                    save_state(mode, entry.status, entry.write_failed),
                    entry.notice.take(),
                )
            },
        );
        ChatView {
            display_generation: memory.display_generation,
            exchanges,
            save,
            notice,
        }
    }

    /// What a request for `key` to `provider` sends again and checks, under one
    /// hold of the memory lock and without I/O.
    pub(crate) fn snapshot(&self, key: &str, provider: Provider) -> ChatSnapshot {
        let memory = self.memory.lock();
        let clear_generation = memory.generations.get(key).copied().unwrap_or(0);
        ChatSnapshot {
            display_generation: memory.display_generation,
            displayed: memory
                .displayed
                .as_ref()
                .is_some_and(|(shown, at)| shown == key && *at == clear_generation),
            clear_generation,
            tail: memory
                .keys
                .get(key)
                .map_or_else(Vec::new, |chat| resend_tail(&chat.entries, provider)),
            exchanges: memory.keys.get(key).map_or(0, |chat| chat.entries.len()),
        }
    }

    /// The number of the chat on screen now.
    pub(crate) fn display_generation(&self) -> u64 {
        self.memory.lock().display_generation
    }

    /// Save a finished answer to `key`'s chat and return the chat's status.
    /// Dropped when the chat was cleared or deleted since the request was
    /// admitted (`clear_generation`); `None` saves nothing. Expired exchanges
    /// go first; an answer too large to keep on its own is not saved
    /// (`Skipped`), and the oldest exchanges go until the file fits. A chat
    /// that may not be written, or with saving off, is fitted the same way, in
    /// memory only. With saving on, a chat first used while it was off reads
    /// its file first. An answer saved with saving off, or to a question asked
    /// while it was off (`memory_only`), stays in memory only, also through
    /// later saves. Blocks on file I/O.
    pub(crate) fn append_exchange(
        &self,
        key: &str,
        clear_generation: u64,
        entry: Option<SavedExchange>,
        mode: StoreMode,
    ) -> SaveState {
        let io = self.io.lock();
        if mode.saving {
            self.read_unread(key, mode);
        }
        let mut memory = self.memory.lock();
        let current = memory.generations.get(key).copied().unwrap_or(0);
        let Some(chat) = memory.keys.get_mut(key) else {
            return save_state(mode, KeyStatus::Locked, false);
        };
        let Some(mut entry) = entry.filter(|_| current == clear_generation) else {
            return save_state(mode, chat.status, chat.write_failed);
        };
        // Saving off when it was asked or now: this run keeps it, the file never.
        entry.memory_only |= !mode.saving;
        let to_file = !entry.memory_only;
        let hash = file_hash(key);
        let expired = prune_expired(&mut chat.entries, OffsetDateTime::now_utc());
        let kept = if let Some(bytes) = too_large(key, &entry) {
            log_skipped(&hash, bytes);
            false
        } else {
            chat.entries.push(entry);
            fit_file(key, &chat.unknown, &mut chat.entries);
            true
        };
        let answer_state = |state| if kept { state } else { skipped(state) };
        if mode.read_only
            || !mode.saving
            || chat.status != KeyStatus::Loaded
            || (!(kept && to_file) && expired == 0)
        {
            return answer_state(save_state(mode, chat.status, chat.write_failed));
        }
        // A chat left with no exchange to write has no file.
        let text = chat
            .entries
            .iter()
            .any(|exchange| !exchange.memory_only)
            .then(|| file_json(key, &chat.unknown, &chat.entries));
        drop(memory);
        let written = self.dir.as_deref().map(|dir| {
            text.map_or_else(
                || remove_chat(dir, &hash),
                |text| text.and_then(|text| write_chat(dir, &hash, &text)),
            )
        });
        let failed = match written {
            Some(Ok(())) => false,
            Some(Err(e)) => {
                log_write_failed(&hash, e.kind());
                true
            }
            None => true,
        };
        if let Some(chat) = self.memory.lock().keys.get_mut(key) {
            chat.write_failed = failed;
        }
        drop(io);
        answer_state(if failed {
            SaveState::Failed
        } else {
            SaveState::On
        })
    }

    /// No chat is on screen.
    pub(crate) fn hide(&self) {
        self.memory.lock().displayed = None;
    }

    /// No chat is on screen, when the one on screen is `key`'s: a load that
    /// lost the race to a newer one leaves the newer chat where it is.
    pub(crate) fn hide_if(&self, key: &str) {
        let mut memory = self.memory.lock();
        if memory
            .displayed
            .as_ref()
            .is_some_and(|(shown, _)| shown == key)
        {
            memory.displayed = None;
        }
    }

    /// Start the chat on screen afresh: empty it and delete its file, `.tmp`
    /// and backups. Refused unless `key` is the game on screen and
    /// `display_generation` is the page's current one. A Locked chat's files,
    /// and every file in read-only mode, stay as they are; saving off, the
    /// files are deleted too. Blocks on file I/O.
    pub(crate) fn clear(
        &self,
        key: Option<&str>,
        display_generation: u64,
        mode: StoreMode,
    ) -> Result<ChatView, String> {
        // Held throughout, so no write of this chat lands between the check and the delete.
        let io = self.io.lock();
        let mut memory = self.memory.lock();
        let Some(key) = key.filter(|key| {
            memory.display_generation == display_generation
                && memory
                    .displayed
                    .as_ref()
                    .is_some_and(|(shown, _)| shown == key)
        }) else {
            return Err(CLEAR_REFUSED.to_owned());
        };
        let generation = memory.generations.entry(key.to_owned()).or_insert(0);
        *generation += 1;
        let generation = *generation;
        memory.display_generation += 1;
        memory.displayed = Some((key.to_owned(), generation));
        let display_generation = memory.display_generation;
        let status = memory.keys.get_mut(key).map_or(KeyStatus::Locked, |entry| {
            entry.entries.clear();
            entry.unknown.clear();
            entry.notice = None;
            entry.status
        });
        drop(memory);
        // A file not read yet is read first, under the load rules: one that
        // cannot be read or kept is Locked and stays. What it held is not shown.
        let status = if status == KeyStatus::Unread {
            let read = self.read_unread(key, mode);
            if let Some(entry) = self.memory.lock().keys.get_mut(key) {
                entry.entries.clear();
                entry.unknown.clear();
                entry.notice = None;
            }
            read
        } else {
            status
        };

        let mut write_failed = false;
        if !mode.read_only && status == KeyStatus::Loaded {
            if let Some(dir) = self.dir.as_deref() {
                let hash = file_hash(key);
                let deleted = delete_store_files(dir, |h| h == hash.0);
                if deleted.failed > 0 {
                    log_clear_failed(&hash, deleted.failed);
                }
                write_failed = deleted.failed > 0;
            }
            if let Some(entry) = self.memory.lock().keys.get_mut(key) {
                entry.write_failed = write_failed;
            }
        }
        drop(io);
        Ok(ChatView {
            display_generation,
            exchanges: Vec::new(),
            save: save_state(mode, status, write_failed),
            notice: None,
        })
    }

    /// Delete every saved chat -- every game's file, `.tmp` and backups,
    /// Locked ones too -- and empty the store; any other file in the folder
    /// stays. Returns how many chat files were deleted. Refused in read-only
    /// mode before any file is touched. Blocks on file I/O.
    pub(crate) fn delete_all(&self, mode: StoreMode) -> Result<u32, String> {
        if mode.read_only {
            return Err(DELETE_REFUSED_READ_ONLY.to_owned());
        }
        let io = self.io.lock();
        let deleted = self
            .dir
            .as_deref()
            .map_or_else(Deleted::default, |dir| delete_store_files(dir, |_| true));
        let mut memory = self.memory.lock();
        let Memory {
            keys, generations, ..
        } = &mut *memory;
        // A request answered for any chat emptied here must not save into it.
        let emptied: Vec<String> = keys.drain().map(|(key, _)| key).collect();
        for key in emptied {
            generations.entry(key).or_insert(0);
        }
        *generations = std::mem::take(generations)
            .into_iter()
            .map(|(key, generation)| (key, generation + 1))
            .collect();
        memory.displayed = None;
        memory.display_generation += 1;
        drop(memory);
        drop(io);
        log_deleted_all(deleted.chat_files, deleted.failed);
        if deleted.failed > 0 {
            Err(DELETE_PARTIAL.to_owned())
        } else {
            Ok(deleted.chat_files)
        }
    }

    /// Remove, once at startup, what is past the 700-day limit in every saved
    /// chat not in memory -- with saving off too: expired exchanges, and
    /// backups and leftover `.tmp` files that old. A chat file that cannot be
    /// read, or holds another game's chat, goes only once it is that old by
    /// its modification time; one that cannot be deleted is tried again at
    /// the next start. Nothing changes in read-only mode, and nothing is added
    /// to memory. Takes the I/O lock per file. Blocks on file I/O.
    pub(crate) fn startup_pass(&self, mode: StoreMode, now: OffsetDateTime) {
        let Some(dir) = self.dir.as_deref().filter(|_| !mode.read_only) else {
            return;
        };
        let Some(cutoff) = now.checked_sub(Duration::days(EXPIRY_DAYS)) else {
            return;
        };
        let names: Vec<String> = match std::fs::read_dir(dir) {
            Ok(listing) => listing
                .filter_map(|item| item.ok()?.file_name().into_string().ok())
                .collect(),
            Err(e) if e.kind() == ErrorKind::NotFound => return,
            Err(e) => {
                log_unlisted(e.kind());
                return;
            }
        };
        let (mut rewritten, mut deleted, mut failed) = (0, 0, 0);
        for name in names {
            let Some((hash, chat_file)) = store_file(&name) else {
                continue;
            };
            let hash = ChatHash(hash.to_owned());
            let io = self.io.lock();
            let in_memory = self
                .memory
                .lock()
                .keys
                .keys()
                .any(|key| file_hash(key) == hash);
            let outcome = if in_memory {
                Expired::Left
            } else if chat_file {
                expire_chat(dir, &hash, now, cutoff)
            } else {
                let path = dir.join(&name);
                let tmp = path.extension().is_some_and(|ext| ext == "tmp");
                expire_copy(&path, tmp, cutoff)
            };
            drop(io);
            match outcome {
                Expired::Left => {}
                Expired::Rewritten => rewritten += 1,
                Expired::Deleted => deleted += 1,
                Expired::Failed => failed += 1,
            }
        }
        log_expired_at_start(rewritten, deleted, failed);
    }
}

/// What the startup pass did to one store file.
enum Expired {
    Left,
    Rewritten,
    Deleted,
    /// It could not be changed; tried again at the next start.
    Failed,
}

/// Delete the store file at `path`.
fn delete_expired(path: &Path) -> Expired {
    match std::fs::remove_file(path) {
        Ok(()) => Expired::Deleted,
        Err(e) if e.kind() == ErrorKind::NotFound => Expired::Left,
        Err(_) => Expired::Failed,
    }
}

/// Delete the store file at `path` when it was last changed before `cutoff`;
/// one whose time cannot be read stays.
fn delete_if_older(path: &Path, cutoff: OffsetDateTime) -> Expired {
    let older = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .is_ok_and(|at| at < SystemTime::from(cutoff));
    if older {
        delete_expired(path)
    } else {
        Expired::Left
    }
}

/// Remove the expired exchanges of the chat file `hash` in `dir`: rewrite it
/// with the rest, or delete it when none remain. A damaged file is kept as a
/// backup first, and stays as it is when that fails. A file that cannot be
/// read, or whose key is not the one its name is the hash of, is deleted only
/// once it was last changed before `cutoff`.
fn expire_chat(
    dir: &Path,
    hash: &ChatHash,
    now: OffsetDateTime,
    cutoff: OffsetDateTime,
) -> Expired {
    let path = chat_file(dir, hash);
    let text = match read_with_retry(
        &path,
        READ_ATTEMPTS,
        READ_RETRY_DELAY,
        |path| std::fs::read_to_string(path),
        |attempt, e| log_read_retry(hash, attempt, e.kind()),
    ) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Expired::Left,
        Err(_) => return delete_if_older(&path, cutoff),
    };
    let Some(mut file) = parse_stored(&text).filter(|file| file_hash(&file.key) == *hash) else {
        return delete_if_older(&path, cutoff);
    };
    if prune_expired(&mut file.entries, now) == 0 {
        return Expired::Left;
    }
    if file.dropped > 0 {
        match back_up(&path, text.as_bytes()) {
            Ok(kept) if kept.reused => log_backup_reused(hash),
            Ok(_) => log_backed_up(hash),
            Err(e) => {
                log_expiry_failed(hash, e.kind());
                return Expired::Failed;
            }
        }
    }
    let emptied = file.entries.is_empty();
    let written = if emptied {
        remove_chat(dir, hash)
    } else {
        file_json(&file.key, &file.unknown, &file.entries)
            .and_then(|text| write_chat(dir, hash, &text))
    };
    match written {
        Ok(()) if emptied => Expired::Deleted,
        Ok(()) => Expired::Rewritten,
        Err(e) => {
            log_expiry_failed(hash, e.kind());
            Expired::Failed
        }
    }
}

/// Delete an expired copy of a chat file at `path`: a leftover `.tmp` last
/// changed before `cutoff`, or a backup whose newest exchange was saved before
/// it -- by its modification time when it holds no exchange that reads, or
/// one that does not, whose age this build cannot tell.
fn expire_copy(path: &Path, tmp: bool, cutoff: OffsetDateTime) -> Expired {
    let newest = (!tmp)
        .then(|| std::fs::read_to_string(path).ok())
        .flatten()
        .and_then(|text| parse_stored(&text))
        .filter(|file| file.dropped == 0)
        .and_then(|file| file.entries.iter().map(|exchange| exchange.saved_at).max());
    match newest {
        Some(newest) if newest < cutoff => delete_expired(path),
        Some(_) => Expired::Left,
        None => delete_if_older(path, cutoff),
    }
}

const fn save_state(mode: StoreMode, status: KeyStatus, write_failed: bool) -> SaveState {
    if mode.read_only {
        SaveState::ReadOnly {
            reason: ReadOnlyReason::Library,
        }
    } else if matches!(status, KeyStatus::Locked) {
        SaveState::ReadOnly {
            reason: ReadOnlyReason::ChatFile,
        }
    } else if !mode.saving {
        SaveState::Off
    } else if write_failed {
        SaveState::Failed
    } else {
        SaveState::On
    }
}

/// What a save reports when its answer was not kept: `Skipped`, unless the
/// chat is not saved at all.
const fn skipped(state: SaveState) -> SaveState {
    match state {
        SaveState::On | SaveState::Failed | SaveState::Skipped => SaveState::Skipped,
        SaveState::Off | SaveState::ReadOnly { .. } => state,
    }
}

/// The size of `value` as compact JSON; one that cannot be written counts as
/// too large for any limit.
fn compact_len<T: Serialize + ?Sized>(value: &T) -> usize {
    serde_json::to_vec(value)
        .as_ref()
        .map_or(usize::MAX, Vec::len)
}

/// The size that keeps `entry` from being saved at all: a search report over
/// `MAX_SEARCH_REPORT_BYTES`, or a file holding only it over `MAX_FILE_BYTES`.
fn too_large(key: &str, entry: &SavedExchange) -> Option<usize> {
    let report = entry.search.as_ref().map_or(0, compact_len);
    if report > MAX_SEARCH_REPORT_BYTES {
        return Some(report);
    }
    let alone = compact_len(&StoredChat {
        key,
        entries: vec![ChatEntry::Exchange(entry.clone())],
        unknown: &UnknownFields::new(),
    });
    (alone > MAX_FILE_BYTES).then_some(alone)
}

/// Drop the oldest of `entries` until those written make a file of at most
/// `MAX_FILE_BYTES`. Those kept in memory only are capped the same way on
/// their own, so they never push a written one out of the file. The newest of
/// each always stays: `too_large` let it in.
fn fit_file(key: &str, unknown: &UnknownFields, entries: &mut Vec<SavedExchange>) {
    let empty = compact_len(&StoredChat {
        key,
        entries: Vec::new(),
        unknown,
    });
    for memory_only in [false, true] {
        fit_part(empty, entries, memory_only);
    }
}

/// `fit_file` for the `entries` whose `memory_only` is `memory_only`, in a
/// file that is `empty` bytes long without them.
fn fit_part(empty: usize, entries: &mut Vec<SavedExchange>, memory_only: bool) {
    let sizes: Vec<usize> = entries
        .iter()
        .filter(|exchange| exchange.memory_only == memory_only)
        .map(|exchange| compact_len(&ChatEntry::Exchange(exchange.clone())))
        .collect();
    // Compact JSON: the empty file, every entry, and a comma between two.
    let mut total = sizes.iter().fold(
        empty.saturating_add(sizes.len().saturating_sub(1)),
        |total, size| total.saturating_add(*size),
    );
    let mut dropped = 0;
    for size in sizes.iter().take(sizes.len().saturating_sub(1)) {
        if total <= MAX_FILE_BYTES {
            break;
        }
        total = total.saturating_sub(size.saturating_add(1));
        dropped += 1;
    }
    let mut seen = 0;
    entries.retain(|exchange| {
        if exchange.memory_only != memory_only {
            return true;
        }
        seen += 1;
        seen > dropped
    });
}

/// `key`'s chat file holding `entries`, as written: those kept in memory
/// only are left out.
fn file_json(
    key: &str,
    unknown: &UnknownFields,
    entries: &[SavedExchange],
) -> std::io::Result<String> {
    let stored = StoredChat {
        key,
        unknown,
        entries: entries
            .iter()
            .filter(|exchange| !exchange.memory_only)
            .cloned()
            .map(ChatEntry::Exchange)
            .collect(),
    };
    serde_json::to_string(&stored).map_err(std::io::Error::from)
}

/// Remove `hash`'s chat file and its `.tmp` from `dir`; its backups stay.
fn remove_chat(dir: &Path, hash: &ChatHash) -> std::io::Result<()> {
    let path = chat_file(dir, hash);
    for file in [path.with_extension("json.tmp"), path] {
        match std::fs::remove_file(file) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            Ok(()) | Err(_) => {}
        }
    }
    Ok(())
}

/// The exchanges a request to `provider` sends again, oldest first: each
/// question as a user turn and its answer as an assistant turn. The newest
/// `MAX_TAIL_EXCHANGES` at most, and only while their text stays within
/// `MAX_TAIL_BYTES`; a newest exchange over it is sent alone, cut to it, so a
/// chat that holds an exchange always sends one.
fn resend_tail(entries: &[SavedExchange], provider: Provider) -> Vec<ChatMessage> {
    let mut bytes = 0_usize;
    let mut sent = Vec::new();
    for exchange in entries.iter().rev().take(MAX_TAIL_EXCHANGES) {
        let answer = resend_answer(provider, &exchange.answer, exchange.search.as_ref());
        bytes = bytes
            .saturating_add(exchange.question.len())
            .saturating_add(answer.len());
        if bytes > MAX_TAIL_BYTES {
            if sent.is_empty() {
                let question = cut_to(&exchange.question, MAX_TAIL_BYTES);
                let answer = cut_to(answer, MAX_TAIL_BYTES - question.len());
                sent.push((question, answer));
            }
            break;
        }
        sent.push((exchange.question.as_str(), answer));
    }
    sent.into_iter()
        .rev()
        .flat_map(|(question, answer)| {
            [
                ChatMessage {
                    role: "user".to_owned(),
                    content: question.to_owned(),
                },
                ChatMessage {
                    role: "assistant".to_owned(),
                    content: answer.to_owned(),
                },
            ]
        })
        .collect()
}

/// The start of `text`, at most `bytes` long, cut on a character boundary.
fn cut_to(text: &str, bytes: usize) -> &str {
    text.get(..text.floor_char_boundary(bytes))
        .unwrap_or_default()
}

/// Replace `hash`'s chat file in `dir` with `text` atomically: write a
/// `.tmp`, flush it to disk, then rename it over the file.
fn write_chat(dir: &Path, hash: &ChatHash, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    std::fs::create_dir_all(dir)?;
    let path = chat_file(dir, hash);
    let tmp = path.with_extension("json.tmp");
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    crate::state::rename_with_retry(
        &tmp,
        &path,
        READ_ATTEMPTS,
        READ_RETRY_DELAY,
        |from, to| std::fs::rename(from, to),
        |attempt, e| log_write_retry(hash, attempt, e.kind()),
    )
}

/// Read `key`'s file in `dir`. A file that cannot be read, or holds another
/// key's chat, is Locked. A damaged one is kept as a backup and the chat starts
/// from what could be read; read-only, or when no backup can be written, it is
/// Locked instead and what could be read is shown.
fn read_key(dir: &Path, key: &str, mode: StoreMode, now: OffsetDateTime) -> KeyEntry {
    let hash = file_hash(key);
    let path = chat_file(dir, &hash);
    let tmp = path.with_extension("json.tmp");
    let probe = std::fs::metadata(&path);
    if should_promote_tmp(probe.err().map(|e| e.kind()), tmp.exists()) {
        if mode.read_only {
            log_not_promoted(&hash);
            return KeyEntry::locked();
        }
        if let Err(e) = std::fs::rename(&tmp, &path) {
            log_promote_failed(&hash, e.kind());
            return KeyEntry::locked();
        }
        log_promoted(&hash);
    }
    let bytes = match read_with_retry(
        &path,
        READ_ATTEMPTS,
        READ_RETRY_DELAY,
        |path| std::fs::read(path),
        |attempt, e| log_read_retry(&hash, attempt, e.kind()),
    ) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return KeyEntry::empty(),
        Err(e) => {
            log_unreadable(&hash, e.kind());
            return KeyEntry::locked();
        }
    };
    // Bytes that are not UTF-8 (an editor's UTF-16 save) parse as nothing, so
    // they are a damaged file: kept as a backup, the chat starting empty.
    let parsed = parse_chat_file(std::str::from_utf8(&bytes).unwrap_or_default(), key);
    if !parsed.key_matches {
        log_key_mismatch(&hash);
        return KeyEntry::locked();
    }
    let mut status = KeyStatus::Loaded;
    let mut notice = None;
    if parsed.corrupt || parsed.dropped > 0 {
        if mode.read_only {
            status = KeyStatus::Locked;
        } else {
            match back_up(&path, &bytes) {
                Ok(kept) if kept.reused => log_backup_reused(&hash),
                Ok(_) => log_backed_up(&hash),
                Err(e) => {
                    log_backup_failed(&hash, e.kind());
                    status = KeyStatus::Locked;
                }
            }
        }
        if status == KeyStatus::Loaded {
            notice = Some(if parsed.corrupt {
                ChatNotice::Damaged
            } else {
                ChatNotice::Partial
            });
        }
    }
    let mut entries = parsed.entries;
    let expired = prune_expired(&mut entries, now);
    log_loaded(&hash, entries.len(), parsed.dropped, expired);
    KeyEntry {
        entries,
        unknown: parsed.unknown,
        notice,
        status,
        write_failed: false,
    }
}

// Every store log line is built here, from the file hash, counts and error
// kinds only: never a key, a path or a serde error, which could quote a chat.

fn log_no_folder() {
    tracing::warn!("Saved chats are off this run: the app data folder could not be found");
}

fn log_not_promoted(hash: &ChatHash) {
    tracing::warn!("Chat {hash}: a leftover .tmp was not used, as nothing is written this run");
}

fn log_promote_failed(hash: &ChatHash, kind: ErrorKind) {
    tracing::warn!("Chat {hash}: the leftover .tmp could not be used ({kind}); not saved this run");
}

fn log_promoted(hash: &ChatHash) {
    tracing::info!("Chat {hash}: used the leftover .tmp, as the chat file was missing");
}

fn log_read_retry(hash: &ChatHash, attempt: u32, kind: ErrorKind) {
    tracing::warn!("Chat {hash}: reading failed (attempt {attempt} of {READ_ATTEMPTS}): {kind}");
}

fn log_write_retry(hash: &ChatHash, attempt: u32, kind: ErrorKind) {
    tracing::warn!(
        "Chat {hash}: replacing the file failed (attempt {attempt} of {READ_ATTEMPTS}): {kind}"
    );
}

fn log_unreadable(hash: &ChatHash, kind: ErrorKind) {
    tracing::warn!("Chat {hash}: the file could not be read ({kind}); not saved this run");
}

fn log_key_mismatch(hash: &ChatHash) {
    tracing::warn!("Chat {hash}: the file belongs to another game; left alone, not saved this run");
}

fn log_backed_up(hash: &ChatHash) {
    tracing::warn!("Chat {hash}: kept a copy of the damaged file");
}

fn log_backup_reused(hash: &ChatHash) {
    tracing::info!("Chat {hash}: a copy of the damaged file is already kept");
}

fn log_backup_failed(hash: &ChatHash, kind: ErrorKind) {
    tracing::warn!(
        "Chat {hash}: the damaged file could not be kept ({kind}); left alone, not saved this run"
    );
}

fn log_loaded(hash: &ChatHash, entries: usize, dropped: usize, expired: usize) {
    tracing::info!(
        "Chat {hash}: loaded {entries} entries ({dropped} unreadable, {expired} expired)"
    );
}

fn log_unlisted(kind: ErrorKind) {
    tracing::warn!("Saved chats: the chats folder could not be listed ({kind})");
}

fn log_clear_failed(hash: &ChatHash, failed: usize) {
    tracing::warn!("Chat {hash}: cleared, but {failed} file(s) could not be deleted");
}

fn log_write_failed(hash: &ChatHash, kind: ErrorKind) {
    tracing::warn!("Chat {hash}: the answer could not be saved ({kind}); kept until you quit");
}

fn log_skipped(hash: &ChatHash, bytes: usize) {
    tracing::info!("Chat {hash}: an answer of {bytes} bytes is too large to save; not kept");
}

fn log_deleted_all(deleted: u32, failed: usize) {
    tracing::info!("Saved chats: deleted {deleted} chat(s); {failed} file(s) could not be deleted");
}

fn log_expiry_failed(hash: &ChatHash, kind: ErrorKind) {
    tracing::warn!(
        "Chat {hash}: its expired entries could not be removed ({kind}); tried again at the next start"
    );
}

fn log_expired_at_start(rewritten: usize, deleted: usize, failed: usize) {
    tracing::info!(
        "Saved chats at start: {rewritten} file(s) rewritten and {deleted} deleted for expiry; {failed} could not be changed"
    );
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ai::search::{SearchNote, SearchReport, SearchSource};
    use std::path::Path;

    const WRITABLE: StoreMode = StoreMode {
        read_only: false,
        saving: true,
    };
    const READ_ONLY: StoreMode = StoreMode {
        read_only: true,
        saving: true,
    };
    const OFF: StoreMode = StoreMode {
        read_only: false,
        saving: false,
    };
    const LOCKED: SaveState = SaveState::ReadOnly {
        reason: ReadOnlyReason::ChatFile,
    };
    /// The only parameter types a log formatter may take: none can hold a key.
    const LOG_PARAMETER_TYPES: [&str; 5] = ["&ChatHash", "usize", "u32", "u64", "ErrorKind"];

    /// A fresh directory per test (process id + label), removed first.
    pub(crate) fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aigc_launcher_chats_{}_{label}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub(crate) fn exchange(question: &str, saved_at: OffsetDateTime) -> SavedExchange {
        SavedExchange {
            saved_at,
            question: question.to_owned(),
            answer: "Go north.".to_owned(),
            provider: Provider::Gemini,
            model: "test-model".to_owned(),
            screenshot: false,
            search: None,
            memory_only: false,
            unknown: UnknownFields::new(),
        }
    }

    fn entry(exchange: &SavedExchange) -> serde_json::Value {
        serde_json::to_value(ChatEntry::Exchange(exchange.clone())).unwrap()
    }

    fn file_text(key: &str, entries: &[serde_json::Value]) -> String {
        serde_json::json!({ "key": key, "entries": entries }).to_string()
    }

    pub(crate) fn path_of(dir: &Path, key: &str) -> PathBuf {
        chat_file(dir, &file_hash(key))
    }

    /// What a fresh store shows for `key` after loading it.
    fn view(dir: &Path, key: &str, mode: StoreMode) -> ChatView {
        let store = ChatStore::new(Some(dir.to_owned()));
        store.load(key, mode);
        store.show(key, mode)
    }

    /// Save one exchange for `key` the way a request does, in a fresh store
    /// that loaded and showed it first; returns the save status.
    fn append_to(dir: &Path, key: &str, mode: StoreMode) -> SaveState {
        let store = ChatStore::new(Some(dir.to_owned()));
        store.load(key, mode);
        store.show(key, mode);
        let snapshot = store.snapshot(key, Provider::Gemini);
        store.append_exchange(
            key,
            snapshot.clear_generation,
            Some(exchange("Saved?", OffsetDateTime::now_utc())),
            mode,
        )
    }

    fn questions(view: &ChatView) -> Vec<&str> {
        view.exchanges.iter().map(|x| x.question.as_str()).collect()
    }

    /// A listed file: name, size and modification time.
    type Listed = (String, u64, SystemTime);

    /// Every file in `dir`, sorted.
    fn listing(dir: &Path) -> Vec<Listed> {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let meta = entry.metadata().unwrap();
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    meta.len(),
                    meta.modified().unwrap(),
                )
            })
            .collect();
        files.sort();
        files
    }

    /// Every string anywhere in `value`.
    fn strings(value: &serde_json::Value, found: &mut Vec<String>) {
        match value {
            serde_json::Value::String(text) => found.push(text.clone()),
            serde_json::Value::Array(items) => items.iter().for_each(|v| strings(v, found)),
            serde_json::Value::Object(map) => {
                for (key, v) in map {
                    found.push(key.clone());
                    strings(v, found);
                }
            }
            serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            }
        }
    }

    #[test]
    fn file_names_hide_the_key() {
        for (key, expected) in [
            ("", "cbf29ce484222325"),
            ("a", "af63dc4c8601ec8c"),
            ("foobar", "85944171f73967e8"),
        ] {
            let hash = file_hash(key).to_string();
            println!("file_hash({key:?}) = {hash}");
            assert_eq!(hash, expected, "the hash of {key:?}");
        }

        let dir = temp_dir("names");
        let key = r"exe:c:\games\foo\foo.exe";
        let path = path_of(&dir, key);
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        println!("file name: {name}");
        let (stem, extension) = name.split_once('.').unwrap();
        assert_eq!(extension, "json", "{name}");
        assert!(
            stem.len() == 16
                && stem
                    .chars()
                    .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "not 16 lower-case hex digits: {name}"
        );

        std::fs::write(
            &path,
            file_text(
                key,
                &[entry(&exchange("Where next?", OffsetDateTime::now_utc()))],
            ),
        )
        .unwrap();
        let shown = serde_json::to_value(view(&dir, key, WRITABLE)).unwrap();
        let mut found = Vec::new();
        strings(&shown, &mut found);
        println!("strings in the view: {found:?}");
        assert!(found.iter().any(|s| s == "Where next?"), "{found:?}");
        assert!(!found.iter().any(|s| s == key), "the view names the key");
        drop(std::fs::remove_dir_all(&dir));

        // Every log line is built by a formatter that cannot take the key.
        let code = crate::util::strip_test_modules(include_str!("chat_store.rs"));
        let mut rest = code.as_str();
        let mut formatters = 0;
        while let Some((_, after)) = rest.split_once("fn log_") {
            let (signature, tail) = after
                .split_once(')')
                .expect("a log formatter's parameter list is not closed");
            rest = tail;
            formatters += 1;
            println!("fn log_{signature})");
            let (_, params) = signature
                .split_once('(')
                .expect("a log formatter has no parameter list");
            for param in params.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                let ty = param.split_once(':').map_or("", |(_, ty)| ty.trim());
                assert!(
                    LOG_PARAMETER_TYPES.contains(&ty),
                    "log_{signature}): `{param}` is not one of {LOG_PARAMETER_TYPES:?}"
                );
            }
        }
        assert!(formatters > 0, "no log formatter found in chat_store.rs");
    }

    fn tmp_of(path: &Path) -> PathBuf {
        path.with_extension("json.tmp")
    }

    fn bak_of(path: &Path) -> PathBuf {
        path.with_extension("json.bak")
    }

    fn good() -> serde_json::Value {
        entry(&exchange("Where next?", OffsetDateTime::now_utc()))
    }

    #[test]
    fn unreadable_chats_are_never_replaced() {
        let dir = temp_dir("unreadable");
        unreadable_paths_are_locked(&dir);
        damaged_files_are_kept_first(&dir);
        a_leftover_tmp_is_used_only_without_a_file(&dir);
        another_keys_file_is_locked(&dir);
        drop(std::fs::remove_dir_all(&dir));
    }

    fn unreadable_paths_are_locked(dir: &Path) {
        // A directory where the file should be.
        let key = "exe:directory";
        let path = path_of(dir, key);
        std::fs::create_dir(&path).unwrap();
        let shown = view(dir, key, WRITABLE);
        println!("directory: {:?}", shown.save);
        assert_eq!(shown.save, LOCKED, "a directory at the file name");
        let saved = append_to(dir, key, WRITABLE);
        println!("directory, an answer: {saved:?}");
        assert_eq!(saved, LOCKED, "an answer for a directory at the file name");
        assert!(path.is_dir(), "the directory was touched");
        assert!(!tmp_of(&path).exists(), "a .tmp was written");
        assert!(!bak_of(&path).exists(), "a backup was written");

        // A file this user cannot read.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let good = good();
            let key = "exe:no-access";
            let path = path_of(dir, key);
            let text = file_text(key, std::slice::from_ref(&good));
            std::fs::write(&path, &text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::read(&path).is_ok() {
                println!("no access: skipped, the file is still readable (running as root?)");
            } else {
                let shown = view(dir, key, WRITABLE);
                println!("no access: {:?}", shown.save);
                assert_eq!(shown.save, LOCKED, "an unreadable file");
                let saved = append_to(dir, key, WRITABLE);
                println!("no access, an answer: {saved:?}");
                assert_eq!(saved, LOCKED, "an answer for an unreadable file");
            }
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                text,
                "the file changed"
            );
            assert!(!bak_of(&path).exists(), "a backup was written");
        }
    }

    fn damaged_files_are_kept_first(dir: &Path) {
        let good = good();
        // Corrupt bytes: kept as they were, and the chat starts empty.
        let key = "exe:corrupt";
        let path = path_of(dir, key);
        let corrupt = format!("{{\"key\":\"{key}\",\"entries\":[");
        std::fs::write(&path, &corrupt).unwrap();
        let shown = view(dir, key, WRITABLE);
        println!(
            "corrupt: {:?}, {} exchanges",
            shown.save,
            shown.exchanges.len()
        );
        assert_eq!(shown.save, SaveState::On, "a corrupt file that was kept");
        assert!(
            shown.exchanges.is_empty(),
            "a corrupt file showed exchanges"
        );
        assert_eq!(
            std::fs::read_to_string(bak_of(&path)).unwrap(),
            corrupt,
            "the backup does not hold the corrupt bytes"
        );

        // No backup name left: nothing can be kept, so nothing may replace it.
        let key = "exe:no-backup-name";
        let path = path_of(dir, key);
        std::fs::write(&path, &corrupt).unwrap();
        std::fs::write(bak_of(&path), "older").unwrap();
        for n in 1..=99 {
            std::fs::write(path.with_extension(format!("json.bak.{n}")), "older").unwrap();
        }
        let shown = view(dir, key, WRITABLE);
        println!("every backup name taken: {:?}", shown.save);
        assert_eq!(shown.save, LOCKED, "every backup name taken");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            corrupt,
            "the file changed"
        );

        // One entry of two unreadable (a provider this build does not know).
        let key = "exe:partial";
        let path = path_of(dir, key);
        let mut unknown = entry(&exchange("Who is this?", OffsetDateTime::now_utc()));
        unknown["provider"] = serde_json::json!("elsewhere");
        let text = file_text(key, &[good, unknown]);
        std::fs::write(&path, &text).unwrap();
        let shown = view(dir, key, WRITABLE);
        println!(
            "one entry unreadable: {:?}, {:?}",
            shown.save,
            questions(&shown)
        );
        assert_eq!(shown.save, SaveState::On, "a partial file that was kept");
        assert_eq!(questions(&shown), ["Where next?"], "the readable entry");
        assert_eq!(
            std::fs::read_to_string(bak_of(&path)).unwrap(),
            text,
            "the backup does not hold the partial file"
        );
    }

    fn a_leftover_tmp_is_used_only_without_a_file(dir: &Path) {
        let good = good();
        // A leftover .tmp becomes the file only when the file is absent.
        let key = "exe:tmp-only";
        let path = path_of(dir, key);
        let text = file_text(key, std::slice::from_ref(&good));
        std::fs::write(tmp_of(&path), &text).unwrap();
        let shown = view(dir, key, WRITABLE);
        println!(".tmp only: {:?}, {:?}", shown.save, questions(&shown));
        assert_eq!(questions(&shown), ["Where next?"], "the promoted .tmp");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            text,
            "not promoted"
        );
        assert!(!tmp_of(&path).exists(), "the .tmp is still there");

        let key = "exe:tmp-and-file";
        let path = path_of(dir, key);
        let newer = file_text(
            key,
            &[entry(&exchange("From the .tmp", OffsetDateTime::now_utc()))],
        );
        std::fs::write(&path, file_text(key, std::slice::from_ref(&good))).unwrap();
        std::fs::write(tmp_of(&path), &newer).unwrap();
        let shown = view(dir, key, WRITABLE);
        println!(".tmp beside the file: {:?}", questions(&shown));
        assert_eq!(questions(&shown), ["Where next?"], "the file, not the .tmp");
        assert_eq!(
            std::fs::read_to_string(tmp_of(&path)).unwrap(),
            newer,
            "the .tmp changed"
        );
    }

    fn another_keys_file_is_locked(dir: &Path) {
        let good = good();
        // A file holding another key's chat: none of it is shown.
        let key = "exe:mine";
        let path = path_of(dir, key);
        let text = file_text("exe:someone-else", std::slice::from_ref(&good));
        std::fs::write(&path, &text).unwrap();
        let shown = view(dir, key, WRITABLE);
        println!(
            "another key's file: {:?}, {} exchanges",
            shown.save,
            shown.exchanges.len()
        );
        assert_eq!(shown.save, LOCKED, "another key's file");
        assert!(
            shown.exchanges.is_empty(),
            "another key's exchanges were shown"
        );
        let saved = append_to(dir, key, WRITABLE);
        println!("another key's file, an answer: {saved:?}");
        assert_eq!(saved, LOCKED, "an answer for another key's file");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            text,
            "the file changed"
        );
    }

    #[test]
    fn read_only_writes_nothing() {
        let dir = temp_dir("read_only");
        let readable = "exe:readable";
        std::fs::write(
            path_of(&dir, readable),
            file_text(
                readable,
                &[entry(&exchange("Where next?", OffsetDateTime::now_utc()))],
            ),
        )
        .unwrap();
        let corrupt = "exe:corrupt";
        std::fs::write(path_of(&dir, corrupt), "{\"key\":").unwrap();
        let tmp_only = "exe:tmp-only";
        std::fs::write(
            path_of(&dir, tmp_only).with_extension("json.tmp"),
            file_text(tmp_only, &[]),
        )
        .unwrap();
        let before = listing(&dir);
        println!("before: {before:?}");

        let store = ChatStore::new(Some(dir.clone()));
        for key in [readable, corrupt, tmp_only, "exe:absent"] {
            store.load(key, READ_ONLY);
            let shown = store.show(key, READ_ONLY);
            println!("{key}: {:?}, {:?}", shown.save, questions(&shown));
            assert_eq!(
                shown.save,
                SaveState::ReadOnly {
                    reason: ReadOnlyReason::Library
                },
                "{key}"
            );
            let expected: &[&str] = if key == readable {
                &["Where next?"]
            } else {
                &[]
            };
            assert_eq!(questions(&shown), expected, "{key}");
        }

        // Clear empties the chat on screen and deletes nothing.
        let shown = store.show(readable, READ_ONLY);
        let cleared = store.clear(Some(readable), shown.display_generation, READ_ONLY);
        println!("clear: {cleared:?}");
        let cleared = cleared.expect("a read-only clear was refused");
        assert_eq!(
            cleared.save,
            SaveState::ReadOnly {
                reason: ReadOnlyReason::Library
            },
            "clear"
        );
        assert!(cleared.exchanges.is_empty(), "clear kept the exchanges");
        // Delete all is refused before it touches a file.
        let deleted = store.delete_all(READ_ONLY);
        println!("delete all: {deleted:?}");
        assert_eq!(
            deleted,
            Err(DELETE_REFUSED_READ_ONLY.to_owned()),
            "delete all"
        );
        read_only_answer_stays_in_memory(&store, readable);

        let after = listing(&dir);
        println!("after: {after:?}");
        assert_eq!(after, before, "a read-only run changed the chats folder");
        drop(std::fs::remove_dir_all(&dir));
    }

    /// In a read-only run an answer is kept in memory and sent again, and
    /// written nowhere.
    fn read_only_answer_stays_in_memory(store: &ChatStore, key: &str) {
        let snapshot = store.snapshot(key, Provider::Gemini);
        let saved = store.append_exchange(
            key,
            snapshot.clear_generation,
            Some(exchange("Kept?", OffsetDateTime::now_utc())),
            READ_ONLY,
        );
        let tail = store.snapshot(key, Provider::Gemini).tail;
        println!("an answer: {saved:?}, tail {tail:?}");
        assert_eq!(
            saved,
            SaveState::ReadOnly {
                reason: ReadOnlyReason::Library
            },
            "an answer"
        );
        let sent: Vec<(&str, &str)> = tail
            .iter()
            .map(|turn| (turn.role.as_str(), turn.content.as_str()))
            .collect();
        assert_eq!(sent, [("user", "Kept?"), ("assistant", "Go north.")]);
    }

    #[test]
    fn generations() {
        let store = ChatStore::new(None);
        let show = |key: &str| {
            store.load(key, WRITABLE);
            store.show(key, WRITABLE).display_generation
        };
        let first = show("exe:a");
        let again = show("exe:a");
        let other = show("exe:b");
        store.hide();
        let back = show("exe:a");
        println!("a {first}, a again {again}, b {other}, a after hide {back}");
        assert_eq!(again, first, "the same chat shown twice");
        assert!(other > again, "another chat must be a new generation");
        assert!(
            back > other,
            "a chat shown after a hide must be a new generation"
        );

        // Clear puts a new chat on screen: both numbers move on.
        let key_generation = |key: &str| store.memory.lock().generations.get(key).copied();
        let before = key_generation("exe:a").unwrap_or(0);
        let cleared = store
            .clear(Some("exe:a"), back, WRITABLE)
            .expect("clearing the chat on screen was refused")
            .display_generation;
        let after = key_generation("exe:a");
        println!("clear: display {back} -> {cleared}, key {before} -> {after:?}");
        assert!(cleared > back, "a cleared chat must be a new generation");
        assert_eq!(after, Some(before + 1), "the key's clear generation");
        assert_eq!(
            show("exe:a"),
            cleared,
            "the cleared chat is the one on screen"
        );

        // A clear between a request's snapshot and its save drops the save.
        let dir = temp_dir("generations");
        let store = ChatStore::new(Some(dir.clone()));
        store.load("exe:a", WRITABLE);
        let shown = store.show("exe:a", WRITABLE);
        let asked = store.snapshot("exe:a", Provider::Gemini);
        store
            .clear(Some("exe:a"), shown.display_generation, WRITABLE)
            .expect("clearing the chat on screen was refused");
        let files = listing(&dir);
        let saved = store.append_exchange(
            "exe:a",
            asked.clear_generation,
            Some(exchange("Late?", OffsetDateTime::now_utc())),
            WRITABLE,
        );
        let tail = store.snapshot("exe:a", Provider::Gemini).tail;
        println!("a save after a clear: {saved:?}, tail {tail:?}");
        assert_eq!(listing(&dir), files, "a save after a clear wrote a file");
        assert!(tail.is_empty(), "a save after a clear reached the chat");
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn a_stale_load_leaves_the_newer_chat_on_screen() {
        let dir = temp_dir("stale_load");
        let (first, second) = ("exe:first-game", "exe:second-game");
        let store = store_holding(
            &dir,
            second,
            &[exchange("Earlier", OffsetDateTime::now_utc())],
        );
        // The first game's load is still running when the second's runs whole.
        store.load(first, WRITABLE);
        store.load(second, WRITABLE);
        let shown = store.show(second, WRITABLE);
        // The first game's load ends: it is no longer the target.
        store.hide_if(first);
        let asked = store.snapshot(second, Provider::Gemini);
        println!(
            "page generation {} snapshot generation {} displayed {}",
            shown.display_generation, asked.display_generation, asked.displayed
        );
        assert!(asked.displayed, "the chat on screen was hidden");
        assert_eq!(asked.display_generation, shown.display_generation);
        let cleared = store.clear(Some(second), shown.display_generation, WRITABLE);
        assert!(cleared.is_ok(), "New chat was refused: {cleared:?}");

        // Its own key still hides the chat on screen, and so does a plain hide.
        store.hide_if(second);
        assert!(!store.snapshot(second, Provider::Gemini).displayed);
        let again = store.show(second, WRITABLE);
        assert!(store.snapshot(second, Provider::Gemini).displayed);
        assert_eq!(store.display_generation(), again.display_generation);
        store.hide();
        assert!(!store.snapshot(second, Provider::Gemini).displayed);
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn turning_saving_on_shows_and_sends_the_saved_chat() {
        let dir = temp_dir("saving_on_shows");
        let key = "exe:saving-on-shows";
        // A chat saved in an earlier run; this run starts with saving off.
        drop(store_holding(
            &dir,
            key,
            &[exchange("Before", OffsetDateTime::now_utc())],
        ));
        let store = ChatStore::new(Some(dir.clone()));
        store.load(key, OFF);
        let first = store.show(key, OFF);
        append_in(
            &store,
            key,
            OFF,
            exchange("During", OffsetDateTime::now_utc()),
        );
        // Saving is turned on: the overlay loads the chat again.
        store.load(key, WRITABLE);
        let shown = store.show(key, WRITABLE);
        let tail = store.snapshot(key, Provider::Gemini).tail;
        let sent: Vec<&str> = tail.iter().map(|turn| turn.content.as_str()).collect();
        println!(
            "first generation {} shown generation {} shown {:?} sent {sent:?}",
            first.display_generation,
            shown.display_generation,
            questions(&shown)
        );
        assert_eq!(questions(&shown), ["Before", "During"]);
        assert!(
            shown.display_generation > first.display_generation,
            "the page would keep the chat it shows"
        );
        assert_eq!(sent, ["Before", "Go north.", "During", "Go north."]);

        // A chat that gained nothing from its file stays the one on screen.
        let other = "exe:saving-on-empty";
        store.load(other, OFF);
        let empty = store.show(other, OFF);
        store.load(other, WRITABLE);
        let again = store.show(other, WRITABLE);
        assert_eq!(again.display_generation, empty.display_generation);
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn a_save_keeps_the_fields_this_build_does_not_know() {
        let dir = temp_dir("unknown_fields");
        let key = "exe:unknown-fields";
        let now = OffsetDateTime::now_utc();
        // Written by a newer build: a field on an exchange and one at the top.
        let mut newer = entry(&exchange("Before", now));
        newer["pinned"] = serde_json::json!(true);
        let mut text: serde_json::Value = serde_json::from_str(&file_text(key, &[newer])).unwrap();
        text["version"] = serde_json::json!(3);
        let path = path_of(&dir, key);
        std::fs::write(&path, text.to_string()).unwrap();

        let store = ChatStore::new(Some(dir.clone()));
        store.load(key, WRITABLE);
        store.show(key, WRITABLE);
        let saved = append(&store, key, exchange("After", now));
        let written = std::fs::read_to_string(&path).unwrap();
        println!("save {saved:?}, file {written}");
        let file: serde_json::Value = serde_json::from_str(&written).unwrap();
        assert_eq!(saved, SaveState::On);
        assert_eq!(file["version"], 3, "the top-level field was erased");
        assert_eq!(
            file["entries"][0]["pinned"], true,
            "the exchange field was erased"
        );
        assert_eq!(
            file["entries"][1].get("pinned"),
            None,
            "a new exchange gained it"
        );
        assert_eq!(written.matches("\"kind\"").count(), 2, "one kind per entry");
        assert_eq!(file_questions(&dir, key), ["Before", "After"]);
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn a_chat_kept_as_a_copy_says_so_once() {
        let dir = temp_dir("chat_notice");
        let damaged = "exe:damaged";
        std::fs::write(path_of(&dir, damaged), "{ not json").unwrap();
        let partial = "exe:partial";
        let unknown = serde_json::json!({ "kind": "note", "text": "From a newer build" });
        std::fs::write(
            path_of(&dir, partial),
            file_text(partial, &[good(), unknown]),
        )
        .unwrap();
        let store = ChatStore::new(Some(dir.clone()));
        for (key, expected) in [
            (damaged, ChatNotice::Damaged),
            (partial, ChatNotice::Partial),
        ] {
            store.load(key, WRITABLE);
            let first = store.show(key, WRITABLE);
            let again = store.show(key, WRITABLE);
            println!(
                "{key}: save {:?}, notice {:?} then {:?}, exchanges {}",
                first.save,
                first.notice,
                again.notice,
                first.exchanges.len()
            );
            assert_eq!(first.notice, Some(expected), "{key}: the first show");
            assert_eq!(again.notice, None, "{key}: told twice");
            assert!(bak_of(&path_of(&dir, key)).exists(), "{key}: no copy kept");
        }

        // Read-only, no copy is kept: the save line already says why.
        let other = ChatStore::new(Some(dir.clone()));
        let key = "exe:damaged-read-only";
        std::fs::write(path_of(&dir, key), "{ not json").unwrap();
        other.load(key, READ_ONLY);
        assert_eq!(other.show(key, READ_ONLY).notice, None, "read-only");
        drop(std::fs::remove_dir_all(&dir));
    }

    /// A store that loaded and showed `key`'s chat from a file holding `exchanges`.
    pub(crate) fn store_holding(dir: &Path, key: &str, exchanges: &[SavedExchange]) -> ChatStore {
        store_holding_in(dir, key, exchanges, WRITABLE)
    }

    /// `store_holding`, with the chat loaded and shown in `mode`.
    fn store_holding_in(
        dir: &Path,
        key: &str,
        exchanges: &[SavedExchange],
        mode: StoreMode,
    ) -> ChatStore {
        let entries: Vec<_> = exchanges.iter().map(entry).collect();
        std::fs::write(path_of(dir, key), file_text(key, &entries)).unwrap();
        let store = ChatStore::new(Some(dir.to_owned()));
        store.load(key, mode);
        store.show(key, mode);
        store
    }

    /// Save `exchange` to `key`'s chat the way a finished request does.
    fn append(store: &ChatStore, key: &str, exchange: SavedExchange) -> SaveState {
        append_in(store, key, WRITABLE, exchange)
    }

    /// `append`, in `mode`.
    fn append_in(
        store: &ChatStore,
        key: &str,
        mode: StoreMode,
        exchange: SavedExchange,
    ) -> SaveState {
        let snapshot = store.snapshot(key, Provider::Gemini);
        store.append_exchange(key, snapshot.clear_generation, Some(exchange), mode)
    }

    /// An exchange whose question and answer together are `bytes` long.
    fn sized(question: &str, bytes: usize) -> SavedExchange {
        SavedExchange {
            answer: "a".repeat(bytes - question.len()),
            ..exchange(question, OffsetDateTime::now_utc())
        }
    }

    fn report(searched: bool, suggestion_html: &str) -> SearchReport {
        SearchReport {
            searched,
            queries: Vec::new(),
            sources: Vec::new(),
            suggestion_html: suggestion_html.to_owned(),
            note: SearchNote::None,
            hints: false,
        }
    }

    /// A report whose compact JSON is exactly `bytes` long.
    fn report_of(bytes: usize) -> SearchReport {
        let mut report = report(true, "");
        let empty = serde_json::to_string(&report).unwrap().len();
        report.suggestion_html = "s".repeat(bytes - empty);
        assert_eq!(
            serde_json::to_string(&report).unwrap().len(),
            bytes,
            "the report's size"
        );
        report
    }

    /// The questions `key`'s tail sends to `provider`, oldest first.
    fn tail_questions(store: &ChatStore, key: &str, provider: Provider) -> Vec<String> {
        store
            .snapshot(key, provider)
            .tail
            .into_iter()
            .filter(|turn| turn.role == "user")
            .map(|turn| turn.content)
            .collect()
    }

    /// The questions saved in `key`'s file, oldest first.
    fn file_questions(dir: &Path, key: &str) -> Vec<String> {
        let text = std::fs::read_to_string(path_of(dir, key)).unwrap();
        parse_chat_file(&text, key)
            .entries
            .into_iter()
            .map(|exchange| exchange.question)
            .collect()
    }

    #[test]
    fn caps_and_expiry() {
        let dir = temp_dir("caps");
        let key = "exe:caps";
        tail_caps(&dir, key);
        file_cap(&dir, key);
        entries_too_large(&dir, key);
        an_entry_that_just_fits(&dir, key);
        expiry(&dir, key);
        drop(std::fs::remove_dir_all(&dir));
    }

    fn tail_caps(dir: &Path, key: &str) {
        let now = OffsetDateTime::now_utc();
        // At most 20 exchanges are sent: the newest ones.
        let many: Vec<_> = (0..25).map(|n| exchange(&format!("Q{n}"), now)).collect();
        let store = store_holding(dir, key, &many);
        let sent = tail_questions(&store, key, Provider::Gemini);
        println!(
            "25 stored: {} sent, {:?} .. {:?}",
            sent.len(),
            sent.first(),
            sent.last()
        );
        assert_eq!(sent.len(), 20, "exchanges sent of 25");
        assert_eq!(sent.first().map(String::as_str), Some("Q5"), "oldest sent");
        assert_eq!(sent.last().map(String::as_str), Some("Q24"), "newest sent");

        // A newest exchange of 32 KiB or more is sent alone, cut to the budget.
        for bytes in [32_768, 32_769, 100_000] {
            let store = store_holding(dir, key, &[exchange("Older", now), sized("Newest", bytes)]);
            let tail = store.snapshot(key, Provider::Gemini).tail;
            let sent: Vec<&str> = tail.iter().map(|turn| turn.content.as_str()).collect();
            let total: usize = sent.iter().map(|text| text.len()).sum();
            println!(
                "newest of {bytes} bytes: {} turns, {total} bytes",
                sent.len()
            );
            assert_eq!(sent.len(), 2, "newest exchange of {bytes} bytes");
            assert_eq!(
                sent.first(),
                Some(&"Newest"),
                "newest exchange of {bytes} bytes"
            );
            assert_eq!(total, MAX_TAIL_BYTES, "newest exchange of {bytes} bytes");
        }
        // Two exchanges that fill the budget to the byte both go; one byte more
        // leaves the older one out.
        for (bytes, expected) in [
            (16_384, ["Older", "Newest"].as_slice()),
            (16_385, ["Newest"].as_slice()),
        ] {
            let store = store_holding(dir, key, &[sized("Older", bytes), sized("Newest", 16_384)]);
            let sent = tail_questions(&store, key, Provider::Gemini);
            assert_eq!(sent, expected, "an older exchange of {bytes} bytes");
        }
        // A question alone over the budget is cut too, on a character boundary.
        let long_question = exchange(&"\u{e9}".repeat(MAX_TAIL_BYTES), now);
        let store = store_holding(dir, key, &[long_question]);
        let tail = store.snapshot(key, Provider::Gemini).tail;
        let total: usize = tail.iter().map(|turn| turn.content.len()).sum();
        println!(
            "a question over the budget: {} turns, {total} bytes",
            tail.len()
        );
        assert_eq!(tail.len(), 2, "a question over the budget");
        assert!(total <= MAX_TAIL_BYTES && total > 0, "{total} bytes");
    }

    fn file_cap(dir: &Path, key: &str) {
        let path = path_of(dir, key);
        // Appending to a full file drops its oldest entries until the file fits.
        let full: Vec<_> = (0..25)
            .map(|n| sized(&format!("Old{n}"), 10 * 1024))
            .collect();
        let store = store_holding(dir, key, &full);
        let before = std::fs::metadata(&path).unwrap().len();
        let saved = append(&store, key, sized("New", 20 * 1024));
        let after = std::fs::metadata(&path).unwrap().len();
        let in_file = file_questions(dir, key);
        let in_memory: Vec<String> = questions(&store.show(key, WRITABLE))
            .into_iter()
            .map(str::to_owned)
            .collect();
        println!(
            "full file: {before} -> {after} bytes, {} -> {} entries, {saved:?}",
            full.len(),
            in_file.len()
        );
        assert_eq!(saved, SaveState::On, "appending to a full file");
        assert!(
            before > 250 * 1024,
            "the file was not nearly full: {before}"
        );
        assert!(after <= 262_144, "the file grew past 256 KiB: {after}");
        assert_eq!(
            in_file.last().map(String::as_str),
            Some("New"),
            "the new entry is last"
        );
        assert!(in_file.len() < full.len(), "no old entry was dropped");
        assert_eq!(
            in_file.first(),
            Some(&format!("Old{}", full.len() + 1 - in_file.len())),
            "the oldest entries go first"
        );
        assert_eq!(in_memory, in_file, "memory and file differ");
    }

    fn entries_too_large(dir: &Path, key: &str) {
        let path = path_of(dir, key);
        let now = OffsetDateTime::now_utc();
        // An answer that cannot fit is stored nowhere; a report of exactly 32 KiB is kept.
        let searched = |bytes| SavedExchange {
            search: Some(report_of(bytes)),
            ..exchange("Searched", now)
        };
        for (name, exchange_in, expected) in [
            (
                "lone entry over 256 KiB",
                sized("Huge", 262_144),
                SaveState::Skipped,
            ),
            (
                "lone entry of 256 KiB and a byte",
                filling(key, MAX_FILE_BYTES + 1),
                SaveState::Skipped,
            ),
            (
                "report of 32,769 bytes",
                searched(32_769),
                SaveState::Skipped,
            ),
            ("report of 32,768 bytes", searched(32_768), SaveState::On),
        ] {
            let store = store_holding(dir, key, &[exchange("Kept", now)]);
            let file = std::fs::read(&path).unwrap();
            let saved = append(&store, key, exchange_in);
            let shown = store.show(key, WRITABLE);
            let sent = tail_questions(&store, key, Provider::Gemini);
            let in_file = file_questions(dir, key);
            println!(
                "{name}: {saved:?}, shown {:?}, sent {sent:?}",
                questions(&shown)
            );
            assert_eq!(saved, expected, "{name}");
            if expected == SaveState::Skipped {
                assert_eq!(questions(&shown), ["Kept"], "{name}: kept in memory");
                assert_eq!(sent, ["Kept"], "{name}: sent again");
                assert_eq!(
                    std::fs::read(&path).unwrap(),
                    file,
                    "{name}: the file changed"
                );
            } else {
                assert_eq!(in_file, ["Kept", "Searched"], "{name}: not saved");
            }
        }
    }

    /// An exchange that makes a chat file holding only it `bytes` long.
    fn filling(key: &str, bytes: usize) -> SavedExchange {
        let alone = |exchange: &SavedExchange| file_text(key, &[entry(exchange)]).len();
        let small = sized("Full", 10);
        let filled = SavedExchange {
            answer: "a".repeat(small.answer.len() + bytes - alone(&small)),
            ..small
        };
        assert_eq!(alone(&filled), bytes, "the file's size");
        filled
    }

    /// An entry that fills the file to the byte is saved, alone.
    fn an_entry_that_just_fits(dir: &Path, key: &str) {
        let store = store_holding(dir, key, &[exchange("Older", OffsetDateTime::now_utc())]);
        let saved = append(&store, key, filling(key, MAX_FILE_BYTES));
        assert_eq!(saved, SaveState::On);
        assert_eq!(file_questions(dir, key), ["Full"]);
    }

    fn expiry(dir: &Path, key: &str) {
        let path = path_of(dir, key);
        let now = OffsetDateTime::now_utc();
        // Older than 700 days is removed at load; exactly 700 days stays.
        let mut boundary = vec![
            exchange("701 days", now - Duration::days(701)),
            exchange("700 days", now - Duration::days(700)),
        ];
        prune_expired(&mut boundary, now);
        let kept: Vec<&str> = boundary.iter().map(|x| x.question.as_str()).collect();
        assert_eq!(kept, ["700 days"], "the expiry boundary");
        let store = store_holding(
            dir,
            key,
            &[
                exchange("Expired", now - Duration::days(701)),
                // The test's own run time must not push it past the boundary.
                exchange("Kept", now - Duration::days(700) + Duration::minutes(5)),
            ],
        );
        let shown = store.show(key, WRITABLE);
        let sent = tail_questions(&store, key, Provider::Gemini);
        println!(
            "expiry at load: shown {:?}, sent {sent:?}",
            questions(&shown)
        );
        assert_eq!(questions(&shown), ["Kept"], "expiry at load: shown");
        assert_eq!(sent, ["Kept"], "expiry at load: sent");

        // The last entry expiring by the time of a write deletes the file and its `.tmp`.
        let store = store_holding(dir, key, &[exchange("Expiring", now)]);
        std::fs::write(tmp_of(&path), "{}").unwrap();
        store.memory.lock().keys.get_mut(key).unwrap().entries[0].saved_at =
            now - Duration::days(701);
        let saved = append(&store, key, sized("Huge", 262_144));
        println!(
            "last entry expired at write: {saved:?}, files {:?}",
            listing(dir)
        );
        assert_eq!(saved, SaveState::Skipped, "last entry expired at write");
        assert!(!path.exists(), "the emptied chat's file was kept");
        assert!(!tmp_of(&path).exists(), "the emptied chat's .tmp was kept");
        assert!(
            store.show(key, WRITABLE).exchanges.is_empty(),
            "an expired entry is still shown"
        );
    }

    #[test]
    fn grounded_answers_go_only_to_gemini() {
        let dir = temp_dir("grounded");
        let key = "exe:grounded";
        let now = OffsetDateTime::now_utc();
        let stored = [
            SavedExchange {
                answer: "Grounded answer.".to_owned(),
                search: Some(report(true, "<div>foo</div>")),
                ..exchange("Searched?", now)
            },
            SavedExchange {
                answer: "Plain answer.".to_owned(),
                ..exchange("Plain?", now)
            },
            SavedExchange {
                answer: "Unsearched answer.".to_owned(),
                search: Some(report(false, "")),
                ..exchange("Unsearched?", now)
            },
            SavedExchange {
                answer: "Claude answer.".to_owned(),
                provider: Provider::Claude,
                ..exchange("Claude?", now)
            },
        ];
        let store = store_holding(&dir, key, &stored);
        for provider in [Provider::Gemini, Provider::Claude, Provider::Openai] {
            let tail = store.snapshot(key, provider).tail;
            println!("{provider:?}: {tail:?}");
            let first = if matches!(provider, Provider::Gemini) {
                "Grounded answer."
            } else {
                "[answer omitted]"
            };
            let expected = [
                ("user", "Searched?"),
                ("assistant", first),
                ("user", "Plain?"),
                ("assistant", "Plain answer."),
                ("user", "Unsearched?"),
                ("assistant", "Unsearched answer."),
                ("user", "Claude?"),
                ("assistant", "Claude answer."),
            ];
            let turns: Vec<(&str, &str)> = tail
                .iter()
                .map(|turn| (turn.role.as_str(), turn.content.as_str()))
                .collect();
            assert_eq!(turns, expected, "{provider:?}");
            let omitted = turns
                .iter()
                .filter(|(_, text)| *text == "[answer omitted]")
                .count();
            assert_eq!(
                omitted,
                usize::from(!matches!(provider, Provider::Gemini)),
                "{provider:?}"
            );
        }

        a_long_grounded_answer_fits_once_omitted(&dir, key, now);
        drop(std::fs::remove_dir_all(&dir));
    }

    /// A grounded answer too long to send fits once it is omitted.
    fn a_long_grounded_answer_fits_once_omitted(dir: &Path, key: &str, now: OffsetDateTime) {
        let long = SavedExchange {
            answer: "g".repeat(40 * 1024),
            search: Some(report(true, "<div>foo</div>")),
            ..exchange("Long search?", now)
        };
        let store = store_holding(dir, key, &[exchange("Before?", now), long]);
        for provider in [Provider::Gemini, Provider::Claude, Provider::Openai] {
            let tail = store.snapshot(key, provider).tail;
            let turns: Vec<(&str, usize)> = tail
                .iter()
                .map(|turn| {
                    (
                        turn.content.get(..20).unwrap_or(&turn.content),
                        turn.content.len(),
                    )
                })
                .collect();
            println!("long grounded, {provider:?}: {turns:?}");
            if matches!(provider, Provider::Gemini) {
                // Too long to send whole: it goes alone, cut to the budget.
                let bytes: usize = tail.iter().map(|turn| turn.content.len()).sum();
                assert_eq!(tail.len(), 2, "Gemini: the long exchange alone");
                assert_eq!(bytes, MAX_TAIL_BYTES, "Gemini: the cut long exchange");
            } else {
                let texts: Vec<&str> = tail.iter().map(|turn| turn.content.as_str()).collect();
                assert_eq!(
                    texts,
                    ["Before?", "Go north.", "Long search?", "[answer omitted]"],
                    "{provider:?}"
                );
            }
        }
    }

    #[test]
    fn round_trip_and_stored_shape() {
        let dir = temp_dir("round_trip");
        let key = "exe:round-trip";
        let store = ChatStore::new(Some(dir.clone()));
        store.load(key, WRITABLE);
        store.show(key, WRITABLE);
        let searched = SavedExchange {
            search: Some(SearchReport {
                searched: true,
                queries: vec!["foo".to_owned()],
                sources: vec![SearchSource {
                    title: "Foo".to_owned(),
                    url: "https://example.com/".to_owned(),
                    host: "example.com".to_owned(),
                }],
                suggestion_html: "<div>foo</div>".to_owned(),
                note: SearchNote::QueriesOnly,
                hints: true,
            }),
            ..exchange("Second?", OffsetDateTime::now_utc())
        };
        let saved = [
            exchange("First?", OffsetDateTime::now_utc()),
            searched,
            SavedExchange {
                screenshot: true,
                ..exchange("Third?", OffsetDateTime::now_utc())
            },
        ];
        for exchange in &saved {
            let snapshot = store.snapshot(key, Provider::Gemini);
            let status = store.append_exchange(
                key,
                snapshot.clear_generation,
                Some(exchange.clone()),
                WRITABLE,
            );
            assert_eq!(status, SaveState::On, "{}", exchange.question);
        }
        let reopened = view(&dir, key, WRITABLE);
        println!("reopened: {:?}", questions(&reopened));
        assert_eq!(reopened.exchanges, saved, "the chat read back");

        let path = path_of(&dir, key);
        let text = std::fs::read_to_string(&path).unwrap();
        println!("{text}");
        assert!(
            !text.contains('\n') && !text.contains(": "),
            "the file is not compact JSON"
        );
        assert!(!tmp_of(&path).exists(), "a .tmp was left");
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let keys = |value: &serde_json::Value| {
            let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
            keys.sort();
            keys
        };
        println!("file keys: {:?}", keys(&value));
        assert_eq!(keys(&value), ["entries", "key"]);
        let entry_keys = keys(&value["entries"][1]);
        println!("entry keys: {entry_keys:?}");
        assert_eq!(
            entry_keys,
            [
                "answer",
                "kind",
                "model",
                "provider",
                "question",
                "savedAt",
                "screenshot",
                "search"
            ]
        );
        drop(std::fs::remove_dir_all(&dir));
    }

    /// `key`'s chat file with one exchange, and a `.tmp`, `.bak` and `.bak.3`.
    fn write_with_copies(dir: &Path, key: &str) -> Vec<PathBuf> {
        let path = path_of(dir, key);
        let text = file_text(key, &[good()]);
        let paths = vec![
            path.clone(),
            tmp_of(&path),
            bak_of(&path),
            path.with_extension("json.bak.3"),
        ];
        for path in &paths {
            std::fs::write(path, &text).unwrap();
        }
        paths
    }

    /// The listing of `key`'s files only.
    fn listing_of(dir: &Path, key: &str) -> Vec<Listed> {
        let hash = file_hash(key).to_string();
        listing(dir)
            .into_iter()
            .filter(|(name, ..)| name.starts_with(&hash))
            .collect()
    }

    /// Load `key` and put it on screen; returns its display generation.
    fn on_screen(store: &ChatStore, key: &str) -> u64 {
        store.load(key, WRITABLE);
        store.show(key, WRITABLE).display_generation
    }

    #[test]
    fn clear_removes_backups() {
        let dir = temp_dir("clear");
        let (a, b) = ("exe:a", "exe:b");
        let a_files = write_with_copies(&dir, a);
        write_with_copies(&dir, b);
        let b_before = listing_of(&dir, b);
        let store = ChatStore::new(Some(dir.clone()));
        let shown = on_screen(&store, a);

        // Refused: nothing is cleared, in memory or on disk.
        let before = listing(&dir);
        for (name, key, generation) in [
            ("a stale display generation", Some(a), shown - 1),
            ("no key", None, shown),
            ("a key not on screen", Some(b), shown),
        ] {
            let result = store.clear(key, generation, WRITABLE);
            println!("{name}: {result:?}");
            assert_eq!(result, Err(CLEAR_REFUSED.to_owned()), "{name}");
        }
        assert_eq!(listing(&dir), before, "a refused clear changed the folder");
        assert_eq!(
            questions(&store.show(a, WRITABLE)),
            ["Where next?"],
            "a refused clear emptied the chat"
        );

        let cleared = store.clear(Some(a), shown, WRITABLE).unwrap();
        println!("cleared: {:?}, {:?}", cleared.save, questions(&cleared));
        println!("after: {:?}", listing(&dir));
        assert_eq!(
            cleared.save,
            SaveState::On,
            "a clear that deleted every file"
        );
        assert!(
            cleared.exchanges.is_empty(),
            "the cleared chat has exchanges"
        );
        for path in &a_files {
            assert!(!path.exists(), "{} is still there", path.display());
        }
        assert_eq!(listing_of(&dir, b), b_before, "another key's files changed");
        assert!(
            store.show(a, WRITABLE).exchanges.is_empty(),
            "memory still holds the cleared chat"
        );

        a_failed_delete_shows_until_a_clear_succeeds(&dir, &store, a);
        clearing_a_locked_chat_keeps_its_files(&dir, &store);
        drop(std::fs::remove_dir_all(&dir));
    }

    /// A file that cannot be deleted: the chat says so until a clear succeeds.
    fn a_failed_delete_shows_until_a_clear_succeeds(dir: &Path, store: &ChatStore, a: &str) {
        let path = path_of(dir, a);
        let stuck = path.with_extension("json.bak.5");
        std::fs::write(&path, file_text(a, &[good()])).unwrap();
        std::fs::create_dir(&stuck).unwrap();
        let shown = store.show(a, WRITABLE).display_generation;
        let cleared = store.clear(Some(a), shown, WRITABLE).unwrap();
        println!("a delete failed: {:?}", cleared.save);
        assert_eq!(cleared.save, SaveState::Failed, "a delete failed");
        assert!(!path.exists(), "the deletable file is still there");
        assert_eq!(
            store.show(a, WRITABLE).save,
            SaveState::Failed,
            "shown again"
        );
        std::fs::remove_dir(&stuck).unwrap();
        let shown = store.show(a, WRITABLE).display_generation;
        let cleared = store.clear(Some(a), shown, WRITABLE).unwrap();
        println!("cleared again: {:?}", cleared.save);
        assert_eq!(cleared.save, SaveState::On, "a clear after the failure");
    }

    /// A Locked chat is emptied on screen; every file stays.
    fn clearing_a_locked_chat_keeps_its_files(dir: &Path, store: &ChatStore) {
        let locked = "exe:locked";
        let path = path_of(dir, locked);
        let mut unknown = entry(&exchange("Who is this?", OffsetDateTime::now_utc()));
        unknown["provider"] = serde_json::json!("elsewhere");
        std::fs::write(&path, file_text(locked, &[good(), unknown])).unwrap();
        std::fs::write(tmp_of(&path), "older").unwrap();
        std::fs::write(bak_of(&path), "older").unwrap();
        for n in 1..=99 {
            std::fs::write(path.with_extension(format!("json.bak.{n}")), "older").unwrap();
        }
        let shown = on_screen(store, locked);
        assert_eq!(
            questions(&store.show(locked, WRITABLE)),
            ["Where next?"],
            "the Locked chat's readable entry"
        );
        let before = listing(dir);
        let cleared = store.clear(Some(locked), shown, WRITABLE).unwrap();
        println!(
            "Locked: {:?}, {} exchanges",
            cleared.save,
            cleared.exchanges.len()
        );
        assert_eq!(cleared.save, LOCKED, "a Locked chat");
        assert!(
            cleared.exchanges.is_empty(),
            "the Locked chat has exchanges"
        );
        assert_eq!(listing(dir), before, "a Locked chat's files changed");
    }

    #[test]
    fn delete_all_empties_the_store() {
        let dir = temp_dir("delete_all");
        let store = ChatStore::new(Some(dir.clone()));
        // A key cleared once before: its clear generation is 1.
        let cleared = "exe:cleared";
        let shown = on_screen(&store, cleared);
        store.clear(Some(cleared), shown, WRITABLE).unwrap();

        let keys = ["exe:a", cleared, "exe:locked"];
        write_with_copies(&dir, "exe:a");
        write_with_copies(&dir, cleared);
        // A Locked key: its file holds another key's chat.
        let path = path_of(&dir, "exe:locked");
        std::fs::write(&path, file_text("exe:someone-else", &[good()])).unwrap();
        std::fs::write(bak_of(&path), "older").unwrap();
        let others = [
            "notes.txt",
            "0123456789abcdef.json.old",
            "0123456789ABCDEF.json",
            "0123456789abcdef.json.bak.x",
        ];
        for name in others {
            std::fs::write(dir.join(name), "keep").unwrap();
        }
        on_screen(&store, "exe:locked");
        on_screen(&store, "exe:a");
        let before: Vec<u64> = {
            let memory = store.memory.lock();
            keys.iter()
                .map(|key| memory.generations.get(*key).copied().unwrap_or(0))
                .collect()
        };
        let display_before = store.memory.lock().display_generation;
        println!("before: {:?}", listing(&dir));

        let deleted = store.delete_all(WRITABLE);
        let mut left: Vec<String> = listing(&dir).into_iter().map(|(name, ..)| name).collect();
        println!("deleted {deleted:?}, left {left:?}");
        assert_eq!(deleted, Ok(3), "the chat files deleted");
        left.sort();
        let mut expected = others.map(str::to_owned).to_vec();
        expected.sort();
        assert_eq!(left, expected, "what stays in the folder");
        let memory = store.memory.lock();
        let after: Vec<Option<u64>> = keys
            .iter()
            .map(|key| memory.generations.get(*key).copied())
            .collect();
        println!(
            "generations {before:?} -> {after:?}, display {display_before} -> {}",
            memory.display_generation
        );
        assert!(memory.keys.is_empty(), "memory still holds chats");
        assert!(memory.displayed.is_none(), "a chat is still on screen");
        assert!(
            memory.display_generation > display_before,
            "the display generation"
        );
        let expected: Vec<Option<u64>> = before.iter().map(|g| Some(g + 1)).collect();
        assert_eq!(after, expected, "every clear generation");
        drop(memory);

        // A store-named file that cannot be deleted.
        let stuck = dir.join("fedcba9876543210.json.bak.2");
        std::fs::create_dir(&stuck).unwrap();
        write_with_copies(&dir, "exe:a");
        let deleted = store.delete_all(WRITABLE);
        println!("with a stuck file: {deleted:?}");
        assert_eq!(deleted, Err(DELETE_PARTIAL.to_owned()), "a file remained");
        assert!(
            listing_of(&dir, "exe:a").is_empty(),
            "the deletable files stay"
        );

        // No folder: nothing to delete.
        for store in [
            ChatStore::new(Some(dir.join("absent"))),
            ChatStore::new(None),
        ] {
            assert_eq!(store.delete_all(WRITABLE), Ok(0), "no folder");
        }
        drop(std::fs::remove_dir_all(&dir));
    }

    /// Exchanges kept in memory only never push a saved one out of the file,
    /// and are capped on their own, oldest first.
    #[test]
    fn memory_only_exchanges_keep_the_saved_ones_in_the_file() {
        let dir = temp_dir("memory_only_budget");
        let key = "exe:memory-only-budget";
        let saved: Vec<SavedExchange> = ["S1", "S2", "S3", "S4"]
            .iter()
            .map(|q| sized(q, 60 * 1024))
            .collect();
        let store = store_holding_in(&dir, key, &saved, WRITABLE);
        let off: Vec<SaveState> = ["Off1", "Off2", "Off3", "Off4", "Off5"]
            .iter()
            .map(|q| append_in(&store, key, OFF, sized(q, 60 * 1024)))
            .collect();
        let on = append_in(&store, key, WRITABLE, sized("After", 1024));
        let file = file_questions(&dir, key);
        let shown = store.show(key, WRITABLE);
        println!(
            "off {off:?}, on {on:?}; file {file:?}; shown {:?}",
            questions(&shown)
        );
        drop(std::fs::remove_dir_all(&dir));
        assert_eq!(on, SaveState::On);
        assert_eq!(
            file,
            ["S1", "S2", "S3", "S4", "After"],
            "a saved exchange left the file to make room for one never written"
        );
        assert_eq!(
            questions(&shown),
            [
                "S1", "S2", "S3", "S4", "Off2", "Off3", "Off4", "Off5", "After"
            ],
            "memory-only exchanges are capped on their own, oldest first"
        );
    }

    #[test]
    fn saving_off_writes_no_chat() {
        let root = temp_dir("saving_off");

        // An answer with saving off stays in memory: no folder, no file.
        let dir = root.join("chats");
        let store = ChatStore::new(Some(dir.clone()));
        store.load("exe:off", OFF);
        let shown = store.show("exe:off", OFF);
        let saved = append_in(
            &store,
            "exe:off",
            OFF,
            exchange("Kept?", OffsetDateTime::now_utc()),
        );
        let after = store.show("exe:off", OFF);
        println!(
            "off: shown {:?}, saved {saved:?}, view {:?}, folder exists {}",
            shown.save,
            questions(&after),
            dir.exists()
        );
        assert_eq!((shown.save, saved), (SaveState::Off, SaveState::Off));
        assert_eq!(questions(&after), ["Kept?"], "the chat lasts until quit");
        assert!(!dir.exists(), "saving off created the chats folder");
        // Too large to keep is not news when nothing is saved anyway.
        let huge = append_in(&store, "exe:off", OFF, sized("Huge", MAX_FILE_BYTES));
        println!("off, too large: {huge:?}");
        assert_eq!(huge, SaveState::Off);

        let dir = root;
        unread_files_are_read_only_to_clear(&dir);
        turning_saving_on_merges_the_file_once(&dir);
        drop(std::fs::remove_dir_all(&dir));
    }

    /// A file of a key first loaded while saving is off is not read, so a
    /// damaged one gains no backup; Clear reads it first, then deletes it and
    /// its backups -- unless the read leaves it Locked.
    fn unread_files_are_read_only_to_clear(dir: &Path) {
        let key = "exe:unread-corrupt";
        let path = path_of(dir, key);
        let corrupt = format!("{{\"key\":\"{key}\",\"entries\":[");
        std::fs::write(&path, &corrupt).unwrap();
        // An older copy with other bytes: a read would keep the corrupt file anew.
        std::fs::write(path.with_extension("json.bak.3"), file_text(key, &[good()])).unwrap();
        let store = ChatStore::new(Some(dir.to_owned()));
        store.load(key, OFF);
        let shown = store.show(key, OFF);
        let before_clear = listing_of(dir, key);
        println!("unread: {:?}, files {before_clear:?}", shown.save);
        assert_eq!(shown.save, SaveState::Off);
        assert!(
            !bak_of(&path).exists(),
            "a file that was not read gained a backup"
        );
        assert_eq!(before_clear.len(), 2, "the file and its old copy stay");
        let cleared = store.clear(Some(key), shown.display_generation, OFF);
        let left = listing_of(dir, key);
        println!(
            "cleared: {:?}, files left {left:?}",
            cleared.as_ref().map(|v| v.save)
        );
        assert_eq!(cleared.map(|v| v.save), Ok(SaveState::Off));
        assert_eq!(left, [], "Clear left the file or a copy");

        // Read first, the file holds another key's chat: Locked, so kept.
        let key = "exe:unread-other";
        let path = path_of(dir, key);
        let foreign = file_text("exe:someone-else", &[good()]);
        std::fs::write(&path, &foreign).unwrap();
        let store = ChatStore::new(Some(dir.to_owned()));
        store.load(key, OFF);
        let shown = store.show(key, OFF);
        let cleared = store.clear(Some(key), shown.display_generation, OFF);
        println!("other key: {:?}", cleared.as_ref().map(|v| v.save));
        assert_eq!(cleared.map(|v| v.save), Ok(LOCKED));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), foreign);
    }

    /// With saving turned on, the next answer of a key first loaded while it
    /// was off puts the file's exchanges before this session's; a key loaded
    /// while it was on already holds them. An answer given while saving was
    /// off stays on screen but never reaches the file, also once saving is on,
    /// and so does one asked while it was off and answered after it went on.
    fn turning_saving_on_merges_the_file_once(dir: &Path) {
        for (key, first) in [("exe:first-off", OFF), ("exe:first-on", WRITABLE)] {
            let store = store_holding_in(
                dir,
                key,
                &[exchange("Before", OffsetDateTime::now_utc())],
                first,
            );
            let path = path_of(dir, key);
            let stored = std::fs::read_to_string(&path).unwrap();
            let off = append_in(
                &store,
                key,
                OFF,
                exchange("During", OffsetDateTime::now_utc()),
            );
            let unchanged = std::fs::read_to_string(&path).unwrap() == stored;
            let on = append_in(
                &store,
                key,
                WRITABLE,
                exchange("After", OffsetDateTime::now_utc()),
            );
            let file = file_questions(dir, key);
            let shown = store.show(key, WRITABLE);
            println!(
                "{key}: off {off:?} (file unchanged {unchanged}), on {on:?}, file {file:?}, shown {:?}",
                questions(&shown)
            );
            assert_eq!((off, on), (SaveState::Off, SaveState::On), "{key}");
            assert!(unchanged, "{key}: saving off wrote the file");
            assert_eq!(file, ["Before", "After"], "{key}: the file");
            assert_eq!(
                questions(&shown),
                ["Before", "During", "After"],
                "{key}: shown"
            );

            // Asked with saving off, answered after it was turned on.
            let stored = std::fs::read_to_string(&path).unwrap();
            let late = SavedExchange {
                memory_only: true,
                ..exchange("Asked off", OffsetDateTime::now_utc())
            };
            let saved = append_in(&store, key, WRITABLE, late);
            let unchanged = std::fs::read_to_string(&path).unwrap() == stored;
            let shown = store.show(key, WRITABLE);
            println!(
                "{key}: asked off, answered on: {saved:?} (file unchanged {unchanged}), shown {:?}",
                questions(&shown)
            );
            assert!(
                unchanged,
                "{key}: an answer asked with saving off was written"
            );
            assert_eq!(questions(&shown).last(), Some(&"Asked off"), "{key}");
        }
    }

    /// Write `text` to `path`, last modified `days` days before `now`.
    fn seed(path: &Path, text: impl AsRef<[u8]>, now: OffsetDateTime, days: i64) -> PathBuf {
        std::fs::write(path, text).unwrap();
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified((now - Duration::days(days)).into())
            .unwrap();
        path.to_owned()
    }

    /// Files the startup pass must delete, and files it must leave as they are.
    #[derive(Default)]
    struct PassCases {
        gone: Vec<(&'static str, PathBuf)>,
        kept: Vec<(&'static str, PathBuf)>,
    }

    /// One seeded file: whether the pass deletes it, a label, its path, its
    /// contents and the days since it was last changed.
    type PassRow = (bool, &'static str, PathBuf, Vec<u8>, i64);

    /// Backups and `.tmp` files the pass deletes or leaves by their age.
    fn copy_rows(dir: &Path, now: OffsetDateTime) -> Vec<PassRow> {
        let old = |days: i64| entry(&exchange("Old", now - Duration::days(days)));
        // An exchange naming a provider this build does not know.
        let unreadable = |days: i64| {
            let mut unknown = old(days);
            unknown["provider"] = serde_json::json!("elsewhere");
            unknown
        };
        let junk = b"not a chat file".to_vec();
        let bak = |key: &str| bak_of(&path_of(dir, key));
        vec![
            (
                true,
                "unparseable backup, 701 days",
                bak("Junk backup old"),
                junk.clone(),
                701,
            ),
            (
                false,
                "unparseable backup, 699 days",
                bak("Junk backup new"),
                junk.clone(),
                699,
            ),
            (
                true,
                "backup whose newest entry is 701 days old",
                bak("Old backup"),
                file_text("Old backup", &[old(702), old(701)]).into_bytes(),
                0,
            ),
            (
                false,
                "backup whose newest entry is 699 days old",
                path_of(dir, "New backup").with_extension("json.bak.2"),
                file_text("New backup", &[old(702), old(699)]).into_bytes(),
                701,
            ),
            // The entries this build cannot read may be recent: the file's age decides.
            (
                false,
                "backup of old entries and an unreadable one, 1 day",
                bak("Unreadable backup new"),
                file_text("Unreadable backup new", &[old(701), unreadable(1)]).into_bytes(),
                1,
            ),
            (
                true,
                "backup of old entries and an unreadable one, 701 days",
                bak("Unreadable backup old"),
                file_text("Unreadable backup old", &[old(702), unreadable(701)]).into_bytes(),
                701,
            ),
            (
                true,
                ".tmp, 701 days",
                tmp_of(&path_of(dir, "Old tmp")),
                junk.clone(),
                701,
            ),
            (
                false,
                ".tmp, 699 days",
                tmp_of(&path_of(dir, "New tmp")),
                junk,
                699,
            ),
        ]
    }

    /// Chat files the pass deletes or leaves by their age, and a file it does not own.
    fn chat_rows(dir: &Path, now: OffsetDateTime) -> Vec<PassRow> {
        let old = |days: i64| entry(&exchange("Old", now - Duration::days(days)));
        let junk = b"not a chat file".to_vec();
        let not_text = vec![0xff, 0xfe, 0xfd];
        let chat = |key: &str| path_of(dir, key);
        let foreign = file_text("Real Name", &[old(701)]).into_bytes();
        vec![
            (
                true,
                "chat whose only entry expired",
                chat("All expired"),
                file_text("All expired", &[old(701)]).into_bytes(),
                0,
            ),
            (
                true,
                "unparseable chat, 701 days",
                chat("Junk old"),
                junk.clone(),
                701,
            ),
            (
                false,
                "unparseable chat, 699 days",
                chat("Junk new"),
                junk.clone(),
                699,
            ),
            (
                true,
                "unreadable chat, 701 days",
                chat("Unreadable old"),
                not_text.clone(),
                701,
            ),
            (
                false,
                "unreadable chat, 699 days",
                chat("Unreadable new"),
                not_text,
                699,
            ),
            (
                true,
                "another game's chat, 701 days",
                chat("Foreign old"),
                foreign.clone(),
                701,
            ),
            (
                false,
                "another game's chat, 699 days",
                chat("Foreign new"),
                foreign,
                699,
            ),
            (
                false,
                "a file the store does not name",
                dir.join("notes.txt"),
                junk,
                701,
            ),
        ]
    }

    /// Seed in `dir` every file the startup pass deletes or leaves by its age.
    fn seed_pass_cases(dir: &Path, now: OffsetDateTime) -> PassCases {
        let mut cases = PassCases::default();
        for (gone, label, path, text, days) in
            copy_rows(dir, now).into_iter().chain(chat_rows(dir, now))
        {
            let path = seed(&path, text, now, days);
            if gone {
                cases.gone.push((label, path));
            } else {
                cases.kept.push((label, path));
            }
        }
        cases
    }

    #[test]
    fn startup_pass_expires() {
        let now = OffsetDateTime::now_utc();
        let dir = temp_dir("startup_pass");
        let mut cases = seed_pass_cases(&dir, now);
        let expired = entry(&exchange("Expired", now - Duration::days(701)));
        let fresh = entry(&exchange("Kept", now));
        let unknown = serde_json::json!({ "kind": "note", "text": "From a newer build" });
        let half = seed(
            &path_of(&dir, "Half expired"),
            file_text("Half expired", &[expired.clone(), fresh.clone()]),
            now,
            0,
        );
        let damaged_text = file_text(
            "Damaged",
            &[unknown.clone(), expired.clone(), fresh.clone()],
        );
        seed(&path_of(&dir, "Damaged"), &damaged_text, now, 0);
        seed(
            &path_of(&dir, "Damaged, none expired"),
            file_text("Damaged, none expired", &[unknown, fresh.clone()]),
            now,
            0,
        );
        // A chat in memory, with an expired entry on disk and an old backup.
        let shown_text = file_text("Shown", &[expired.clone(), fresh.clone()]);
        seed(&path_of(&dir, "Shown"), &shown_text, now, 0);
        cases.kept.push((
            "in memory: backup",
            seed(
                &bak_of(&path_of(&dir, "Shown")),
                "not a chat file",
                now,
                701,
            ),
        ));
        let store = ChatStore::new(Some(dir.clone()));
        store.load("Shown", WRITABLE);
        let before = listing(&dir);
        println!("before: {before:#?}");

        store.startup_pass(READ_ONLY, now);
        assert_eq!(listing(&dir), before, "read-only: the listing changed");

        store.startup_pass(WRITABLE, now);
        let after = listing(&dir);
        println!("after: {after:#?}");
        only_expired_files_went(&cases, &before, &after);
        assert_eq!(
            file_questions(&dir, "Half expired"),
            ["Kept"],
            "one of two expired"
        );
        assert!(
            !bak_of(&half).exists(),
            "a backup of a readable file was made"
        );
        damaged_files_are_backed_up_when_rewritten(&dir, &damaged_text);
        assert_eq!(
            std::fs::read_to_string(path_of(&dir, "Shown")).unwrap(),
            shown_text,
            "in memory: changed"
        );
        assert!(
            store.memory.lock().keys.keys().eq(["Shown"]),
            "the pass added a chat to memory"
        );

        let off = pass_with_saving_off(&[expired, fresh], now);
        remove_all(&[&dir, &off]);
    }

    /// After the pass a damaged file that held an expired entry is rewritten with
    /// its old text (`damaged_text`) in a backup; one that held none is untouched.
    fn damaged_files_are_backed_up_when_rewritten(dir: &Path, damaged_text: &str) {
        assert_eq!(
            file_questions(dir, "Damaged"),
            ["Kept"],
            "damaged: the rewrite"
        );
        assert_eq!(
            std::fs::read_to_string(bak_of(&path_of(dir, "Damaged"))).unwrap(),
            damaged_text,
            "damaged: the backup"
        );
        assert_eq!(
            file_questions(dir, "Damaged, none expired").len(),
            1,
            "nothing expired: the file changed"
        );
        assert!(
            !bak_of(&path_of(dir, "Damaged, none expired")).exists(),
            "nothing expired: a backup"
        );
    }

    /// The pass that turned the listing `before` into `after` deleted every file
    /// of `cases.gone` and left each of `cases.kept` as it was.
    fn only_expired_files_went(cases: &PassCases, before: &[Listed], after: &[Listed]) {
        let at = |path: &Path| {
            let name = path.file_name().unwrap().to_string_lossy();
            after.iter().find(|(file, ..)| *file == name).cloned()
        };
        for (label, path) in &cases.gone {
            assert!(at(path).is_none(), "{label}: kept");
        }
        for (label, path) in &cases.kept {
            let name = path.file_name().unwrap().to_string_lossy();
            let was = before.iter().find(|(file, ..)| *file == name).cloned();
            assert_eq!(at(path), was, "{label}: changed");
        }
    }

    /// Saving off, an expired entry is still removed. Returns the folder used.
    fn pass_with_saving_off(entries: &[serde_json::Value], now: OffsetDateTime) -> PathBuf {
        let off = temp_dir("startup_pass_off");
        seed(
            &path_of(&off, "Half expired"),
            file_text("Half expired", entries),
            now,
            0,
        );
        ChatStore::new(Some(off.clone())).startup_pass(OFF, now);
        println!("saving off: {:#?}", listing(&off));
        assert_eq!(file_questions(&off, "Half expired"), ["Kept"], "saving off");
        off
    }

    /// Remove each folder a test made, and fail when one is left.
    fn remove_all(folders: &[&Path]) {
        for folder in folders {
            drop(std::fs::remove_dir_all(folder));
            println!("{} left: {}", folder.display(), folder.exists());
            assert!(!folder.exists(), "the test left {}", folder.display());
        }
    }

    /// The `state` and `reason` literals of every `SaveState` equal those of
    /// chat.ts's `SaveState`.
    fn save_state_literals_match(chat: &str) {
        let states = [
            SaveState::On,
            SaveState::ReadOnly {
                reason: ReadOnlyReason::Library,
            },
            SaveState::ReadOnly {
                reason: ReadOnlyReason::ChatFile,
            },
            SaveState::Failed,
            SaveState::Skipped,
            SaveState::Off,
        ];
        let (mut rust_states, mut rust_reasons) = (Vec::new(), Vec::new());
        for state in states {
            // A new variant fails to compile here; add it to the list too.
            match state {
                SaveState::On
                | SaveState::Off
                | SaveState::Failed
                | SaveState::Skipped
                | SaveState::ReadOnly {
                    reason: ReadOnlyReason::Library | ReadOnlyReason::ChatFile,
                } => {}
            }
            let json = serde_json::to_value(state).unwrap();
            rust_states.push(json["state"].as_str().unwrap().to_owned());
            if let Some(reason) = json.get("reason") {
                rust_reasons.push(reason.as_str().unwrap().to_owned());
            }
        }
        let typescript_literals = |field: &str| {
            let (_, declaration) = chat
                .split_once("type SaveState =")
                .expect("chat.ts declares no SaveState");
            let mut depth = 0_i32;
            let end = declaration
                .char_indices()
                .find(|&(_, c)| {
                    match c {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    c == ';' && depth == 0
                })
                .map_or(declaration.len(), |(at, _)| at);
            let (declaration, _) = declaration.split_at(end);
            let mut literals = Vec::new();
            for (_, after) in declaration.split(&format!("{field}:")).enumerate().skip(1) {
                let value = after.split([';', '}']).next().unwrap_or_default();
                literals.extend(value.split('\'').skip(1).step_by(2).map(str::to_owned));
            }
            literals
        };
        let sorted = |mut list: Vec<String>| {
            list.sort();
            list.dedup();
            list
        };
        let (rust_states, rust_reasons) = (sorted(rust_states), sorted(rust_reasons));
        let ts_states = sorted(typescript_literals("state"));
        let ts_reasons = sorted(typescript_literals("reason"));
        println!("state: Rust {rust_states:?}, TypeScript {ts_states:?}");
        println!("reason: Rust {rust_reasons:?}, TypeScript {ts_reasons:?}");
        assert!(!rust_states.is_empty(), "no SaveState value serialised");
        assert_eq!(ts_states, rust_states, "SaveState's state literals");
        assert_eq!(ts_reasons, rust_reasons, "SaveState's reason literals");
    }

    /// Rust's `Provider` names equal the companion store's `Provider` literals.
    fn providers_match(companion: &str) {
        let providers: Vec<String> = [Provider::Gemini, Provider::Claude, Provider::Openai]
            .into_iter()
            .map(|provider| {
                // A new variant fails to compile here; add it to the list too.
                match provider {
                    Provider::Gemini | Provider::Claude | Provider::Openai => {}
                }
                serde_json::to_value(provider)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        let names: Vec<&str> = providers.iter().map(String::as_str).collect();
        println!("Provider: {names:?}");
        let mismatches = crate::util::alias_mismatches(companion, "Provider", &names);
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }

    #[test]
    fn chat_types_mirror_rust() {
        let chat = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../src/lib/utils/chat.ts"
        ));
        let companion = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../src/lib/stores/companion.svelte.ts"
        ));

        save_state_literals_match(chat);

        let full = SavedExchange {
            screenshot: true,
            search: Some(SearchReport {
                searched: true,
                queries: vec!["foo".to_owned()],
                sources: vec![SearchSource {
                    title: "Foo".to_owned(),
                    url: "https://example.com/".to_owned(),
                    host: "example.com".to_owned(),
                }],
                suggestion_html: "<div>foo</div>".to_owned(),
                note: SearchNote::None,
                hints: false,
            }),
            ..exchange("Where next?", OffsetDateTime::now_utc())
        };
        let empty = exchange("Where next?", OffsetDateTime::now_utc());
        // `provider` names the TypeScript alias, which lives in the companion store.
        let source = format!("{chat}\n{companion}");
        let (full_fields, empty_fields) = (
            crate::util::json_fields(&serde_json::to_value(&full).unwrap()),
            crate::util::json_fields(&serde_json::to_value(&empty).unwrap()),
        );
        let typescript = crate::util::ts_fields(chat, "interface SavedExchange {");
        println!("SavedExchange: full {full_fields:?}, empty {empty_fields:?}");
        println!("SavedExchange: TypeScript {typescript:?}");
        assert!(
            !full_fields.is_empty() && !typescript.is_empty(),
            "no fields read from Rust or TypeScript"
        );
        let mismatches =
            crate::util::mirror_mismatches(&typescript, &full_fields, &empty_fields, &source);
        assert!(mismatches.is_empty(), "{mismatches:#?}");

        providers_match(companion);

        let view = ChatView {
            display_generation: 2,
            exchanges: vec![full],
            save: SaveState::On,
            notice: Some(ChatNotice::Partial),
        };
        let unset = ChatView {
            notice: None,
            ..view.clone()
        };
        let fields = crate::util::json_fields(&serde_json::to_value(&view).unwrap());
        let unset = crate::util::json_fields(&serde_json::to_value(&unset).unwrap());
        let typescript = crate::util::ts_fields(chat, "interface ChatView {");
        println!("ChatView: Rust {fields:?}, TypeScript {typescript:?}");
        assert!(
            !fields.is_empty() && !typescript.is_empty(),
            "no fields read from Rust or TypeScript"
        );
        let mismatches = crate::util::mirror_mismatches(&typescript, &fields, &unset, &source);
        assert!(mismatches.is_empty(), "{mismatches:#?}");

        let notices: Vec<String> = [ChatNotice::Damaged, ChatNotice::Partial]
            .into_iter()
            .map(|notice| {
                // A new variant fails to compile here; add it to the list too.
                match notice {
                    ChatNotice::Damaged | ChatNotice::Partial => {}
                }
                serde_json::to_value(notice)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        let names: Vec<&str> = notices.iter().map(String::as_str).collect();
        println!("ChatNotice: {names:?}");
        let mismatches = crate::util::alias_mismatches(chat, "ChatNotice", &names);
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }

    /// Per file, the needle's count, printed; fails when no file was read.
    fn scan(needle: &str) -> Vec<(PathBuf, usize)> {
        let counts = crate::util::count_in_sources_by_file(needle);
        println!("{needle}: {} files scanned", counts.len());
        for (file, count) in counts.iter().filter(|(_, count)| *count > 0) {
            println!("  {}: {count}", file.display());
        }
        assert!(!counts.is_empty(), "no source file scanned for {needle}");
        counts
    }

    /// Files written before the date library changed keep loading: every
    /// `savedAt` came from the clock as RFC 3339 in UTC, any fraction length,
    /// years up to 9999. A leap second never came from the clock, but a
    /// hand-edited file may hold one, so it must parse too.
    #[test]
    fn saved_at_reads_chrono_written_values() {
        let template = entry(&exchange("Where next?", OffsetDateTime::now_utc()));
        for written in [
            "2026-11-05T19:19:09.123456789Z",
            "2026-11-05T19:19:09Z",
            "9999-12-31T23:59:59.999999999Z",
            "2016-12-31T23:59:60Z",
        ] {
            let mut value = template.clone();
            value["savedAt"] = serde_json::Value::from(written);
            let ChatEntry::Exchange(read) = serde_json::from_value(value).unwrap();
            let text = serde_json::to_string(&ChatEntry::Exchange(read.clone())).unwrap();
            let ChatEntry::Exchange(again) = serde_json::from_str(&text).unwrap();
            assert_eq!(again.saved_at, read.saved_at, "{written} -> {text}");
        }
    }

    #[test]
    fn stored_types_hold_no_image_bytes() {
        let stored = [
            PathBuf::from("chat_store.rs"),
            Path::new("ai").join("search.rs"),
        ];
        for needle in [concat!("Vec<", "u8>"), concat!("base", "64")] {
            for (file, count) in scan(needle) {
                if stored.contains(&file) {
                    assert_eq!(count, 0, "{needle} in {}", file.display());
                }
            }
        }
        let needle = concat!("\"", "chats", "\"");
        for (file, count) in scan(needle) {
            if file == stored[0] {
                assert!(count >= 1, "chat_store.rs does not name the folder");
            } else {
                assert_eq!(count, 0, "{needle} in {}", file.display());
            }
        }
    }

    /// A chat file that is not UTF-8 is a damaged file: kept as it was, and
    /// the chat starts empty and is saved.
    #[test]
    fn a_chat_that_is_not_utf8_is_kept_and_saved_again() {
        let dir = temp_dir("utf16");
        let key = "exe:utf16";
        let path = path_of(&dir, key);
        let bytes = crate::state::tests::utf16le(&file_text(key, &[good()]));
        std::fs::write(&path, &bytes).unwrap();

        let shown = view(&dir, key, WRITABLE);
        println!(
            "utf16: {:?}, {} exchanges",
            shown.save,
            shown.exchanges.len()
        );

        assert_eq!(
            shown.save,
            SaveState::On,
            "a re-encoded file locked the chat"
        );
        assert_eq!(std::fs::read(bak_of(&path)).unwrap(), bytes);
        assert_eq!(append_to(&dir, key, WRITABLE), SaveState::On);
        drop(std::fs::remove_dir_all(&dir));
    }

    /// A reader sharing read and write but not delete -- a scanner or backup
    /// tool -- holds the chat file briefly while it is replaced.
    #[cfg(windows)]
    #[test]
    fn a_write_waits_out_a_reader_without_delete_sharing() {
        let dir = temp_dir("write_held");
        let key = "Held";
        let path = path_of(&dir, key);
        std::fs::write(&path, file_text(key, &[])).unwrap();
        let release =
            crate::state::hold_without_delete_sharing(&path, std::time::Duration::from_millis(300))
                .unwrap();

        let newer = file_text(key, &[good()]);
        let written = write_chat(&dir, &file_hash(key), &newer);
        release.join().unwrap();

        assert!(written.is_ok(), "{written:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn write_sites_are_confined() {
        let allowed = [
            PathBuf::from("state.rs"),
            PathBuf::from("chat_store.rs"),
            PathBuf::from("main.rs"),
            Path::new("ai").join("cli.rs"),
            Path::new("ai").join("mod.rs"),
        ];
        for needle in [
            concat!("File::", "create"),
            concat!("Open", "Options"),
            concat!("fs::", "write"),
            concat!("fs::", "rename"),
            concat!("remove_", "file"),
            concat!("remove_", "dir"),
            concat!("create_", "dir"),
            concat!("fs::", "copy"),
        ] {
            for (file, count) in scan(needle) {
                assert!(
                    count == 0 || allowed.contains(&file),
                    "{needle} in {} ({count}), outside {allowed:?}",
                    file.display()
                );
            }
        }
    }
}
