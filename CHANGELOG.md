# Changelog

All notable changes to this project are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## 3.0.0 - 2026-12-24

### Added

- **The download contains the licenses of the parts the program is built from,**
  in `THIRD-PARTY-NOTICES.txt`, and the app's own license in `LICENSE.txt`. Earlier
  downloads lacked these notices.
- **Sage can search the web with Claude and OpenAI.** The **Search** button turns
  it on; it is off until you do. The searches and the pages stand below the answer.
- **Installed Epic games are found, started and timed.** This was tested only with
  made-up games so far.
- **Two more layouts for the launcher,** Cinematic and Cockpit, under
  **Settings > Look**.
- **The panel says that Sage is an AI and can be wrong,** before the first question
  and behind the **AI** sign in its title bar.
- **Settings and the README name Google's rules for a Gemini key:** the age limit,
  what happens to text sent on the free tier, and the rule for Europe. The README
  also says whose rules apply to Claude and Codex.
- **Settings > About names the license** and says that the app is not affiliated
  with the AI providers or the game stores.

### Changed

- **The launcher and the panel have a new look,** with larger text and a color
  taken from the cover of the game. The fonts are part of the app, so it no longer
  loads them from the internet.
- **New app icon.** It is drawn separately for small sizes, so it stays readable in
  the tray.
- **Settings shows "Checking" while it looks for Claude and Codex** instead of
  calling them missing.

### Security

- **Codex no longer searches the web without being asked.** It searched on its own
  although the app said that no provider could. It can also no longer open pictures
  of its own choice, and Claude can no longer use MCP tools.
- **An answer stops with an error if Claude or Codex uses a tool it was not given.**

### Fixed

- **The library no longer fails to load when the window opens too early.** It could
  ask for the games before the launcher was ready and got an error instead.
- **The library is not scanned when the launcher cannot tell whether it may be
  saved.** The scan could show a list without play time.
- **Games whose program ends in `.EXE` in capitals can be launched.**
- **An answer stopped before its first word says "Stopped."** instead of showing an
  empty bubble.
- **A command line tool that is not installed is no longer shown as available** when
  the WSL shell prints text at every prompt.
- **Quitting stops a running translation.**
- **After Ctrl+Shift+T, the Translate button shows that Enter will send.**
- **A long program path no longer runs out of the panel.**
- **The chat comes back when New chat fails** instead of leaving the panel empty.

### Infrastructure

- **CI starts the built program.** On a clean Windows account it opens a stored
  library, a second copy, the panel over another program's window, takes a
  screenshot and quits. No AI provider is asked.

## 2.2.2 - 2026-12-11

### Security

- **`serde_json` is updated to 1.0.157** for published advisories
  (RUSTSEC-2026-0649, RUSTSEC-2026-0650, RUSTSEC-2026-0659).
- **`serde` and `pin-project-lite` move off releases their authors withdrew.**
- **The build tools' `cross-spawn` and `minimatch` are updated** for published
  advisories. They are used only to check the code and are not part of the
  launcher.

### Changed

- **The launcher runs on Tauri 2.13**, with its JavaScript API and its runtime
  on the same minor version.

### Infrastructure

- **The project builds with Rust 1.100.1** and dependencies are refreshed.
- **CI fails fast on a stalled package mirror.** Package installs on Linux jobs
  retry with a timeout, and each install step stops after ten minutes instead
  of holding a job for most of an hour.
- **The coverage tool is updated** and no longer needs a workaround for a
  compiler-argument bug.

## 2.2.1 - 2026-11-23

### Fixed

- **An interrupted save can no longer cost you your library.** If the launcher
  stopped mid-save and the unfinished file could not be put in place at the next
  start, it started with an empty library that its first save wrote over the
  only copy. It now retries, and if that still fails it runs without saving
  anything until the file can be read.
- **Saves survive a virus scanner or backup tool holding the file.** Library and
  chat saves retry for a moment instead of failing, and a save that still fails
  is shown in the main window instead of only in the log.
- **Play time is kept when you quit the launcher during a game**, and a Steam
  session ends when the Steam client closes instead of running to the 24-hour
  cap.
- **A launch that never started can be launched again** right away instead of
  being blocked for ten minutes.
