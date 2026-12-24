//! Games installed through Epic, read from the files its launcher keeps.
//!
//! There are two formats: a log of installations with a catalogue beside it,
//! and the older folder of one manifest per game. Nothing else is opened: the
//! sign-in and account files lie in the same folders.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::{Removes, ScanOutcome};
use crate::models::{Game, GameSource, UnknownFields};

/// What every stored Epic game's id starts with; the catalogue item follows.
const ID_PREFIX: &str = "epic_";

/// The one server covers are loaded from.
const COVER_HOST: &str = "https://cdn1.epicgames.com/";

/// Where Epic keeps its files.
pub(crate) struct Folders {
    log: PathBuf,
    catalogue: PathBuf,
    manifests: PathBuf,
}

impl Folders {
    /// Epic's files below the user's local app data and the PC's program data.
    pub(crate) fn below(local_data: &Path, program_data: &Path) -> Self {
        let data = local_data.join("com.epicgames.eglv2");
        Self {
            log: data.join("installations.jsonl"),
            catalogue: data.join("cache").join("prod").join("catalog-cache.json"),
            manifests: program_data
                .join("Epic")
                .join("EpicGamesLauncher")
                .join("Data")
                .join("Manifests"),
        }
    }
}

/// The disk as the scan needs it, so a test can record what is opened and
/// take a drive away.
trait Disk {
    fn read(&self, file: &Path) -> io::Result<Vec<u8>>;
    fn list(&self, folder: &Path) -> io::Result<Vec<PathBuf>>;
    /// `Err` means "cannot tell", which is not a "no".
    fn exists(&self, path: &Path) -> io::Result<bool>;
    /// Whether the drive or share `root` is there at all.
    fn root_answers(&self, root: &Path) -> bool;
}

struct RealDisk;

impl Disk for RealDisk {
    fn read(&self, file: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(file)
    }

    fn list(&self, folder: &Path) -> io::Result<Vec<PathBuf>> {
        std::fs::read_dir(folder)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect()
    }

    fn exists(&self, path: &Path) -> io::Result<bool> {
        path.try_exists()
    }

    fn root_answers(&self, root: &Path) -> bool {
        root.metadata().is_ok()
    }
}

/// One installation, as either format describes it.
struct Entry {
    item: String,
    namespace: String,
    artifact: String,
    /// Only the older format has one.
    display_name: String,
    dir: String,
    program: String,
    command: String,
    is_addon: bool,
    complete: bool,
    from_manifest: bool,
}

impl Entry {
    fn from_row(row: &Value) -> Self {
        Self {
            item: text(row, "itemId"),
            namespace: text(row, "namespace"),
            artifact: text(row, "artifactId"),
            display_name: String::new(),
            dir: text(row, "dir"),
            program: text(row, "launchExecutable"),
            command: text(row, "launchCommand"),
            is_addon: !text(row, "parentInstallationId").is_empty(),
            complete: row.get("complete").and_then(Value::as_bool) != Some(false),
            from_manifest: false,
        }
    }

    /// `None` when the manifest does not say which item it is about.
    fn from_manifest(manifest: &Value) -> Option<Self> {
        let item = text(manifest, "CatalogItemId");
        if item.is_empty() {
            return None;
        }
        let artifact = text(manifest, "AppName");
        let main_game = text(manifest, "MainGameAppName");
        Some(Self {
            item,
            namespace: text(manifest, "CatalogNamespace"),
            is_addon: !main_game.is_empty() && main_game != artifact,
            artifact,
            display_name: text(manifest, "DisplayName").trim().to_owned(),
            dir: text(manifest, "InstallLocation"),
            program: text(manifest, "LaunchExecutable"),
            command: text(manifest, "LaunchCommand"),
            complete: manifest
                .get("bIsIncompleteInstall")
                .and_then(Value::as_bool)
                != Some(true),
            from_manifest: true,
        })
    }
}

/// The text at `key`; empty when there is none.
fn text(value: &Value, key: &str) -> String {
    let found = value.get(key).and_then(Value::as_str);
    found.unwrap_or_default().to_owned()
}

/// What the log says about one installation.
#[derive(Default)]
struct Installation {
    /// Every item its rows named.
    items: BTreeSet<String>,
    /// Its last row; `None` once that row says it was removed.
    live: Option<Entry>,
}

/// What the log says about an item.
#[derive(PartialEq, Eq)]
enum InLog {
    Unnamed,
    /// The last row of every installation of it says it was removed.
    Removed,
    Named,
}

#[derive(Default)]
struct Log {
    installations: BTreeMap<String, Installation>,
    /// Nothing is missing: only then can a removal be believed.
    whole: bool,
}

impl Log {
    /// Fold the rows of the log, or say why it cannot be read at all.
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let mut lines = bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.trim_ascii().is_empty());
        let header: Value = lines
            .next()
            .and_then(|line| serde_json::from_slice(line).ok())
            .ok_or("it has no header row")?;
        check_version(&header, "version")?;

        let mut log = Self::default();
        let mut rows = 0_u64;
        let mut unreadable = 0_u64;
        for line in lines {
            rows += 1;
            if !log.add(line) {
                unreadable += 1;
            }
        }
        // `entries` counts the rows at the log's last rewrite; later ones are
        // appended, so fewer means that some were lost.
        let expected = header.get("entries").and_then(Value::as_u64);
        let has_all = expected.is_some_and(|expected| rows >= expected);
        if unreadable > 0 || !has_all {
            let expected = expected.map_or_else(|| "?".to_owned(), |expected| expected.to_string());
            tracing::warn!(
                "Epic's list of installations is damaged: {rows} rows of at least {expected}, {unreadable} unreadable"
            );
        }
        // A log without a single row proves nothing about a stored game.
        log.whole = unreadable == 0 && has_all && rows > 0;
        Ok(log)
    }

    /// Take in one row; whether it could be read.
    fn add(&mut self, line: &[u8]) -> bool {
        let Ok(row) = serde_json::from_slice::<Value>(line) else {
            return false;
        };
        let id = text(&row, "installationId");
        let removed = row.get("deleted").and_then(Value::as_bool) == Some(true);
        let entry = Entry::from_row(&row);
        // A removal names the installation only.
        if id.is_empty() || (entry.item.is_empty() && !removed) {
            return false;
        }
        let installation = self.installations.entry(id).or_default();
        if !entry.item.is_empty() {
            installation.items.insert(entry.item.clone());
        }
        installation.live = (!removed).then_some(entry);
        true
    }

    fn state_of(&self, item: &str) -> InLog {
        let mut state = InLog::Unnamed;
        for installation in self.installations.values() {
            if installation.items.contains(item) {
                if installation.live.is_some() {
                    return InLog::Named;
                }
                state = InLog::Removed;
            }
        }
        state
    }
}

/// Refuse a file of a format this build does not know.
fn check_version(value: &Value, key: &str) -> Result<(), String> {
    match value.get(key).and_then(Value::as_u64) {
        Some(1) => Ok(()),
        Some(other) => Err(format!("unknown version {other}")),
        None => Err("it names no version".to_owned()),
    }
}

