use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::placement::OverlayPlacement;
use crate::region::TranslateRegion;

/// Fields a newer build wrote that this one does not know, kept as read so the
/// next save writes them back: going back to an older release must not erase
/// what a newer one stored.
pub(crate) type UnknownFields = serde_json::Map<String, serde_json::Value>;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
// Read and written as a string so an unrecognised source (a state file written
// by a newer build, then opened by an older one) neither fails the whole file
// nor is lost: it is kept as `Other`, which this build treats like `Manual`,
// and written back as stored.
#[serde(from = "String", into = "String")]
pub(crate) enum GameSource {
    Steam,
    Epic,
    Gog,
    #[default]
    Manual,
    Other(String),
}

impl From<String> for GameSource {
    fn from(value: String) -> Self {
        match value.as_str() {
            "steam" => Self::Steam,
            "epic" => Self::Epic,
            "gog" => Self::Gog,
            "manual" => Self::Manual,
            other => {
                tracing::warn!("Unknown game source {other:?}, treating as manual");
                Self::Other(value)
            }
        }
    }
}

impl From<GameSource> for String {
    fn from(source: GameSource) -> Self {
        match source {
            GameSource::Steam => "steam".to_owned(),
            GameSource::Epic => "epic".to_owned(),
            GameSource::Gog => "gog".to_owned(),
            GameSource::Manual => "manual".to_owned(),
            GameSource::Other(stored) => stored,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Game {
    pub id: String,
    pub name: String,
    pub source: GameSource,
    pub source_id: Option<String>,
    pub exe_name: String,
    pub exe_path: Option<String>,
    pub install_dir: Option<String>,
    pub cover_art_path: Option<String>,
    pub last_played: Option<String>,
    pub play_time_minutes: u64,
    /// Only a file that other accounts of the PC may be able to write names
    /// this installation, so the overlay links its programs only when the user
    /// does. Set anew by every scan that lists the game.
    pub from_shared_file: bool,
    #[serde(flatten)]
    pub unknown: UnknownFields,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is a separate user setting, stored under its own key in the state file"
)]
pub(crate) struct LauncherSettings {
    pub scan_on_startup: bool,
    pub minimize_to_tray: bool,
    pub launch_on_startup: bool,
    /// Overlay AI provider selection ("gemini" / "claude" / "openai"); empty
    /// until the user picks one, when the first available provider is shown.
    pub active_provider: String,
    /// Gemini model chosen in Settings; empty = the default model.
    pub gemini_model: String,
    /// Answers start as hints; written only by `set_hints_first`. On by
    /// default, also for a file saved before the field existed.
    pub hints_first: bool,
    /// Questions may search the web; written only by `set_web_search`. Off by
    /// default, also for a file saved before the field existed.
    pub web_search: bool,
    /// Each game's chat is saved on this PC. On by default, also for a file
    /// saved before the field existed; off keeps chats until quit.
    pub save_chats: bool,
    #[serde(flatten)]
    pub unknown: UnknownFields,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            scan_on_startup: true,
            minimize_to_tray: true,
            launch_on_startup: false,
            active_provider: String::new(),
            gemini_model: String::new(),
            hints_first: true,
            web_search: false,
            save_chats: true,
            unknown: UnknownFields::new(),
        }
    }
}

/// Drop individual unreadable game entries rather than failing the whole file.
/// Without this, one bad field value (a hand edit, a type change between
/// versions) costs the user their entire library. A `games` that is not a list
/// (a null, say) loads as an empty one.
fn games_lenient<'de, D>(deserializer: D) -> Result<Vec<Game>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let serde_json::Value::Array(raw) = serde_json::Value::deserialize(deserializer)? else {
        tracing::warn!("Dropping unreadable game list: not a list");
        return Ok(Vec::new());
    };
    let mut games: Vec<Game> = Vec::with_capacity(raw.len());
    for value in raw {
        match serde_json::from_value::<Game>(value) {
            // A second game under one id (an older scan of two libraries) is
            // dropped: launches used the first, and two stop the page's keyed
            // game list from rendering.
            Ok(game) if games.iter().any(|g| g.id == game.id) => {
                tracing::warn!("Dropping a second game with the id {}", game.id);
            }
            Ok(game) => games.push(game),
            Err(e) => tracing::warn!("Dropping unreadable game entry: {e}"),
        }
    }
    Ok(games)
}