- **The game list shows again when one Steam game is installed in two
  libraries.** The duplicate stopped the whole list from rendering.
- **A library or chat file saved by an editor in another text encoding** is kept
  as a copy and reported instead of stopping the launcher from reading it.
- **The previous run's log is kept** as `launcher.old.log`, so a crash can still
  be looked into after the next start.
- **Chat saving does what Settings says.** Answers given while saving is off are
  never written, even after saving is turned back on; turning saving on shows
  and sends the saved history; and answers kept only until you quit no longer
  push saved ones out of the file.
- **Switching games quickly no longer shows the wrong chat**, and a chat file
  that could not be read fully is reported in the panel.
- **Long answers are no longer cut off** at a fixed two- or three-minute limit;
  a reply now stops only when the provider goes silent.
- **Claude and Codex under WSL work with more shell setups**, including
  profiles that read input or start another shell, and a Windows drive that
  WSL cannot reach is named as the cause. A hung CLI check no longer delays
  Gemini.
- **The overlay keeps what you typed** when you use a prompt chip or Quick ask.
- **A translation is shown only for its own screenshot**, never under a newer
  one or over another game.
- **Settings closes only after your API key is saved.**
- **A screenshot whose capture was interrupted by hiding the overlay is
  dropped** instead of appearing the next time the overlay opens.

### Security

- **`cookie` is updated to 0.18.3** for a published advisory. The launcher was
  not affected (the issue needs a process that forks, which never happens on
  Windows).

## 2.2.0 - 2026-11-06

### Added

- **You see every screenshot before it is sent.** The image button takes a
  screenshot and shows it in the panel with **Retake** and **Remove**; it is
  kept only in memory and sent only when you press Enter or click. Translate
  sends the screenshot shown in its tab.
- **Ctrl+Shift+A and Ctrl+Shift+T take a screenshot of the linked game before
  the panel takes focus,** so it shows the game, not the panel. Nothing is sent
  until you press Enter or click.
- **Saved chats.** Each game's chat is kept on this PC and comes back when you
  return to that game; on by default, including after an upgrade. Settings can
  turn it off or delete every saved chat.
- **"Where was I?"** After a break of four hours or more, one click asks Sage to
  recap the chat so far.

### Security

- **The TLS libraries behind the launcher's own HTTPS connections are updated**
  to versions that fix published security advisories.

### Fixed

- **The chat no longer follows you to another game.**
- **The history sent with a question is limited** to up to the last 20
  exchanges.
- **A screenshot that cannot be taken is shown as an error** instead of the
  question being sent without it.
- **Large screenshots stay under provider size limits.**
- **A Codex question whose screenshot cannot be written now stops with an
  error** instead of being answered without the screenshot.
- **A Steam game keeps its playtime when a scan cannot read its details.** A
  game whose Steam manifest was being rewritten, was cut short by a crash or had
  no name yet was dropped by the scan, and came back with zero playtime.
- **A library file with an unreadable entry is backed up once, not on every
  start.** With scan on startup off, each start kept another copy until the
  launcher ran out of backup names and refused to save anything.
- **One unreadable setting no longer empties your game library.** A setting of
  the wrong type, a settings or game list set to null, or a byte order mark at
  the start of the library file made the launcher start over with an empty
  library, turn off launch on startup and save over the file. It now keeps
  every value it can read, keeps a copy of the file when it skips one, and
  leaves launch on startup as it was when a setting could not be read.
- **Going back to an older version no longer erases what a newer one saved.**
  Settings, game details, per-game preferences and game sources that a newer
  version stored were dropped or rewritten the first time an older version saved
  the library; they are now kept as they were.
- **The launcher says where it kept a library file it could not read.** A
  damaged library file, or one with entries it could not read, left an empty or
  shorter library with no word of the copy it had kept. The main window now
  names that copy once per start.
- **A failed Codex or Claude question no longer writes your question into the
  launcher log.** When the CLI failed, the last lines of its error output went
  to the log and into the error shown in the panel, and Codex repeats the
  whole prompt there. The log now keeps how the CLI ended and its own error
  lines, and the panel shows the CLI's reason, not your question.
- **A Codex answer line written as JSON is shown as written.** A line such as
  a config or save snippet was dropped, cut down to one of its values, or
  turned the whole answer into an error.