/// `None` when there is no log. One that cannot be read is empty and not whole.
fn read_log(disk: &dyn Disk, file: &Path) -> Option<Log> {
    let parsed = match disk.read(file) {
        Ok(bytes) => Log::parse(&bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => Err(e.to_string()),
    };
    Some(parsed.unwrap_or_else(|reason| {
        tracing::warn!("Epic's list of installations cannot be read: {reason}");
        Log::default()
    }))
}

#[derive(Default)]
struct Manifests {
    entries: Vec<Entry>,
    whole: bool,
}

/// `None` when there is no folder of older manifests.
fn read_manifests(disk: &dyn Disk, folder: &Path) -> Option<Manifests> {
    let mut files = match disk.list(folder) {
        Ok(files) => files,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!("Epic's folder of manifests cannot be read: {e}");
            return Some(Manifests::default());
        }
    };
    files.retain(|file| file.extension().is_some_and(|ext| ext == "item"));
    files.sort();
    let entries: Vec<Entry> = files
        .iter()
        .filter_map(|file| {
            let manifest: Value = serde_json::from_slice(&disk.read(file).ok()?).ok()?;
            Entry::from_manifest(&manifest)
        })
        .collect();
    let unreadable = files.len() - entries.len();
    if unreadable > 0 {
        tracing::warn!("{unreadable} of Epic's manifests cannot be read");
    }
    Some(Manifests {
        entries,
        whole: unreadable == 0,
    })
}

/// What Epic's catalogue knows, by item. Without it games lose their names,
/// never their place in the library.
struct Catalogue(Map<String, Value>);

impl Catalogue {
    fn read(disk: &dyn Disk, file: &Path) -> Self {
        let parsed = match disk.read(file) {
            Ok(bytes) => Self::parse(&bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Map::new()),
            Err(e) => Err(e.to_string()),
        };
        Self(parsed.unwrap_or_else(|reason| {
            tracing::warn!("Epic's catalogue cannot be read: {reason}");
            Map::new()
        }))
    }

    fn parse(bytes: &[u8]) -> Result<Map<String, Value>, String> {
        let mut file: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        check_version(&file, "schemaVersion")?;
        match file.get_mut("items").map(Value::take) {
            Some(Value::Object(items)) => Ok(items),
            _ => Err("it has no items".to_owned()),
        }
    }

    fn item(&self, id: &str) -> CatalogueItem<'_> {
        CatalogueItem(self.0.get(id).and_then(|entry| entry.get("item")))
    }
}

/// One item of the catalogue; `None` when it is not in there.
struct CatalogueItem<'a>(Option<&'a Value>);

impl CatalogueItem<'_> {
    fn list(&self, key: &str) -> impl Iterator<Item = &Value> {
        let list = self.0.and_then(|item| item.get(key));
        list.and_then(Value::as_array).into_iter().flatten()
    }

    fn title(&self) -> Option<String> {
        let title = text(self.0?, "title").trim().to_owned();
        (!title.is_empty()).then_some(title)
    }

    /// The first part of each category path.
    fn categories(&self) -> BTreeSet<String> {
        self.list("categories")
            .map(|category| text(category, "path"))
            .filter_map(|path| path.split('/').next().map(str::to_owned))
            .filter(|top| !top.is_empty())
            .collect()
    }

    /// What the start link calls the game: the installed build's own name when
    /// the catalogue lists it for Windows, or lists none; else the first listed.
    fn app(&self, artifact: &str) -> String {
        let listed: Vec<String> = self
            .list("releaseInfo")
            .filter(|release| {
                let platforms = release.get("platform").and_then(Value::as_array);
                platforms.is_some_and(|names| names.iter().any(|name| name == "Windows"))
            })
            .map(|release| text(release, "appId"))
            .filter(|app| !app.is_empty())
            .collect();
        match listed.first() {
            Some(first) if !listed.iter().any(|app| app == artifact) => first.clone(),
            _ => artifact.to_owned(),
        }
    }

    fn cover(&self) -> Option<String> {
        self.list("keyImages")
            .filter(|image| text(image, "type") == "DieselGameBoxTall")
            .map(|image| text(image, "url"))
            .find(|url| url.starts_with(COVER_HOST))
            .map(|url| {
                let separator = if url.contains('?') { '&' } else { '?' };
                format!("{url}{separator}w=600&h=800&resize=1")
            })
    }
}

/// Whether `part` may stand in a game's id and in its start link: nothing that
/// needs escaping, and no `..`.
pub(crate) fn is_id_part(part: &str) -> bool {
    (1..=100).contains(&part.len())
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && part.bytes().any(|b| b != b'.')
}

/// The drive `dir` is on, when it is a plain folder of this PC. Other accounts
/// may be able to write the older manifests, and only asking whether a folder
/// on a server exists signs in there: so the text decides, before the disk is
/// asked anything.
fn local_drive(dir: &str) -> Option<&Path> {
    let drive = dir.get(..3)?;
    let is_drive = matches!(
        drive.as_bytes(),
        [letter, b':', b'/' | b'\\'] if letter.is_ascii_alphabetic()
    );
    let climbs = dir.split(['/', '\\']).any(|part| part == "..");
    (is_drive && !climbs).then(|| Path::new(drive))
}

/// The program `listed` below `dir`. Epic's file names it; a path that leads
/// out of the folder, or to something else than a program, is not followed.
fn program_path(dir: &str, listed: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = listed.split(['/', '\\']).collect();
    let stays_inside =
        !listed.starts_with(['/', '\\']) && !listed.contains(':') && !parts.contains(&"..");
    let is_exe = Path::new(parts.last()?)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
    if local_drive(dir).is_none() || !stays_inside || !is_exe {
        return None;
    }
    let named = parts.iter().filter(|part| !matches!(**part, "" | "."));
    Some(named.fold(PathBuf::from(dir), |path, part| path.join(part)))
}

/// The last part of a Windows path, on any system.
fn folder_name(dir: &str) -> &str {
    let mut parts = dir.rsplit(['/', '\\']);
    parts.find(|part| !part.is_empty()).unwrap_or(dir)
}