/// Load `settings` one value at a time: a value of the wrong type falls back to
/// its default and every readable one is kept, and a `settings` that is not an
/// object (a null, say) loads as the defaults. Failing the parse would send the
/// whole library down the corrupt-file path.
fn settings_lenient<'de, D>(deserializer: D) -> Result<LauncherSettings, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as _;

    let serde_json::Value::Object(raw) = serde_json::Value::deserialize(deserializer)? else {
        tracing::warn!("Dropping unreadable settings: not an object");
        return Ok(LauncherSettings::default());
    };
    let readable: serde_json::Map<String, serde_json::Value> = raw
        .into_iter()
        .filter(|(key, value)| {
            let alone = serde_json::Map::from_iter([(key.clone(), value.clone())]);
            serde_json::from_value::<LauncherSettings>(serde_json::Value::Object(alone))
                .inspect_err(|e| tracing::warn!("Dropping unreadable setting {key}: {e}"))
                .is_ok()
        })
        .collect();
    serde_json::from_value(serde_json::Value::Object(readable)).map_err(D::Error::custom)
}

/// Per-game values the user sets, keyed by a game key. Never sent to the page:
/// each value reaches it only through its own command.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct GamePrefs {
    /// The part of the window a translation keeps. A stored value that is not
    /// a region inside the window fails the whole entry rather than loading
    /// as none, which would send the whole window.
    pub(crate) translate_region: Option<TranslateRegion>,
    #[serde(flatten)]
    pub unknown: UnknownFields,
}

/// Load `game_prefs` one entry at a time, like `games`: an unreadable entry is
/// dropped, and a value that is not an object loads as empty. The warning never
/// names the key, which may hold a local path.
fn game_prefs_lenient<'de, D>(deserializer: D) -> Result<BTreeMap<String, GamePrefs>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let serde_json::Value::Object(raw) = serde_json::Value::deserialize(deserializer)? else {
        tracing::warn!("Dropping unreadable per-game preferences: not an object");
        return Ok(BTreeMap::new());
    };
    Ok(raw
        .into_iter()
        .filter_map(
            |(key, value)| match serde_json::from_value::<GamePrefs>(value) {
                Ok(prefs) => Some((key, prefs)),
                Err(e) => {
                    tracing::warn!("Dropping an unreadable per-game preferences entry: {e}");
                    None
                }
            },
        )
        .collect())
}

/// Load the overlay position leniently: `null` loads as none silently, and any
/// value that is not a readable position loads as none with one warning. A
/// window position is re-derived at the next show, while failing the parse
/// would send the whole library down the corrupt-file path.
fn placement_lenient<'de, D>(deserializer: D) -> Result<Option<OverlayPlacement>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(None);
    }
    Ok(serde_json::from_value::<OverlayPlacement>(value)
        .inspect_err(|e| tracing::warn!("Dropping unreadable overlay position: {e}"))
        .ok())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
// `#[serde(default)]` here as well as on the inner structs: without it, adding
// any new top-level field makes every existing state file fail to parse, which
// resets the library on upgrade.
#[serde(default)]
pub(crate) struct LauncherState {
    #[serde(deserialize_with = "games_lenient")]
    pub games: Vec<Game>,
    #[serde(deserialize_with = "settings_lenient")]
    pub settings: LauncherSettings,
    /// Kept beside the library rather than on `Game`: a scan rebuilds Steam
    /// games and would erase a value stored on one.
    #[serde(deserialize_with = "game_prefs_lenient")]
    pub game_prefs: BTreeMap<String, GamePrefs>,
    /// Where the user last left the overlay panel. Written by the overlay when
    /// the panel is hidden after a move, never by Settings.
    #[serde(deserialize_with = "placement_lenient")]
    pub overlay_placement: Option<OverlayPlacement>,
    #[serde(flatten)]
    pub unknown: UnknownFields,
}

#[cfg(test)]
mod tests {
    use super::LauncherSettings;
    use std::path::Path;