- **A Gemini answer cut off by its length limit or a safety stop says so.** It
  ended as a complete answer and went back to Gemini as one; the text that
  arrived now stays with the reason under it, and it is left out of the next
  question.
- **Quitting while Claude or Codex answers now stops the answer.** The CLI kept
  running on your account after the launcher closed, and a Codex screenshot
  stayed on disk until the next start.
- **Claude and Codex installed with npm on Windows are found.** Only a
  standalone install was detected, so an npm install showed the provider as
  unavailable even though the CLI worked in a terminal.
- **A provider you pick stays picked when the launcher cannot save it.** When
  the library file could not be read, the pick jumped back to the saved
  provider at once, and the next question went to that one.
- **A translation cut short keeps the text that arrived.** The translate tab
  showed only the stop reason; it now shows the text with the reason under it.
- **Enter that confirms Japanese, Chinese or Korean input no longer sends the
  question.** The half-converted question went to the provider, and the
  converted text was left behind in the input.
- **Screenshots leave out the mouse pointer.** Taking one from the panel drew
  the pointer into the game screenshot, where it could cover text.
- **The chat stays where you left it when you switch tabs.** Coming back from
  the Translate tab showed the first messages instead of the latest.
- **The panel stops showing a closed game as linked.** After the linked window
  closed, the panel kept it as linked with the screenshot buttons on, and a
  translation or a second screenshot said no game was linked. The panel now
  lets go of the window once it is found closed and says it is no longer open.

### Infrastructure

- **Dependencies refreshed, including Tauri 2.12; the project builds with Rust
  1.99.1.**

## 2.1.0 - 2026-10-07

### Added

- **The panel opens on the game's monitor, along the right edge of the game,
  and remembers where you drag or resize it.**
- **Hints first, on by default -- including after an upgrade.** Questions about
  where to go or how to get past something first get a nudge; **Another hint**
  goes one step further and **Full answer** gives the solution. Switch it off
  from the panel.
- **Formatted answers and a Copy button.** Lists, bold text, code and tables
  display as such; Copy copies the answer's text.

### Security

- **The overlay window can use only the commands its own controls need.** Links
  open only as https web addresses, in your default browser.
- **The launcher is built with Control Flow Guard and opts in to CET shadow
  stacks,** Windows protections that make memory-corruption exploits harder.

### Fixed

- **A Steam scan no longer erases games from other sources.** A manually added
  game, with its playtime, was removed by the next startup scan.
- **Closing the panel with Alt+F4 now hands focus back to the game, as the
  hotkey does.**
- **Claude errors show the Claude CLI's own message** instead of a generic one.
- **A game without cover art shows the first letter or number of its name.** A
  name that starts with an emoji showed a broken character instead, and a name
  in a non-Latin script showed its second letter.
- **Store apps link as themselves.** The overlay showed and linked the window
  host that runs them, so linking one linked them all; each now shows its own
  name and is linked on its own.

### Changed

- **Sage now tells the AI a linked game's Steam app id, or a linked program's
  product name.**
- **Sage no longer volunteers story spoilers and skips preamble.**

### Infrastructure

- **CI now checks commit messages, PR titles and branch names against the
  repository's commit rules, and scans tracked text files for local paths,
  private email addresses and planning ids.** The checks read shapes, not
  meaning, and run after a branch is pushed.
- **Security problems can be reported privately.** `SECURITY.md` explains how,
  and that only the latest release is supported.
- **Dependencies refreshed; the project builds with Rust 1.99.0.**

## 2.0.2 - 2026-09-26

### Security

- **A window title could run commands inside WSL.** When Claude or Codex ran
  through WSL, the launcher started it with `wsl.exe --`, which hands the command
  line to the user's default shell to parse before the CLI's own shell does. Text
  in the system prompt -- including the title of whatever window was in front --
  could therefore expand `$(...)` and run commands. WSL commands now start with
  `wsl.exe --exec`, so the prompt is parsed exactly once. The same double parsing
  is what the 2.0.1 entry described as an environment variable arriving empty.
- **Window titles no longer reach any provider.** The prompt names a game by its
  library name, or by the program's file name for a window you linked yourself,
  and only a linked window is ever named or captured.