/// Why `entry` is not a game, if it is not. An item the catalogue does not
/// know is taken for one: better a tool in the list than a missing game.
fn not_a_game(entry: &Entry, item: &CatalogueItem<'_>) -> Option<&'static str> {
    let categories = item.categories();
    if entry.is_addon || categories.contains("addons") || categories.contains("dlc") {
        Some("add-on")
    } else if entry.namespace == "ue" {
        Some("engine or plugin")
    } else if !categories.is_empty() && !categories.contains("games") {
        Some("tool")
    } else if entry.command.to_lowercase().contains(".uproject") {
        Some("mod kit")
    } else {
        None
    }
}

/// The games among some installations.
#[derive(Default)]
struct Listing {
    games: Vec<Game>,
    /// Ids of games the catalogue has no name for.
    undescribed: BTreeSet<String>,
    /// How many installations were passed over, by reason.
    skipped: BTreeMap<&'static str, usize>,
}

impl Listing {
    fn skipped_text(&self) -> String {
        let counts = self.skipped.iter().map(|(why, n)| format!("{why} {n}"));
        counts.collect::<Vec<_>>().join(", ")
    }
}

/// List the games among `entries`. Two installations of one item are one game,
/// the one whose program exists.
fn list_games(
    disk: &dyn Disk,
    catalogue: &Catalogue,
    entries: &[&Entry],
    stored: &[Game],
) -> Listing {
    let mut listing = Listing::default();
    let mut on_disk: BTreeSet<String> = BTreeSet::new();
    for entry in entries {
        let item = catalogue.item(&entry.item);
        match game_of(disk, entry, &item, stored) {
            Err(reason) => *listing.skipped.entry(reason).or_default() += 1,
            Ok((game, there)) => {
                if item.title().is_none() {
                    listing.undescribed.insert(game.id.clone());
                }
                let first_there = there && on_disk.insert(game.id.clone());
                match listing.games.iter_mut().find(|g| g.id == game.id) {
                    Some(seen) if first_there => *seen = game,
                    Some(_) => {}
                    None => listing.games.push(game),
                }
            }
        }
    }
    listing
}

/// The game `entry` describes and whether its program is there, or why it is
/// not listed.
fn game_of(
    disk: &dyn Disk,
    entry: &Entry,
    item: &CatalogueItem<'_>,
    stored: &[Game],
) -> Result<(Game, bool), &'static str> {
    if let Some(reason) = not_a_game(entry, item) {
        return Err(reason);
    }
    let program = program_path(&entry.dir, &entry.program).ok_or("no program")?;
    let app = item.app(&entry.artifact);
    if ![&entry.item, &entry.namespace, &app]
        .iter()
        .all(|part| is_id_part(part))
    {
        tracing::warn!("Skipped an Epic installation: an id of it cannot be used in a link");
        return Err("unusable id");
    }
    let id = format!("{ID_PREFIX}{}", entry.item);
    let there = disk.exists(&program);
    // A game being updated is listed; one that was never there yet is not.
    if !entry.complete && matches!(there, Ok(false)) && !stored.iter().any(|g| g.id == id) {
        return Err("still being installed");
    }
    let name = item.title().unwrap_or_else(|| {
        if entry.display_name.is_empty() {
            folder_name(&entry.dir).to_owned()
        } else {
            entry.display_name.clone()
        }
    });
    let exe_name = program
        .file_name()
        .map_or_default(|file| file.to_string_lossy().into_owned());
    let game = Game {
        id,
        name,
        source: GameSource::Epic,
        source_id: Some(format!("{}:{}:{app}", entry.namespace, entry.item)),
        exe_name,
        exe_path: Some(program.to_string_lossy().into_owned()),
        install_dir: Some(entry.dir.clone()),
        cover_art_path: item.cover(),
        last_played: None,
        play_time_minutes: 0,
        from_shared_file: entry.from_manifest,
        unknown: UnknownFields::new(),
    };
    Ok((game, there.unwrap_or(false)))
}

/// Whether the folder of a game is certainly gone: its drive answers, and the
/// folder is not on it. Anything less certain is a "no".
fn is_folder_gone(disk: &dyn Disk, dir: &str) -> bool {
    local_drive(dir).is_some_and(|drive| disk.root_answers(drive))
        && matches!(disk.exists(Path::new(dir)), Ok(false))
}

/// Discover the games installed through Epic. `stored` are the library's
/// games, needed to tell which of them were uninstalled.
pub(crate) fn discover_epic_games(folders: &Folders, stored: &[Game]) -> ScanOutcome {
    scan(&RealDisk, folders, stored)
}

