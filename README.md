# AI Game Companion

[![CI](https://github.com/Wintersta7e/AiGameCompanion/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Wintersta7e/AiGameCompanion/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/Wintersta7e/AiGameCompanion)](https://github.com/Wintersta7e/AiGameCompanion/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Wintersta7e/AiGameCompanion/total)](https://github.com/Wintersta7e/AiGameCompanion/releases)
[![Last commit](https://img.shields.io/github/last-commit/Wintersta7e/AiGameCompanion/main)](https://github.com/Wintersta7e/AiGameCompanion/commits/main)
[![License](https://img.shields.io/github/license/Wintersta7e/AiGameCompanion)](LICENSE)

AI Game Companion is a Windows app that shows a chat panel on top of your game.
You can ask an AI about what is on the screen, or have foreign text translated,
without switching to another window.

You need your own access to an AI: a Google Gemini key, or the Claude or Codex
command line tool. In the app, the assistant is called **Sage**. Sage is an AI, and
its answers can be wrong.

![The Sage panel open over a game, answering a question about a locked gate](screenshots/overlay.png)

_All pictures on this page show the app's real windows with demo content. The
games and the answers are made up._

**Contents:** [Install](#install) | [Use](#use) | [AI providers](#ai-providers) |
[How it works](#how-it-works) | [Privacy](#privacy) | [Limits](#limits) |
[Troubleshooting](#troubleshooting) | [Build from source](#build-from-source)

## Install

You need 64-bit Windows and a game that runs in borderless or windowed mode.

1. Download the `win64.zip` file from the
   [latest release](https://github.com/Wintersta7e/AiGameCompanion/releases/latest)
   and unpack it into a folder of your choice. There is no installer.
2. Start `launcher.exe`. The program is not code-signed, so Windows may show a
   warning the first time. You can compare the zip with `SHA256SUMS` from the
   same release.
3. Set up at least one [AI provider](#ai-providers) under **Settings > Providers**.

## Use

1. Start your game, from the launcher or in any other way.
2. Press **Ctrl+Shift+G**. The panel opens at the right edge of the game. If you
   move or resize it, it opens there next time.
3. Type a question and press Enter.
4. Press **Ctrl+Shift+G** again to hide the panel and return to the game.

| Keys             | What happens                                                                     |
| ---------------- | -------------------------------------------------------------------------------- |
| **Ctrl+Shift+G** | Shows or hides the panel.                                                        |
| **Ctrl+Shift+A** | Takes a screenshot and fills in "What should I do next here?". Enter sends both. |
| **Ctrl+Shift+T** | Takes a screenshot and opens the **Translate** tab. Enter sends it.              |

While the panel is open, it receives your key presses. The game does not.

### Screenshots and translation

The image button below the text field takes a screenshot of the game. You
always see the screenshot first, and can retake or remove it. It is sent only
when you press Enter or click **Send** or **Translate**.

|                        Check the screenshot, then ask                         |                     Translate text into English                      |
| :---------------------------------------------------------------------------: | :------------------------------------------------------------------: |
| ![A screenshot shown in the panel before it is sent](screenshots/preview.png) | ![A translated sign in the Translate tab](screenshots/translate.png) |

### Hints first

If you ask how to get further in a game, Sage first gives a small hint. Use
**Another hint** or **Full answer** to get more. Questions about facts, such as
controls or item effects, are answered directly. The **Hints first**
button turns this on or off.

### Web search

With Claude or OpenAI, Sage can search the web, for example for a recent change
to a game. The **Search** button turns this on or off. It is off until you turn
it on, and the app remembers your choice.

With **Search** on, the model decides for each question whether it needs a
search. Below the answer you see what it searched for and the pages it was
given. Click a page to open it in your browser. The panel also says so if Sage
did not search, if a search failed or if it named no pages.

![An answer in the panel with the search and two sources below it](screenshots/search.png)

[Privacy](#privacy) says what a search sends.

### Linking a window

The panel works only with a window that is linked:

- Games in your library are linked automatically, with one exception: for a game
  that only an older version of the Epic launcher has recorded, click **Link**
  each time you start it.
- For any other window, click **Link** in the panel. The link lasts for this
  session.

### The launcher

![The launcher with the list of games on the left and the details of the selected game](screenshots/launcher.png)

The launcher finds your installed Steam and Epic games, starts them and records
play time. It can stay in the system tray and start together with Windows. Its
color comes from the cover of the selected game, and the panel uses the same
color.

There are three layouts. All of them show the same details of a game. Choose
one under **Settings > Look**:

- **Refined** has the list of games on the left and the details beside it. This
  is the layout in the picture, and the one you start with.
- **Cinematic** fills the window with the game's artwork and shows the covers in
  a row below. **Show all** opens them as a grid.
- **Cockpit** has the covers on the left, Sage in the middle and the details on
  the right. A ring around Sage shows the game's share of your total play time.

### Epic games

**This has not been tried with a real Epic game yet.** It was built from the
files the Epic launcher keeps and tested with made-up games. If something does
not work, please open an
[issue](https://github.com/Wintersta7e/AiGameCompanion/issues).

- **Finding games.** The app reads the Epic launcher's list of installed games
  (`installations.jsonl`), its catalog with names and cover addresses
  (`catalog-cache.json`) and the `.item` files of older versions. It also checks
  whether a game's folder and program are still there. It changes none of these
  files and never opens Epic's sign-in or account files.
- **Starting a game.** The app asks the Epic launcher to start it, so the Epic
  launcher must be installed. The app never starts the game's program itself.
- **Play time.** For a game started from here, time counts while a program from
  the game's folder is running, apart from helpers such as crash reporters. If
  none appears within ten minutes, the launcher says so and counts nothing.
- **Steam games in Epic's library** are listed once, as Steam games.

If Epic changes the format of its files, new games may be missing until this app
is updated. Games you already have in the list stay there with their play time.

## AI providers

You need one of these. You can set up several and switch between them in the panel.

| Provider | What you need                                                                                                  | Used for                            |
| -------- | -------------------------------------------------------------------------------------------------------------- | ----------------------------------- |
| Gemini   | An API key from [Google AI Studio](https://aistudio.google.com/apikey). Google offers a free tier with limits. | Chat and translation, no web search |
| Claude   | The [Claude Code](https://code.claude.com/docs/en/overview) command line tool, installed and signed in         | Chat and web search                 |
| OpenAI   | The [Codex](https://developers.openai.com/codex/cli) command line tool, installed and signed in                | Chat and web search                 |

The app talks to OpenAI only through the Codex command line tool.

The app looks for the command line tools in Windows first and then in WSL. After
installing one, click **Re-check CLIs** in Settings.

If a provider fails, you see an error. The app never sends your question to a
different provider instead.

### The providers' rules

When you ask a question, the rules of your provider apply. Read them before you
start.

- **Gemini.** You must be 18 or older to use the Gemini API. On the free tier,
  Google may use what you send to improve its products, and people may read it. Do
  not send anything personal. In the European Economic Area, Switzerland and the
  UK, Google asks for a key with billing. See
  [Google's terms](https://aistudio.google.com/docs/terms).
- **Claude.** The app starts the Claude Code tool on your PC, and the tool uses its
  own sign-in. Your agreement with Anthropic applies. Anthropic tells developers
  whose products use Claude to work with API keys. Its page does not say whether an
  app like this one may start the tool while it is signed in with a subscription.
  See [Anthropic's page](https://code.claude.com/docs/en/legal-and-compliance).
- **OpenAI.** The app starts the Codex tool on your PC, and the tool uses its own
  sign-in. Your agreement with OpenAI applies. OpenAI recommends an API key
  for automation. See
  [OpenAI's page](https://learn.chatgpt.com/docs/auth).

For Claude Code and Codex, an API key set up in the tool is the way their makers
clearly allow.

## How it works

The panel is a separate window that Windows draws above the game. The app does
not load code into the game, change its files or read its memory.

This is what happens to a question:

```mermaid
sequenceDiagram
    actor You
    participant Game as Game window
    participant Sage as Sage panel
    participant AI as AI provider
    You->>Sage: Type a question
    opt With a screenshot
        Sage->>Game: Take a screenshot
        Sage-->>You: Show it, so you can check it
    end
    You->>Sage: Press Enter
    Sage->>AI: Send the question and the screenshot
    opt With Search on
        AI->>AI: Search the web, if the model asks for it
    end
    AI-->>Sage: Answer
    Sage-->>You: Show the answer
    Note over Sage: Save the chat text on this PC
```

These are the parts of the app and what they connect to:

```mermaid
flowchart LR
    Game[Game window]
    subgraph App[AI Game Companion]
        Launcher[Launcher window]
        Panel[Sage panel]
        Backend[Backend in Rust]
    end
    Stores[Steam and Epic libraries on this PC]
    Files[Settings and chats on this PC]
    Gemini[Gemini API]
    Claude[Claude Code tool]
    Codex[Codex tool]

    Launcher <--> Backend
    Panel <--> Backend
    Game -- screenshot --> Backend
    Stores -- list of games --> Backend
    Backend <--> Files
    Backend <--> Gemini
    Backend <--> Claude
    Backend <--> Codex
```

The app is built with [Tauri 2](https://tauri.app) and Rust. The user interface
uses [Svelte 5](https://svelte.dev). Screenshots use the Windows.Graphics.Capture
interface of Windows.

## Privacy

**What is sent with a question.** Your question, up to 20 earlier questions and
answers from the same game's chat, the game's name (for Steam games also its
Steam ID) and the screenshot, if you added one. For a linked window that is not a
game in your library, the file name and product name of its program are sent
instead. All of this goes to the provider you chose, whose own terms and privacy
rules apply. On Gemini's free tier, people may read it: see
[the providers' rules](#the-providers-rules).

**What a web search sends.** Only when **Search** is on. The model writes the
searches from your question, the game's name, earlier messages and the
screenshot. They go to the search service of your provider. With some models,
that service also gets parts of the chat itself. A search that was sent cannot
be taken back, even if you stop the answer.

**What is stored on your PC.**

- Chat text, separately for each game, for up to about two years. The searches and
  page links of an answer are saved with it. Screenshots are not part of saved
  chats. **New chat** deletes the chat of the current game. In Settings you can
  turn saving off or delete all chats.
- Your Gemini key, in the Windows Credential Manager. If you still have a key in a
  `config.toml` file from an older version, it is stored there as plain text. Enter
  it in Settings and delete it from the file.
- Your game list, play time and settings.
- The color of each game and the layout you chose for the launcher.

**Other connections.** The app loads covers and background pictures of Steam
games from Steam's servers, and covers of Epic games from Epic's server. It has no
user account and collects no usage data.

## Limits

- The panel cannot appear over games in exclusive fullscreen mode.
- The hotkeys cannot be changed yet.
- Only Steam and Epic games are found automatically. Other games work through
  **Link**.
- Epic games have only been tested with made-up data so far.
- Translation works only with Gemini, and only into English.
- Web search works only with Claude and OpenAI. Gemini answers without it, so it
  may not know recent game updates.
- With OpenAI, a search uses pages OpenAI has stored earlier. Very new pages can
  be missing.
- AI answers can be wrong, also after a web search.
- The app is not made for competitive games with anti-cheat software. Check the
  rules of your game before you use it there.

## Troubleshooting

| Problem                             | What to do                                                                                                      |
| ----------------------------------- | --------------------------------------------------------------------------------------------------------------- |
| The panel does not appear           | Set the game to borderless or windowed mode.                                                                    |
| An Epic game does not start         | Check that the Epic launcher is installed and can start the game itself, then launch it again.                  |
| A hotkey does nothing               | Another program may use it. **Settings > Hotkeys** shows which one failed. Close that program and restart Sage. |
| Claude or OpenAI is not available   | Check that the tool is installed and signed in, then click **Re-check CLIs** in Settings.                       |
| The screenshot is black             | Protected content cannot be captured. Otherwise, try borderless mode.                                           |
| Gemini reports an invalid key       | Enter the key again under **Settings > Providers**.                                                             |
| Gemini reports that you hit a limit | Wait and try again, or choose another model in Settings.                                                        |

If this does not help, open an
[issue](https://github.com/Wintersta7e/AiGameCompanion/issues). The log file helps
to find the cause: **Settings > About > Open logs**. Read it before you share it,
as it can contain details about your PC. Report security problems privately, as
described in [SECURITY.md](SECURITY.md).

## Build from source

The Windows program is built on Linux or WSL2 with
[cargo-xwin](https://github.com/rust-cross/cargo-xwin). Visual Studio is not needed.

1. Install the system packages: `sudo apt install clang lld llvm jq`.
2. Install Rust with [rustup](https://rustup.rs) and Node.js with
   [nvm](https://github.com/nvm-sh/nvm). In the repository, run
   `rustup toolchain install` and `nvm install`. Both read the version from the
   repository.
3. Install `cargo-xwin` in the version listed in
   [`scripts/ci-tools.env`](scripts/ci-tools.env).
4. Install the packages of the user interface and build:

```bash
npm ci --prefix crates/launcher
./scripts/build.sh
```

The finished program is in `release/`.

Before you open a pull request, run the checks:

```bash
./scripts/ci-check.sh          # all checks that can run on this machine
./scripts/ci-check.sh --list   # list the checks
```

| Path                        | Content                                                 |
| --------------------------- | ------------------------------------------------------- |
| `crates/launcher/src`       | User interface: launcher and panel (Svelte, TypeScript) |
| `crates/launcher/src-tauri` | Backend (Rust)                                          |
| `scripts`                   | Build, checks and release                               |
| `config.example.toml`       | Optional key file from older versions                   |

Changes in each version are listed in [CHANGELOG.md](CHANGELOG.md).

## License

AI Game Companion is open source under the [MIT license](LICENSE). The download
contains `THIRD-PARTY-NOTICES.txt` with the licenses of the parts it is built from.

This is an independent project. It is not affiliated with Google, Anthropic, OpenAI,
Steam or Epic Games.