    /// The page's one `LauncherSettings` type carries every field Rust sends,
    /// with the same JSON type, and nothing Rust lacks: Save sends the object
    /// back, and serde would drop an unknown field without a word.
    #[test]
    fn launcher_settings_type_mirrors_rust() {
        let source = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../src/lib/settings.ts"
        ));
        let typescript =
            crate::util::ts_fields(source, concat!("export interface Launcher", "Settings {"));
        let rust =
            crate::util::json_fields(&serde_json::to_value(LauncherSettings::default()).unwrap());
        println!("Rust:       {rust:?}");
        println!("TypeScript: {typescript:?}");
        assert!(
            !rust.is_empty() && !typescript.is_empty(),
            "no LauncherSettings fields found"
        );
        // LauncherSettings has no Option field, so the same list stands for both.
        let mismatches = crate::util::mirror_mismatches(&typescript, &rust, &rust, source);
        // Stricter than the mirror rule: even an optional extra field would be
        // sent back by Save and dropped by serde.
        let extra: Vec<&str> = typescript
            .iter()
            .filter(|(name, _, _)| !rust.iter().any(|(key, _)| key == name))
            .map(|(name, _, _)| name.as_str())
            .collect();
        println!(
            "checked {} of {} fields",
            rust.len().saturating_sub(mismatches.len()),
            rust.len()
        );
        assert!(
            mismatches.is_empty() && extra.is_empty(),
            "{mismatches:#?}; not in Rust: {extra:?}"
        );

        let scan = crate::util::count_in_frontend(&[
            concat!("interface Launcher", "Settings"),
            concat!("type Launcher", "Settings"),
            concat!("'get_", "settings'"),
            concat!("invoke<Launcher", "Settings>('get_settings')"),
        ]);
        println!("{} files scanned", scan.files.len());
        for (needle, hits) in ["interface", "type", "get_settings", "typed get_settings"]
            .iter()
            .zip(&scan.hits)
        {
            println!("{needle}: {} {hits:?}", hits.len());
        }
        let declarations: Vec<&Path> = scan.hits[0]
            .iter()
            .chain(&scan.hits[1])
            .map(|(file, _)| file.as_path())
            .collect();
        assert_eq!(
            declarations,
            [Path::new("src/lib/settings.ts")],
            "LauncherSettings is declared once, in src/lib/settings.ts"
        );
        // A component test names the command to answer it, not to call it.
        let calls: Vec<_> = scan.hits[2]
            .iter()
            .filter(|(file, _)| !file.to_string_lossy().ends_with(".test.ts"))
            .collect();
        assert!(!calls.is_empty(), "no get_settings call found");
        assert_eq!(
            calls.len(),
            scan.hits[3].len(),
            "every get_settings call is typed with LauncherSettings"
        );
    }

    /// A scan rebuilds every Steam `Game` and carries over only its play
    /// record, so a value the user sets on a game would be erased there.
    #[test]
    fn game_holds_no_per_game_value() {
        let value = serde_json::to_value(super::Game::default()).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        println!("Game keys: {keys:?}");
        let mut expected = [
            "id",
            "name",
            "source",
            "source_id",
            "exe_name",
            "exe_path",
            "install_dir",
            "cover_art_path",
            "last_played",
            "play_time_minutes",
            "from_shared_file",
        ];
        expected.sort_unstable();
        assert_eq!(
            keys, expected,
            "a per-game value the user sets belongs in LauncherState.game_prefs, not on Game: a scan rebuilds Steam games"
        );
    }

    #[test]
    fn gemini_model_defaults_and_round_trips() {
        let old: LauncherSettings =
            serde_json::from_str(r#"{"scan_on_startup":false,"active_provider":"claude"}"#)
                .expect("settings saved before the model field load");
        assert_eq!(old.gemini_model, "");
        assert_eq!(old.active_provider, "claude");
        assert!(!old.scan_on_startup);

        let chosen: LauncherSettings =
            serde_json::from_str(r#"{"gemini_model":"gemini-3.8-flash"}"#)
                .expect("settings with a model load");
        assert_eq!(chosen.gemini_model, "gemini-3.8-flash");
        let value = serde_json::to_value(&chosen).expect("settings serialise");
        assert_eq!(value["gemini_model"], "gemini-3.8-flash");
    }

    #[test]
    fn new_install_has_no_saved_provider() {
        assert_eq!(LauncherSettings::default().active_provider, "");
        let without: LauncherSettings = serde_json::from_str(r#"{"scan_on_startup":false}"#)
            .expect("settings without a provider load");
        assert_eq!(without.active_provider, "");
        let saved: LauncherSettings = serde_json::from_str(r#"{"active_provider":"gemini"}"#)
            .expect("settings with a provider load");
        assert_eq!(saved.active_provider, "gemini", "a stored choice is kept");
    }

    #[test]
    fn hints_first_defaults_on_and_round_trips() {
        assert!(
            LauncherSettings::default().hints_first,
            "hints first starts on"
        );
        let upgraded: LauncherSettings = serde_json::from_str(r#"{"scan_on_startup":false}"#)
            .expect("settings saved before the field load");
        println!(
            "a file without the field loads hints_first {}",
            upgraded.hints_first
        );
        assert!(
            upgraded.hints_first,
            "an upgrade starts with hints first on"
        );
        let off = LauncherSettings {
            hints_first: false,
            ..LauncherSettings::default()
        };
        let value = serde_json::to_value(&off).expect("settings serialise");
        assert_eq!(value["hints_first"], false);
        let reloaded: LauncherSettings = serde_json::from_value(value).expect("settings load");
        assert!(!reloaded.hints_first, "off survives a save and a load");
    }

    /// The web search starts off, also for a file saved before the field
    /// existed: nobody's questions go to a search service unasked.
    #[test]
    fn web_search_defaults_off_and_round_trips() {
        assert!(
            !LauncherSettings::default().web_search,
            "the web search starts off"
        );
        let upgraded: LauncherSettings = serde_json::from_str(r#"{"scan_on_startup":false}"#)
            .expect("settings saved before the field load");
        assert!(!upgraded.web_search, "an upgrade starts with search off");
        assert!(!upgraded.scan_on_startup, "the stored settings are kept");
        let on = LauncherSettings {
            web_search: true,
            ..LauncherSettings::default()
        };
        let value = serde_json::to_value(&on).expect("settings serialise");
        assert_eq!(value["web_search"], true);
        let reloaded: LauncherSettings = serde_json::from_value(value).expect("settings load");
        assert!(reloaded.web_search, "on survives a save and a load");
    }

    /// Saving chats starts on, also for a file saved before the field existed,
    /// and an off survives a save and a load.
    #[test]
    fn save_chats_defaults_on() {
        assert!(
            LauncherSettings::default().save_chats,
            "saving chats starts on"
        );
        let upgraded: LauncherSettings = serde_json::from_str(r#"{"scan_on_startup":false}"#)
            .expect("settings saved before the field load");
        println!(
            "a file without the field loads save_chats {}",
            upgraded.save_chats
        );
        assert!(upgraded.save_chats, "an upgrade starts with saving on");
        let off = LauncherSettings {
            save_chats: false,
            ..LauncherSettings::default()
        };
        let value = serde_json::to_value(&off).expect("settings serialise");
        assert_eq!(value["save_chats"], false);
        let reloaded: LauncherSettings = serde_json::from_value(value).expect("settings load");
        assert!(!reloaded.save_chats, "off survives a save and a load");
    }

    /// The overlay shows hints first before it has read the setting; that
    /// first value must be the one a new install stores.
    #[test]
    fn overlay_hints_default_matches_rust() {
        let source = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../src/lib/components/Overlay.svelte"
        ));
        let literal = source
            .split_once("let hintsFirst = $state(")
            .and_then(|(_, rest)| rest.split_once(')'))
            .map(|(value, _)| value);
        let rust = LauncherSettings::default().hints_first.to_string();
        println!("Overlay.svelte: {literal:?}, Rust default: {rust}");
        assert_eq!(
            literal,
            Some(rust.as_str()),
            "the overlay's initial hintsFirst differs from the Rust default"
        );
    }

    /// The search switch is off until the overlay has read the setting: the
    /// first value on screen must be the one a new install stores.
    #[test]
    fn overlay_search_default_matches_rust() {
        let source = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../src/lib/components/Overlay.svelte"
        ));
        let literal = source
            .split_once("let webSearch = $state(")
            .and_then(|(_, rest)| rest.split_once(')'))
            .map(|(value, _)| value);
        let rust = LauncherSettings::default().web_search.to_string();
        assert_eq!(
            literal,
            Some(rust.as_str()),
            "the overlay's initial webSearch differs from the Rust default"
        );
    }
}