fn scan(disk: &dyn Disk, folders: &Folders, stored: &[Game]) -> ScanOutcome {
    let log = read_log(disk, &folders.log);
    let manifests = read_manifests(disk, &folders.manifests);
    if log.is_none() && manifests.is_none() {
        tracing::info!("Epic is not installed");
        return ScanOutcome::partial(GameSource::Epic, Vec::new());
    }
    let catalogue = Catalogue::read(disk, &folders.catalogue);
    // No log is not a whole one: the older manifests alone remove nothing.
    let log = log.unwrap_or_default();
    let manifests = manifests.unwrap_or(Manifests {
        entries: Vec::new(),
        whole: true,
    });

    // The log is the newer format, so it wins where both name an item.
    let entries: Vec<&Entry> = log
        .installations
        .values()
        .filter_map(|installation| installation.live.as_ref())
        .chain(
            manifests
                .entries
                .iter()
                .filter(|entry| log.state_of(&entry.item) == InLog::Unnamed),
        )
        .collect();
    let mut listing = list_games(disk, &catalogue, &entries, stored);
    let uninstalled = log.installations.values().filter(|i| i.live.is_none());
    listing.skipped.insert("removed", uninstalled.count());

    // Every way out needs both formats read whole: a lost row may say that the
    // game was installed again, a lost manifest where it was moved to. Then two
    // of three must agree: the log's removal, no older manifest, and no folder
    // it could still be in.
    let all_read = log.whole && manifests.whole;
    let is_removed = |game: &&Game| {
        let Some(item) = game.id.strip_prefix(ID_PREFIX) else {
            return false;
        };
        let in_manifests = || manifests.entries.iter().filter(|entry| entry.item == item);
        let unnamed = in_manifests().next().is_none();
        // A manifest may know where Epic moved the game to.
        let is_gone = || {
            let dir = game.install_dir.as_deref();
            dir.is_some_and(|dir| is_folder_gone(disk, dir))
                && in_manifests().all(|entry| is_folder_gone(disk, &entry.dir))
        };
        all_read
            && match log.state_of(item) {
                InLog::Named => false,
                InLog::Removed => unnamed || is_gone(),
                InLog::Unnamed => unnamed && is_gone(),
            }
    };
    let removed: BTreeSet<String> = stored
        .iter()
        .filter(|game| game.source == GameSource::Epic)
        .filter(is_removed)
        .map(|game| game.id.clone())
        .collect();
    tracing::info!(
        "Epic scan finished: {} games found, {} stored ones removed, skipped: [{}] (read whole: log {}, older manifests {})",
        listing.games.len(),
        removed.len(),
        listing.skipped_text(),
        log.whole,
        manifests.whole
    );
    ScanOutcome {
        source: GameSource::Epic,
        games: listing.games,
        removes: Removes::Only(removed),
        undescribed: listing.undescribed,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::io;
    use std::path::{Path, PathBuf};

    use serde_json::{Value, json};

    use super::{
        COVER_HOST, Disk, Folders, RealDisk, discover_epic_games, is_id_part, program_path, scan,
    };
    use crate::discovery::{Removes, ScanOutcome};
    use crate::models::{Game, GameSource};

    /// Where the made-up PC has its games.
    const GAMES: &str = "C:\\Games\\";

    /// A made-up PC below the temp dir: Epic's two folders, and games.
    struct Pc {
        root: PathBuf,
        folders: Folders,
        opened: RefCell<BTreeSet<PathBuf>>,
        /// Every path the disk was asked about, other than Epic's own files.
        asked: RefCell<Vec<PathBuf>>,
        /// Files and folders the disk gives an error for.
        broken: Vec<PathBuf>,
        drive_gone: bool,
    }

    impl Drop for Pc {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.root));
        }
    }

    impl Disk for Pc {
        fn read(&self, file: &Path) -> io::Result<Vec<u8>> {
            self.opened.borrow_mut().insert(file.to_path_buf());
            self.check(file)?;
            RealDisk.read(file)
        }

        fn list(&self, folder: &Path) -> io::Result<Vec<PathBuf>> {
            self.check(folder)?;
            RealDisk.list(folder)
        }

        fn exists(&self, path: &Path) -> io::Result<bool> {
            self.asked.borrow_mut().push(path.to_path_buf());
            self.check(path)?;
            Ok(!self.drive_gone && RealDisk.exists(&self.place(&path.to_string_lossy()))?)
        }

        fn root_answers(&self, root: &Path) -> bool {
            self.asked.borrow_mut().push(root.to_path_buf());
            !self.drive_gone && root == Path::new("C:\\")
        }
    }

    impl Pc {
        fn new(label: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("aigc_epic_{}_{label}", std::process::id()));
            drop(std::fs::remove_dir_all(&root));
            let folders = Folders::below(&root.join("local"), &root.join("shared"));
            for file in [&folders.log, &folders.catalogue] {
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            }
            Self {
                root,
                folders,
                opened: RefCell::default(),
                asked: RefCell::default(),
                broken: Vec::new(),
                drive_gone: false,
            }
        }

        fn check(&self, path: &Path) -> io::Result<()> {
            if self.broken.iter().any(|broken| broken == path) {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            Ok(())
        }

        /// Where `path`, one of the made-up PC's, really is: its paths are
        /// Windows ones on every system.
        fn place(&self, path: &str) -> PathBuf {
            let below = path.strip_prefix(GAMES).unwrap_or("not on this PC");
            let parts = below.split(['/', '\\']);
            parts.fold(self.root.join("games"), |place, part| place.join(part))
        }

        /// A folder for the game `name`; with its program when `installed`.
        fn folder(&self, name: &str, installed: bool) -> String {
            let folder = format!("{GAMES}{name}");
            if installed {
                let dir = self.place(&folder);
                std::fs::create_dir_all(dir.join("Bin")).unwrap();
                std::fs::write(dir.join("Bin").join("Play.exe"), "").unwrap();
            }
            folder
        }

        /// The log: a header that counts `rows`, then the rows.
        fn log(&self, rows: &[Value]) {
            let header =
                json!({ "version": 1, "writtenAt": "2026-01-01T00:00:00Z", "entries": rows.len() });
            let lines: Vec<String> = std::iter::once(&header)
                .chain(rows)
                .map(|row| format!("{row}\n"))
                .collect();
            self.raw_log(&lines.concat());
        }

        fn raw_log(&self, text: &str) {
            std::fs::write(&self.folders.log, text).unwrap();
        }

        fn catalogue(&self, items: &Value) {
            let file = json!({ "schemaVersion": 1, "locale": "en-US", "items": items });
            std::fs::write(&self.folders.catalogue, file.to_string()).unwrap();
        }

        fn manifests(&self, manifests: &[Value]) {
            std::fs::create_dir_all(&self.folders.manifests).unwrap();
            for (n, manifest) in manifests.iter().enumerate() {
                let file = self.folders.manifests.join(format!("{n}.item"));
                std::fs::write(file, manifest.to_string()).unwrap();
            }
        }

        /// A row of the log for the installed game `item`.
        fn row(&self, item: &str) -> Value {
            json!({
                "installationId": format!("inst-{item}"),
                "complete": true,
                "dir": self.folder(item, true),
                "platform": "Windows",
                "namespace": format!("ns-{item}"),
                "itemId": item,
                "artifactId": format!("App-{item}"),
                "version": "1.0",
                "tags": [""],
                "launchCommand": "",
                "launchExecutable": "Bin/Play.exe",
                "writtenAt": "2026-01-01T00:00:00Z",
            })
        }

        /// The older manifest for the installed game `item`.
        fn manifest(&self, item: &str) -> Value {
            json!({
                "FormatVersion": 0,
                "bIsIncompleteInstall": false,
                "LaunchCommand": "",
                "LaunchExecutable": "Bin/Play.exe",
                "DisplayName": format!("Old {item}"),
                "InstallLocation": self.folder(item, true),
                "CatalogNamespace": format!("ns-{item}"),
                "CatalogItemId": item,
                "AppName": format!("App-{item}"),
                "MainGameAppName": format!("App-{item}"),
            })
        }

        fn scan(&self, stored: &[Game]) -> ScanOutcome {
            scan(self, &self.folders, stored)
        }

        /// The library with the game `item` in it, installed below `games`.
        fn stored(&self, item: &str) -> Vec<Game> {
            vec![Game {
                id: format!("epic_{item}"),
                source: GameSource::Epic,
                install_dir: Some(self.folder(item, false)),
                play_time_minutes: 300,
                ..Game::default()
            }]
        }
    }

    /// `value` with each of `changes` set.
    fn with(mut value: Value, changes: &[(&str, Value)]) -> Value {
        for (key, change) in changes {
            value[*key] = change.clone();
        }
        value
    }

    /// A catalogue entry as Epic writes it.
    fn described(title: &str, categories: &[&str]) -> Value {
        let categories: Vec<Value> = categories.iter().map(|c| json!({ "path": c })).collect();
        json!({
            "cachedAt": "2026-01-01T00:00:00Z",
            "expiresAt": "2026-01-01T00:10:00Z",
            "item": {
                "title": title,
                "categories": categories,
                "keyImages": [],
                "releaseInfo": [],
                "mainGameItem": null,
            },
        })
    }

    fn removal(item: &str) -> Value {
        json!({ "installationId": format!("inst-{item}"), "deleted": true })
    }

    fn ids(outcome: &ScanOutcome) -> Vec<&str> {
        outcome.games.iter().map(|g| g.id.as_str()).collect()
    }

    /// Whether the one game of `stored` is still in the library after `outcome`.
    fn stays(outcome: &ScanOutcome, stored: &[Game]) -> bool {
        ids(outcome).contains(&stored[0].id.as_str()) || !outcome.takes_out(&stored[0])
    }

    const GAME: &[&str] = &["public", "games", "applications"];

    /// The catalogue of `only_games`, for both formats.
    fn mixed_catalogue() -> Value {
        let mut edition = described("Edition", GAME);
        edition["item"]["mainGameItem"] = json!({ "id": "game" });
        json!({
            "game": described("Game", GAME),
            "edition": edition,
            "extra": described("Extra", &["public", "games", "addons"]),
            "more": described("More", &["public", "games", "dlc"]),
            "parented": described("Parented", GAME),
            "plugin": described("Plugin", &["plugins"]),
            "engine": described("Engine", &["public", "games", "engines"]),
            "kit": described("Kit", &["public", "games"]),
            "tool": described("Tool", &["public", "applications"]),
            "bare": described("Bare", GAME),
        })
    }

    #[test]
    fn only_games_of_the_log_are_listed() {
        let pc = Pc::new("only_games_log");
        pc.catalogue(&mixed_catalogue());
        let ue = ("namespace", json!("ue"));
        pc.log(&[
            pc.row("game"),
            pc.row("edition"),
            pc.row("extra"),
            pc.row("more"),
            with(
                pc.row("parented"),
                &[("parentInstallationId", json!("inst-game"))],
            ),
            with(pc.row("plugin"), std::slice::from_ref(&ue)),
            with(pc.row("engine"), &[ue]),
            with(
                pc.row("kit"),
                &[("launchCommand", json!("\"Foo/Foo.UProject\" -x"))],
            ),
            pc.row("tool"),
            with(pc.row("bare"), &[("launchExecutable", json!(""))]),
            pc.row("unknown"),
            pc.row("gone"),
            removal("gone"),
        ]);
        let mut found = pc.scan(&[]);
        found.games.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(ids(&found), ["epic_edition", "epic_game", "epic_unknown"]);
    }

    #[test]
    fn only_games_of_the_older_manifests_are_listed() {
        let pc = Pc::new("only_games_manifests");
        pc.catalogue(&mixed_catalogue());
        let ue = ("CatalogNamespace", json!("ue"));
        pc.manifests(&[
            pc.manifest("game"),
            pc.manifest("edition"),
            pc.manifest("extra"),
            with(
                pc.manifest("parented"),
                &[("MainGameAppName", json!("App-game"))],
            ),
            with(pc.manifest("plugin"), std::slice::from_ref(&ue)),
            with(pc.manifest("engine"), &[ue]),
            with(
                pc.manifest("kit"),
                &[("LaunchCommand", json!("Foo.uproject"))],
            ),
            pc.manifest("tool"),
            with(pc.manifest("bare"), &[("LaunchExecutable", json!(""))]),
            with(pc.manifest("unknown"), &[("MainGameAppName", json!(""))]),
        ]);
        assert_eq!(
            ids(&pc.scan(&[])),
            ["epic_game", "epic_edition", "epic_unknown"]
        );
    }

    /// The reasons reach the log as counts.
    #[test]
    fn only_games_leave_a_count_of_the_rest() {
        let mut listing = super::Listing::default();
        listing.skipped.insert("tool", 2);
        listing.skipped.insert("add-on", 1);
        assert_eq!(listing.skipped_text(), "add-on 1, tool 2");
    }

    #[test]
    fn last_row_of_an_installation_counts() {
        let pc = Pc::new("last_row");
        let install = pc.row("a");
        let update = with(install.clone(), &[("complete", json!(false))]);
        let gone = removal("a");
        let moved = with(install.clone(), &[("dir", json!(pc.folder("moved", true)))]);
        let stored = pc.stored("a");
        for (label, rows, listed_at) in [
            ("installed", vec![&install], Some("a")),
            ("updating", vec![&install, &update], Some("a")),
            ("removed", vec![&install, &update, &gone], None),
            (
                "installed again",
                vec![&install, &gone, &moved],
                Some("moved"),
            ),
        ] {
            pc.log(&rows.into_iter().cloned().collect::<Vec<_>>());
            let found = pc.scan(&stored);
            let dirs: Vec<_> = found.games.iter().map(|g| g.install_dir.clone()).collect();
            let expected: Vec<_> = listed_at
                .map(|name| Some(pc.folder(name, false)))
                .into_iter()
                .collect();
            assert_eq!(dirs, expected, "{label}");
            assert_eq!(stays(&found, &stored), listed_at.is_some(), "{label}");
        }
    }

    /// Of two installations of one item, the one that is there is the game.
    #[test]
    fn last_row_of_two_installations_gives_one_game() {
        let pc = Pc::new("two_installations");
        let first = with(pc.row("a"), &[("dir", json!(pc.folder("lost", false)))]);
        let second = with(pc.row("a"), &[("installationId", json!("other"))]);
        for rows in [
            [first.clone(), second.clone()],
            [
                with(first, &[("installationId", json!("other"))]),
                with(second, &[("installationId", json!("inst-a"))]),
            ],
        ] {
            pc.log(&rows);
            let found = pc.scan(&[]);
            let dirs: Vec<_> = found.games.iter().map(|g| g.install_dir.clone()).collect();
            assert_eq!(dirs, [Some(pc.folder("a", false))]);
        }
        // One of them removed: the item is still installed.
        pc.log(&[
            pc.row("a"),
            with(pc.row("a"), &[("installationId", json!("other"))]),
            removal("a"),
        ]);
        let stored = pc.stored("a");
        let found = pc.scan(&stored);
        assert_eq!(ids(&found), ["epic_a"]);
        assert!(!found.takes_out(&stored[0]));
    }

    /// A download that has not put its program down yet is not a game to
    /// start; the same row of a game in the library is an update.
    #[test]
    fn last_row_of_a_first_installation_waits_for_the_program() {
        let pc = Pc::new("first_installation");
        let dir = ("dir", json!(pc.folder("coming", false)));
        pc.log(&[with(
            pc.row("a"),
            &[("complete", json!(false)), dir.clone()],
        )]);
        let found = pc.scan(&[]);
        assert!(found.games.is_empty(), "there is no program yet");
        assert_eq!(ids(&pc.scan(&pc.stored("a"))), ["epic_a"]);

        pc.log(&[with(pc.row("a"), &[dir])]);
        assert_eq!(ids(&pc.scan(&[])), ["epic_a"], "a finished one is listed");
    }

    /// One game, one id, whichever format it is read from, also when the two
    /// call its build differently; the newer format wins.
    #[test]
    fn both_formats_give_one_game_and_one_id() {
        let pc = Pc::new("both_formats");
        let old = with(pc.manifest("a"), &[("AppName", json!("OldBuild"))]);
        let old = with(old, &[("MainGameAppName", json!("OldBuild"))]);
        pc.manifests(&[old]);
        let from_manifest = pc.scan(&[]);
        assert_eq!(ids(&from_manifest), ["epic_a"]);
        assert_eq!(
            from_manifest.games[0].source_id.as_deref(),
            Some("ns-a:a:OldBuild")
        );
        assert_eq!(from_manifest.games[0].name, "Old a");

        pc.log(&[pc.row("a")]);
        let from_both = pc.scan(&[]);
        assert_eq!(ids(&from_both), ["epic_a"]);
        assert_eq!(
            from_both.games[0].source_id.as_deref(),
            Some("ns-a:a:App-a")
        );
    }

    /// Other accounts of the PC may be able to write the older manifests, the
    /// log lies with the user's own files: a game says which of them names it.
    #[test]
    fn both_formats_say_who_vouches_for_the_game() {
        let pc = Pc::new("both_formats_source");
        pc.manifests(&[pc.manifest("a"), pc.manifest("b")]);
        let sources = |stored: &[Game]| -> Vec<(String, bool)> {
            let games = pc.scan(stored).games.into_iter();
            games.map(|g| (g.id, g.from_shared_file)).collect()
        };
        let [a, b] = ["epic_a", "epic_b"].map(str::to_owned);
        assert_eq!(sources(&[]), [(a.clone(), true), (b.clone(), true)]);

        pc.log(&[pc.row("a")]);
        assert_eq!(sources(&pc.stored("a")), [(a, false), (b, true)]);
    }

    /// An old manifest left behind never overrules the log: not on where the
    /// game is, and not on whether it is listed.
    #[test]
    fn both_formats_leave_the_last_word_to_the_log() {
        let pc = Pc::new("both_formats_log");
        let lost = pc.folder("lost", false);
        pc.manifests(&[pc.manifest("a")]);
        pc.log(&[with(pc.row("a"), &[("dir", json!(lost))])]);
        let found = pc.scan(&[]);
        assert_eq!(found.games.len(), 1);
        assert_eq!(found.games[0].install_dir.as_ref(), Some(&lost));

        pc.log(&[pc.row("a"), removal("a")]);
        assert_eq!(ids(&pc.scan(&[])), [""; 0], "it was uninstalled");
    }

    /// The log says a game was removed and an older manifest still names it:
    /// only a folder that is certainly gone settles that. One that cannot be
    /// read may name another folder, so then nothing does.
    #[test]
    fn both_formats_in_dispute_leave_it_to_the_folder() {
        for (label, manifest, kept) in [("named", None, false), ("torn", Some(json!("torn")), true)]
        {
            let mut pc = Pc::new(&format!("both_formats_dispute_{label}"));
            pc.log(&[pc.row("a"), removal("a")]);
            pc.manifests(&[manifest.unwrap_or_else(|| pc.manifest("a"))]);
            let stored = pc.stored("a");
            let dir = pc.folder("a", true);
            assert!(stays(&pc.scan(&stored), &stored), "{label}: folder there");

            std::fs::remove_dir_all(pc.place(&dir)).unwrap();
            pc.drive_gone = true;
            assert!(stays(&pc.scan(&stored), &stored), "{label}: drive away");
            pc.drive_gone = false;
            assert_eq!(stays(&pc.scan(&stored), &stored), kept, "{label}: all gone");
        }
    }

    /// The older manifest may know where a removed game was moved to: it goes
    /// only when every folder it was ever said to be in is certainly gone.
    #[test]
    fn both_formats_in_dispute_ask_about_both_folders() {
        let pc = Pc::new("both_formats_moved");
        pc.log(&[pc.row("a"), removal("a")]);
        let stored = pc.stored("a");
        std::fs::remove_dir_all(pc.place(&pc.folder("a", false))).unwrap();
        let there = pc.folder("moved", true);
        let gone = pc.folder("lost", false);
        for (label, folders, kept) in [
            ("moved", vec![there.as_str()], true),
            ("gone from both", vec![&gone], false),
            ("one of two there", vec![&gone, &there], true),
            ("on a server", vec![r"\\host\share\a"], true),
            ("on a drive that is away", vec![r"D:\Games\a"], true),
            ("no folder", vec![""], true),
        ] {
            let manifests: Vec<Value> = folders
                .iter()
                .map(|dir| with(pc.manifest("a"), &[("InstallLocation", json!(dir))]))
                .collect();
            // Writing a manifest puts the game's own folder there.
            std::fs::remove_dir_all(pc.place(&pc.folder("a", false))).unwrap();
            drop(std::fs::remove_dir_all(&pc.folders.manifests));
            pc.manifests(&manifests);
            assert_eq!(stays(&pc.scan(&stored), &stored), kept, "{label}");
        }
        let asked = pc.asked.borrow();
        assert!(!asked.iter().any(|path| path.starts_with(r"\\host")));
    }

    /// Everything read, nothing names the game, its folder is gone: it goes.
    /// Each case then breaks one of these, and the game stays.
    #[test]
    fn partial_knowledge_never_removes_a_game() {
        type Change = fn(&mut Pc, &dyn Fn(u64) -> String);
        let header =
            |entries: u64| json!({ "version": 1, "writtenAt": "", "entries": entries }).to_string();
        let cases: [(&str, bool, Change); 16] = [
            ("nothing names it", false, |_, _| {}),
            ("other manifests are read", false, |pc, _| {
                pc.manifests(&[pc.manifest("other")]);
            }),
            ("no log", true, |pc, _| {
                std::fs::remove_file(&pc.folders.log).unwrap();
            }),
            ("no log, empty manifest folder", true, |pc, _| {
                std::fs::remove_file(&pc.folders.log).unwrap();
                pc.manifests(&[]);
            }),
            ("empty log", true, |pc, _| pc.raw_log("")),
            ("header-only log", true, |pc, header| {
                pc.raw_log(&header(0));
            }),
            ("fewer rows than entries", true, |pc, header| {
                pc.raw_log(&format!("{}\n{}\n", header(2), pc.row("b")));
            }),
            ("no count of entries", true, |pc, _| {
                pc.raw_log(&format!("{{\"version\":1}}\n{}\n", pc.row("b")));
            }),
            ("unknown version", true, |pc, header| {
                let header = header(1).replace("\"version\":1", "\"version\":2");
                pc.raw_log(&format!("{header}\n{}\n", pc.row("b")));
            }),
            ("torn row", true, |pc, header| {
                pc.raw_log(&format!("{}\n{}\n{{\"inst", header(1), pc.row("b")));
            }),
            ("row without an item", true, |pc, _| {
                pc.log(&[pc.row("b"), json!({ "installationId": "x" })]);
            }),
            ("log that cannot be opened", true, |pc, _| {
                pc.broken.push(pc.folders.log.clone());
            }),
            ("manifests that cannot be listed", true, |pc, _| {
                pc.broken.push(pc.folders.manifests.clone());
            }),
            ("torn manifest", true, |pc, _| {
                pc.manifests(&[json!("torn")]);
            }),
            ("drive away", true, |pc, _| pc.drive_gone = true),
            ("folder check fails", true, |pc, _| {
                pc.broken.push(PathBuf::from(pc.folder("a", false)));
            }),
        ];
        for (n, (label, kept, change)) in cases.into_iter().enumerate() {
            let mut pc = Pc::new(&format!("partial_{n}"));
            pc.log(&[pc.row("b")]);
            change(&mut pc, &header);
            let stored = pc.stored("a");
            assert_eq!(stays(&pc.scan(&stored), &stored), kept, "{label}");
        }
    }

    /// The folder is what tells an uninstalled game from one Epic forgot.
    #[test]
    fn partial_no_row_but_a_folder_keeps_the_game() {
        let pc = Pc::new("partial_folder");
        pc.log(&[pc.row("b")]);
        let mut stored = pc.stored("a");
        assert!(!stays(&pc.scan(&stored), &stored));
        pc.folder("a", true);
        assert!(stays(&pc.scan(&stored), &stored), "its folder is there");
        for dir in [None, Some(String::new()), Some("games".to_owned())] {
            stored[0].install_dir = dir;
            assert!(stays(&pc.scan(&stored), &stored), "no folder to check");
        }
    }

    /// A live row or manifest keeps its game whatever became of the folder,
    /// the program or the drive, and also when it no longer passes for a game.
    #[test]
    fn partial_a_live_row_keeps_the_game() {
        let mut pc = Pc::new("partial_live");
        let stored = pc.stored("a");
        let lost = pc.folder("a", false);
        let row = with(pc.row("a"), &[("dir", json!(lost))]);
        std::fs::remove_dir_all(pc.place(&lost)).unwrap();
        for (label, row) in [
            ("as it was", row.clone()),
            ("updating", with(row.clone(), &[("complete", json!(false))])),
            ("no program", with(row, &[("launchExecutable", json!(""))])),
        ] {
            pc.log(&[row]);
            assert!(stays(&pc.scan(&stored), &stored), "{label}");
        }
        pc.drive_gone = true;
        assert!(stays(&pc.scan(&stored), &stored), "drive away");
        pc.drive_gone = false;

        pc.log(&[pc.row("b")]);
        pc.manifests(&[with(pc.manifest("a"), &[("LaunchExecutable", json!(""))])]);
        std::fs::remove_dir_all(pc.place(&lost)).unwrap();
        assert!(stays(&pc.scan(&stored), &stored), "an older manifest");
    }

    /// A removal is only believed in a log that was read whole.
    #[test]
    fn partial_a_removal_in_a_damaged_log_waits() {
        let pc = Pc::new("partial_removal");
        let stored = pc.stored("a");
        pc.log(&[pc.row("a"), removal("a")]);
        assert!(!stays(&pc.scan(&stored), &stored), "it was uninstalled");
        let whole = std::fs::read_to_string(&pc.folders.log).unwrap();
        pc.raw_log(&format!("{whole}{{\"installationId\":\"inst"));
        assert!(stays(&pc.scan(&stored), &stored), "a torn row follows");
    }

    /// Each way out of the library, open while every older manifest is read
    /// and shut by one that is not: it may say where the game was moved to.
    #[test]
    fn partial_an_unread_manifest_shuts_every_way_out() {
        type Change = fn(&mut Pc);
        let ways: [(&str, bool, bool, bool); 4] = [
            // (way, the log has its removal, a manifest names it, folder there)
            ("removed, folder gone", true, false, false),
            ("removed, folder there", true, false, true),
            ("removed, named, folder gone", true, true, false),
            ("named nowhere, folder gone", false, false, false),
        ];
        let faults: [(&str, Option<Change>); 4] = [
            ("all read", None),
            (
                "torn",
                Some(|pc| {
                    std::fs::write(pc.folders.manifests.join("9.item"), "{\"Cat").unwrap();
                }),
            ),
            (
                "cannot be opened",
                Some(|pc| pc.broken.push(pc.folders.manifests.join("0.item"))),
            ),
            (
                "cannot be listed",
                Some(|pc| pc.broken.push(pc.folders.manifests.clone())),
            ),
        ];
        let mut wrong = Vec::new();
        for (w, (way, is_removed, is_named, is_there)) in ways.into_iter().enumerate() {
            for (f, (fault, change)) in faults.into_iter().enumerate() {
                let mut pc = Pc::new(&format!("partial_ways_{w}_{f}"));
                let mut rows = vec![pc.row("b")];
                if is_removed {
                    rows.extend([pc.row("a"), removal("a")]);
                }
                pc.log(&rows);
                let mut manifests = vec![pc.manifest("other")];
                if is_named {
                    manifests.push(pc.manifest("a"));
                }
                pc.manifests(&manifests);
                let stored = pc.stored("a");
                let dir = pc.place(&pc.folder("a", true));
                if !is_there {
                    std::fs::remove_dir_all(dir).unwrap();
                }
                if let Some(change) = change {
                    change(&mut pc);
                }
                if stays(&pc.scan(&stored), &stored) != change.is_some() {
                    wrong.push(format!("{way}; manifests: {fault}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Only stored games of Epic's own are ever taken out.
    #[test]
    fn partial_other_sources_are_not_touched() {
        let pc = Pc::new("partial_sources");
        pc.log(&[pc.row("a"), removal("a")]);
        let mut stored = pc.stored("a");
        stored.extend(pc.stored("a"));
        stored[1].source = GameSource::Manual;
        stored.extend(pc.stored("a"));
        stored[2].id = "a".to_owned();
        let found = pc.scan(&stored);
        let Removes::Only(removed) = &found.removes else {
            panic!("an Epic scan never speaks for what it does not list");
        };
        assert_eq!(removed.iter().collect::<Vec<_>>(), ["epic_a"]);
        assert!(!found.takes_out(&stored[1]));
    }

    #[test]
    fn sign_in_files_are_never_opened() {
        let pc = Pc::new("sign_in_files");
        pc.log(&[pc.row("a")]);
        pc.catalogue(&json!({ "a": described("A", GAME) }));
        pc.manifests(&[pc.manifest("b")]);
        let data = pc.folders.log.parent().unwrap();
        let cache = pc.folders.catalogue.parent().unwrap();
        for file in [
            data.join("auth").join("session.json"),
            data.join("api.json"),
            data.join("device.json"),
            cache.join("account").join("me.json"),
            pc.folders.manifests.join("notes.txt"),
            pc.folders.manifests.join("Pending").join("c.item"),
        ] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "{}").unwrap();
        }

        assert_eq!(ids(&pc.scan(&[])), ["epic_a", "epic_b"]);
        let expected = BTreeSet::from([
            pc.folders.log.clone(),
            pc.folders.catalogue.clone(),
            pc.folders.manifests.join("0.item"),
        ]);
        assert_eq!(*pc.opened.borrow(), expected);
    }

    #[test]
    fn ids_that_need_escaping_give_no_game() {
        let long = "a".repeat(100);
        for good in ["a", "A-b_c.9", "a..b", long.as_str()] {
            assert!(is_id_part(good), "{good}");
        }
        let too_long = "a".repeat(101);
        let bad = [
            "", "a\"", "a b", " a", "a%", "a/b", "a\\b", "a:b", "a?b", "..", ".", "\u{e4}",
            &too_long,
        ];
        let pc = Pc::new("ids");
        for id in bad {
            assert!(!is_id_part(id), "{id}");
            for key in ["itemId", "namespace", "artifactId"] {
                pc.log(&[with(pc.row("a"), &[(key, json!(id))])]);
                assert!(ids(&pc.scan(&[])).is_empty(), "{key} {id}");
            }
            for key in ["CatalogItemId", "CatalogNamespace", "AppName"] {
                let manifest = with(pc.manifest("a"), &[("MainGameAppName", json!(id))]);
                pc.log(&[]);
                pc.manifests(&[with(manifest, &[(key, json!(id))])]);
                assert!(ids(&pc.scan(&[])).is_empty(), "{key} {id}");
            }
            std::fs::remove_dir_all(&pc.folders.manifests).unwrap();
        }
    }

    /// The link names the build the way the catalogue does.
    #[test]
    fn ids_of_the_build_come_from_the_catalogue_when_it_differs() {
        let release = |app: &str, platform: &str| json!({ "appId": app, "platform": [platform] });
        let pc = Pc::new("ids_build");
        pc.log(&[pc.row("a")]);
        for (label, releases, app) in [
            ("none listed", vec![], "App-a"),
            (
                "listed second",
                vec![release("Other", "Windows"), release("App-a", "Windows")],
                "App-a",
            ),
            (
                "another one",
                vec![
                    release("App-a", "Mac"),
                    release("", "Windows"),
                    release("First", "Windows"),
                    release("Second", "Windows"),
                ],
                "First",
            ),
        ] {
            let mut item = described("A", GAME);
            item["item"]["releaseInfo"] = json!(releases);
            pc.catalogue(&json!({ "a": item }));
            let found = pc.scan(&[]);
            let expected = format!("ns-a:a:{app}");
            assert_eq!(
                found.games[0].source_id.as_deref(),
                Some(expected.as_str()),
                "{label}"
            );
        }
    }

    #[test]
    fn cover_comes_from_one_host() {
        let page = include_str!("../../tauri.conf.json");
        let host = COVER_HOST.trim_end_matches('/');
        assert!(page.contains(host), "the page may not load {host}");
        let image = |kind: &str, url: &str| json!({ "type": kind, "url": url });
        let tall = "DieselGameBoxTall";
        let pc = Pc::new("cover");
        pc.log(&[pc.row("a")]);
        for (label, images, expected) in [
            ("no picture", vec![], None),
            (
                "tall one",
                vec![
                    image("DieselGameBox", "https://cdn1.epicgames.com/wide.jpg"),
                    image(tall, "https://cdn1.epicgames.com/a/tall.jpg"),
                ],
                Some("https://cdn1.epicgames.com/a/tall.jpg?w=600&h=800&resize=1"),
            ),
            (
                "address with a query",
                vec![image(tall, "https://cdn1.epicgames.com/tall.jpg?v=2")],
                Some("https://cdn1.epicgames.com/tall.jpg?v=2&w=600&h=800&resize=1"),
            ),
            (
                "no https",
                vec![image(tall, "http://cdn1.epicgames.com/tall.jpg")],
                None,
            ),
            (
                "other hosts",
                vec![
                    image(tall, "https://example.com/tall.jpg"),
                    image(tall, "https://cdn1.epicgames.com.example.com/tall.jpg"),
                    image(tall, "https://cdn1.epicgames.com@example.com/tall.jpg"),
                ],
                None,
            ),
        ] {
            let mut item = described("A", GAME);
            item["item"]["keyImages"] = json!(images);
            pc.catalogue(&json!({ "a": item }));
            let found = pc.scan(&[]);
            assert_eq!(
                found.games[0].cover_art_path.as_deref(),
                expected,
                "{label}"
            );
        }
    }

    /// Without a title the game is called by the older manifest's name, else
    /// by its folder, and the merge is told that the name is a guess.
    #[test]
    fn a_game_the_catalogue_cannot_name_is_marked() {
        let pc = Pc::new("names");
        let blank = with(pc.manifest("c"), &[("DisplayName", json!("  "))]);
        pc.log(&[pc.row("a")]);
        pc.manifests(&[pc.manifest("b"), blank]);
        let guessed = [("a", "a"), ("b", "Old b"), ("c", "c")];
        let titled = [("a", "Title"), ("b", "Old b"), ("c", "c")];
        let known = json!({ "a": described(" Title ", GAME), "b": described(" ", GAME) });
        let file = |version: u64| json!({ "schemaVersion": version, "items": known }).to_string();
        for (label, text, names) in [
            ("no catalogue", None, guessed),
            ("a torn one", Some("{\"schema".to_owned()), guessed),
            (
                "no items",
                Some(json!({ "schemaVersion": 1 }).to_string()),
                guessed,
            ),
            ("an unknown version", Some(file(2)), guessed),
            ("a good one", Some(file(1)), titled),
        ] {
            if let Some(text) = text {
                std::fs::write(&pc.folders.catalogue, text).unwrap();
            }
            let found = pc.scan(&[]);
            let listed: Vec<(&str, &str)> = found
                .games
                .iter()
                .map(|g| (g.source_id.as_deref().unwrap(), g.name.as_str()))
                .map(|(source_id, name)| (source_id.split(':').nth(1).unwrap(), name))
                .collect();
            assert_eq!(listed, names, "{label}");
            let marked: Vec<&str> = found.undescribed.iter().map(String::as_str).collect();
            let expected: &[&str] = if names == titled {
                &["epic_b", "epic_c"]
            } else {
                &["epic_a", "epic_b", "epic_c"]
            };
            assert_eq!(marked, expected, "{label}");
        }
        let mut pc = pc;
        pc.broken.push(pc.folders.catalogue.clone());
        assert_eq!(pc.scan(&[]).games[0].name, "a", "one that cannot be opened");
    }

    /// The program lies below the game's folder, or there is none.
    #[test]
    fn a_program_outside_the_folder_is_not_followed() {
        let expected = Path::new("C:\\Games").join("Bin").join("Play.EXE");
        for listed in ["Bin/Play.EXE", "Bin\\Play.EXE", "./Bin//Play.EXE"] {
            assert_eq!(program_path("C:\\Games", listed), Some(expected.clone()));
        }
        for listed in [
            "",
            "Play",
            "Play.bat",
            ".exe",
            "/Play.exe",
            "\\\\host\\Play.exe",
            "C:\\Play.exe",
            "C:Play.exe",
            "../Play.exe",
            "Bin\\..\\..\\Play.exe",
        ] {
            assert_eq!(program_path("C:\\Games", listed), None, "{listed}");
        }
        assert_eq!(program_path("", "Play.exe"), None);
    }

    /// The real disk: a found game carries its listed program, and a PC
    /// without Epic has no games and loses none.
    #[test]
    fn the_real_disk_is_read_the_same_way() {
        let pc = Pc::new("real_disk");
        let mut stored = pc.stored("a");
        let found = discover_epic_games(&pc.folders, &stored);
        assert!(found.games.is_empty(), "nothing is installed");
        assert!(stays(&found, &stored));

        // A folder without a drive letter, as on Linux, is no place for a game.
        let b = pc.row("b");
        let program = pc.place(&pc.folder("b", true)).join("Bin").join("Play.exe");
        assert_eq!(RealDisk.exists(&program).ok(), Some(true));
        let missing = pc.root.join("missing");
        assert_eq!(RealDisk.exists(&missing).ok(), Some(false));
        assert!(RealDisk.root_answers(&pc.root) && !RealDisk.root_answers(&missing));
        let dir = pc.place(&pc.folder("b", false)).display().to_string();
        pc.log(&[with(b, &[("dir", json!(dir))])]);
        stored[0].install_dir = Some(missing.display().to_string());
        let found = discover_epic_games(&pc.folders, &stored);
        assert_eq!(stays(&found, &stored), !cfg!(windows));
        let listed: Vec<_> = found
            .games
            .iter()
            .map(|g| (g.exe_name.as_str(), g.exe_path.as_ref().map(PathBuf::from)))
            .collect();
        let expected = [("Play.exe", Some(program))];
        assert_eq!(listed, expected.get(..usize::from(cfg!(windows))).unwrap());
    }

    /// Only asking whether a folder on a server exists makes Windows sign in
    /// there, and other accounts of the PC may be able to write the manifests.
    #[test]
    fn a_folder_off_this_pc_is_never_asked_about() {
        for dir in [
            r"\\host\share\game",
            "//host/share/game",
            r"\\?\C:\Games\a",
            r"\\?\UNC\host\share\game",
            r"\\.\C:\Games\a",
            r"\Games\a",
            r"Games\a",
            "C:",
            "C:Games",
            r"C:\Games\..\a",
            "C:/Games/..",
            r"1:\Games",
            "",
        ] {
            let pc = Pc::new("off_this_pc");
            let mut stored = pc.stored("gone");
            stored[0].install_dir = Some(dir.to_owned());
            pc.log(&[with(pc.row("a"), &[("dir", json!(dir))])]);
            pc.manifests(&[with(pc.manifest("b"), &[("InstallLocation", json!(dir))])]);

            let found = pc.scan(&stored);
            assert_eq!(*pc.asked.borrow(), [""; 0].map(PathBuf::from), "{dir}");
            assert_eq!(ids(&found), [""; 0], "{dir}");
            assert!(stays(&found, &stored), "{dir}: nobody looked");
        }
        for dir in [r"C:\Games", "d:/Games/a..b"] {
            assert!(program_path(dir, "Play.exe").is_some(), "{dir}");
        }
    }
}