- **Codex no longer saves Sage prompts to its session files.** Each Codex
  request -- Sage's instructions, the game's name and the conversation so far --
  was kept in Codex's own session files on disk, and a screenshot could have
  been too. Codex now runs without saving a session, as Claude already did.
- **Chats are no longer copied into the launcher log.** Codex repeats the whole
  prompt on its error output, and the launcher logged every line of it, so each
  conversation ended up in `launcher.log`. That output is now only counted; its
  last few lines are kept for the error message when the CLI fails.

### Fixed

- **A library file the launcher cannot fully read is never overwritten.** If the
  file stays locked (for example by a virus scanner) for more than about a
  second, cannot be read, or is corrupt with no backup possible, the launcher now
  runs read-only for that session: it shows a banner saying so, skips the startup
  scan and leaves launch-on-startup alone. Before, it started from an empty
  library and the next save replaced the file. A backup never replaces an older
  backup, and a file with unreadable game entries is backed up before anything
  writes to it.
- The chat screenshot now rechecks that its target window is still there right
  before capturing, as translation does; a window that closed is not captured.
- **A new Gemini key works on the first question.** The default model was one
  Google no longer opens to newly created keys, so a fresh key failed at once.
  The default is now `gemini-3.6-flash`, and the example `config.toml` no
  longer names the old model.
- **Gemini errors give Google's reason.** A refused request shows the HTTP
  status, Google's own message (with the key blanked out) and what to try next,
  instead of a generic line that pointed at `config.toml`.
- **Codex answers keep their line breaks.** Lists and paragraphs no longer run
  together into a single line.
- **A stopped or failed answer is no longer resent.** Only questions whose answer
  finished go back to the provider as history with the next question; a stopped,
  empty or failed exchange is left out.
- **Saving Settings no longer reverts the provider.** A provider picked in the
  overlay or the top bar while Settings was open stays picked after Save.
- **The overlay no longer switches provider on its own.** When the chosen
  provider is not available yet, it stays selected and the overlay says so; you
  switch from the dropdown.
- **Hotkey conflicts are shown.** If Ctrl+Shift+G, T or A cannot be registered,
  the top bar, the status bar and Settings say which one, in place of a "Watcher
  active" indicator that reflected nothing.
- **Indicators and a Config button that did nothing useful are gone.** The
  detail panel's Translation and Screenshot vision rows described settings that
  do not exist, its Config button opened a file a new install does not have, and
  the translate tab showed a capture box that never held an image. The top bar
  no longer offers providers that are not available.
- **Overlay and Settings text is corrected.** The overlay no longer says it can
  see your screen when no screenshot is attached, neither window sends you to
  `config.toml`, Settings no longer says changes apply without Save, and the
  model names shown are the ones that answer.
- **The Translate tab names Gemini.** It showed the provider picked for chat,
  although every translation is sent to Gemini; it now reads "Translates with
  Gemini".
- **Large screenshots are scaled down.** A frame from a 4K monitor could encode
  to a picture larger than Gemini and Claude accept. Frames larger than
  1920x1080 are now scaled down to fit, keeping their shape, before they are
  sent to any provider.
- **A fresh install picks an available provider.** A new install started with
  Gemini chosen, so without a Gemini key the overlay said Gemini was not
  available even when the Claude or Codex CLI worked. Until you pick one, the
  overlay and the launcher use the first provider that can answer; a provider
  you chose before is kept.
- **The provider switch stays current in both windows.** The launcher showed
  Claude and Codex as unavailable after startup until you pointed at them, and
  neither window followed a provider chosen in the other. Both now update as
  soon as detection finishes or a choice, key or model changes.
- **The Gemini model list is readable.** Its options showed light text on a
  light background.

### Changed

- **Gemini no longer searches the web.** Gemini requests included Google Search,
  whose results must be shown with Google's search suggestions and which paid
  keys are billed for. Gemini now answers from the model alone.
- **The Gemini model is chosen in Settings.** Settings -> Providers -> Gemini
  offers Default, three named models or a custom model id. Default is
  `gemini-3.6-flash`, or a model still named in a legacy `config.toml`.
- **Codex gets screenshots.** With the image button on, Codex sees the game frame
  as Gemini and Claude do. The picture is written to the app's own data folder
  only while the request runs and deleted afterwards, and a file left behind by a
  crash is removed at the next start.
- **Sage's Claude and Codex helpers no longer load your CLI setup.** Sage starts
  the Claude CLI without your tools, plugins, hooks, MCP servers or CLAUDE.md
  instructions, and Codex without your Codex config or its command-running
  tool, so text in a screenshot cannot steer them into your own setup. Codex
  therefore answers with its built-in default model and effort, not the ones in
  your config. A CLI too old for these options fails with its own error message.
- **Windows outside your library are linked with one click.** The overlay opens
  unlinked over any other window and sends nothing about it until you click
  **Link** for that session. Library games link automatically.
- **Ctrl+Shift+A and Ctrl+Shift+T wait for Enter.** Quick-ask puts the preset
  question in the input with the screenshot on; translate opens its tab with the
  button focused. Nothing is captured or sent until you press Enter or click.

## 2.0.1 - 2026-09-16

### Fixed

- **Claude and Codex are reachable again.** Both CLI providers are launched
  through WSL, and the launcher probed them with a shell that sources neither
  the login profile nor, in one code path, anything usable: Claude was reported
  "Not found" on machines that have it, and Codex failed on every request with
  "No such file or directory". Codex under WSL had never worked. Probing now
  uses a login + interactive shell, and its working directory is prepared from
  an absolute path rather than one built from an environment variable that
  arrives empty.
- A provider whose working directory cannot be prepared is reported
  unavailable, instead of being offered and then failing on the first question.
- The launcher no longer warns on every start about disabling an autostart
  entry that was never created.

### Changed

- Dependencies refreshed, and the project now builds under a much stricter lint
  set (clippy pedantic/nursery/cargo plus type-aware linting for the UI). This
  fixed several latent defects, including ignored errors that had been hiding
  exactly the failures above.

## 2.0.0 - 2026-07-01

A ground-up rewrite. The DLL-injection overlay is replaced by an external,
transparent companion window: Sage no longer injects into games or hooks a
graphics API -- it runs as its own window composited over the game, so it works
with any renderer and cannot crash the game.

### Added

- **External overlay** -- a transparent, always-on-top companion window toggled
  with `Ctrl+Shift+G`. Draggable, and takes keyboard focus only while interactive.
- **Global hotkeys** -- `Ctrl+Shift+T` to translate on-screen text and
  `Ctrl+Shift+A` to quick-ask a preset question with the current frame attached.
- **In-app provider setup** -- enter your Gemini API key in Settings; it is stored
  in the Windows Credential Manager, never in plaintext. `config.toml` becomes an
  optional fallback.
- **Redesigned Settings** -- Providers / Hotkeys / Launcher / About, with live CLI
  detection, a re-check button, and a persisted default provider.
- **Screenshot capture** via Windows.Graphics.Capture, with no injection.
- Launcher and overlay screenshots in the README.

### Changed

- **In-process AI** -- Gemini (direct API) and Claude / Codex (spawned CLIs) now
  run inside the launcher and stream over a Tauri channel; the localhost proxy is
  gone. A new request cancels and replaces the previous one.
- **Playtime** is tracked by an external process watcher. Steam sessions are
  detected via Steam's own registry running-flag (keyed by app id) rather than
  guessing the game executable.
- Game detection uses the foreground window instead of an injected hook.

### Removed

- DLL injection, the CLI injector, and the vendored/patched hudhook (~14,500
  lines). The launcher is now the only crate.

### Fixed

- Settings no longer reverts a newly-picked default provider on save.
- Codex answers that are a bare JSON value are no longer dropped.
- The launch button is disabled while a game is running (previously a no-op
  "Relaunch").

### Infrastructure

- Strict CI: `cargo fmt` / clippy / test, prettier / svelte-check / build,
  gitleaks, and cargo-deny, all required to merge.
- Expanded the unit-test suite and added `scripts/ci-check.sh` to mirror CI
  locally before pushing.
- Batched dependency updates (Tauri, Svelte, Vite, Tokio, and others).

## 1.2.1 - 2026-05-06

- Cancel-flow fix, audit cleanups, first unit tests, and dependency bumps. See
  the GitHub release notes for detail.
