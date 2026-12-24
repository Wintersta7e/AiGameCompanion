//! In-process Claude / Codex CLI streaming. Spawns the provider CLI directly
//! (no localhost HTTP proxy), feeds it the chat history on stdin (in WSL,
//! through a temp file the script redirects), and forwards each decoded text
//! chunk to a caller-supplied callback. The child is spawned
//! with `kill_on_drop` so aborting the owning task terminates the CLI process.

#[cfg(windows)]
use std::os::windows::process::CommandExt as _;

use parking_lot::Mutex;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use super::ChatMessage;
use super::search::{Guard, SearchFindings, guard_line, surface_line, unknown_step_line};

/// Default Claude model when the user has not configured one. Codex ignores the
/// model (that CLI rejects an explicit `-m`), so no default is needed there.
pub(crate) const DEFAULT_CLAUDE_MODEL: &str = "claude-haiku-4-5";

/// Name of the Codex working directory: `~/.cache/<name>` in WSL, and a
/// folder of that name in the app's local data folder on Windows.
const CODEX_WORKDIR: &str = "aigc-codex-workdir";
/// Cap on total stdout bytes from a CLI child, matching the Gemini stream cap.
const MAX_STREAM_BYTES: usize = 2 * 1024 * 1024;
/// How many stderr lines to keep for the failure message.
const STDERR_TAIL_LINES: usize = 5;
/// How many bytes of each stderr line are kept; the rest is read and dropped.
const STDERR_LINE_BYTES: usize = 4096;
/// Folder, under the app's local data directory, that holds a Codex
/// screenshot while its request runs.
pub(crate) const SHOTS_DIR: &str = "shots";
/// Marker printed by the WSL shell immediately before the CLI runs, on stdout
/// and on stderr.
///
/// `wsl_bash` sources the user's profile and interactive `.bashrc`, which is
/// where many installs put the CLI on PATH -- but it is also where
/// nvm/fastfetch/"you have mail" banners print, and none of those lines may
/// be read as the CLI's.
/// Everything up to and including this marker is discarded, which keeps the
/// PATH without the noise. A run that never prints it never reached the CLI.
const WSL_SENTINEL: &str = "__AIGC_STREAM_BEGIN__";
/// Printed on stderr instead of `WSL_SENTINEL` when `wslpath` cannot map the
/// Windows path of a request's file: the drive is not reachable from WSL.
const WSL_PATH_UNMAPPED: &str = "__AIGC_PATH_UNMAPPED__";

/// Windows `CREATE_NO_WINDOW` flag -- prevents console popups from `wsl.exe` and
/// other console-subsystem processes.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// How to invoke a CLI tool.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CliMode {
    /// Not available on this system.
    #[default]
    Unavailable,
    /// Available directly on the Windows PATH.
    Native,
    /// Available inside WSL (invoke via `wsl.exe`).
    Wsl,
}

impl CliMode {
    pub(crate) const fn is_available(self) -> bool {
        !matches!(self, Self::Unavailable)
    }

    /// Human label for where the CLI was detected.
    pub(crate) const fn location(self) -> &'static str {
        match self {
            Self::Native => "PATH",
            Self::Wsl => "WSL",
            Self::Unavailable => "",
        }
    }
}

/// Cached CLI availability, detected once at startup on a background thread.
#[derive(Debug, Clone, Default)]
pub(crate) struct CliConfig {
    pub claude: CliMode,
    pub codex: CliMode,
    pub codex_workdir: String,
}

/// The CLIs a request may run, and what it runs them for.
pub(super) struct Clis {
    /// The request's id, as in its other log lines.
    pub request_id: u64,
    /// Whether the answer may search the web.
    pub search: bool,
    /// What detection found.
    pub found: CliConfig,
    /// Starts the CLI of a name on the PATH: `native_command`, but for a
    /// test's stand-in.
    pub native: fn(&str) -> std::process::Command,
    /// What this run's Codex has refused so far: `REFUSED_SWITCHES`, but for
    /// a test's own.
    pub refused: &'static RefusedSwitches,
}

/// What Codex does by itself unless it is told not to, by the setting that
/// turns it off: open a picture file it picks, draw, start further agents, and
/// use the user's apps, plugins, hooks and goals. Every request turns all of
/// them off. An update may drop one of these names, and Codex then refuses to
/// start; only a name in this list may be left out to get past that, and a step
/// this build does not know then ends the request (`UnknownStep::Stop`).
const CODEX_SWITCHES: [&str; 8] = [
    "features.view_image",
    "features.image_generation",
    "features.multi_agent",
    "features.apps",
    "features.plugins",
    "features.hooks",
    "features.goals",
    AGENTS_SWITCH,
];

/// The only switch outside `features`.
const AGENTS_SWITCH: &str = "agents.enabled";

/// The switches Codex refused since the app started.
pub(super) static REFUSED_SWITCHES: RefusedSwitches = RefusedSwitches::new();

/// Names in `CODEX_SWITCHES` the installed Codex does not know.
pub(super) struct RefusedSwitches(Mutex<Vec<&'static str>>);

impl RefusedSwitches {
    const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    fn list(&self) -> Vec<&'static str> {
        self.0.lock().clone()
    }

    /// Leave `name` out from now on. False if it already was: two requests
    /// may meet the same refusal.
    fn add(&self, name: &'static str) -> bool {
        let mut names = self.0.lock();
        let new = !names.contains(&name);
        if new {
            names.push(name);
        }
        new
    }
}

/// Which content the parser decoded from one CLI stdout line.
#[derive(Debug, PartialEq, Eq)]
enum Parsed {
    Text(String),
    Error(String),
}

/// Reads one request's stdout, line by line.
trait StreamParser: Send {
    /// What `line` adds to the answer, or the error that ends the request.
    fn line(&mut self, line: &str) -> Option<Parsed>;

    /// The request's error once stdout has ended and the CLI has exited,
    /// `clean` if it exited well; none leaves the verdict to the exit, the
    /// text that arrived and stderr.
    fn end(&mut self, clean: bool) -> Option<String>;

    /// What the request's web search found, once stdout has ended.
    fn found(&mut self) -> SearchFindings {
        SearchFindings::default()
    }
}

/// The WSL user's home directory, resolved once per run.
///
/// Scripts interpolate this path instead of writing `$HOME`. Under the old
/// `wsl.exe --` form the command line went through the user's default shell
/// first, which expanded every `$VAR`, `$(...)` and backtick before `bash -lic`
/// ran -- a `$HOME` in the script was that shell's value, not bash's, and the
/// Codex workdir resolved to `""`. `wsl_exec` removes that shell; the passwd
/// database still needs no environment to answer.
///
/// Only a resolved home is kept. A failed lookup -- WSL still starting at
/// logon, or installed after the launcher started -- is asked again by the
/// next detection, so Re-check can find Codex without a restart.
fn wsl_home(limit: std::time::Duration) -> Option<&'static str> {
    let cache = home_cache();
    if let Some(home) = cache.get() {
        return Some(home);
    }
    let out = output_within(
        windowless(&mut wsl_exec(&[
            "sh",
            "-c",
            r#"getent passwd "$(id -u)" | cut -d: -f6"#,
        ])),
        "",
        limit,
    )?;
    let home = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !out.status.success() || !home.starts_with('/') {
        tracing::warn!(
            "Could not resolve the WSL home (exit {}): stdout [{home}], stderr [{}]",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
        return None;
    }
    tracing::info!("WSL home resolved: {home}");
    Some(cache.get_or_init(|| home))
}

/// Where `wsl_home` keeps what it resolved: one per process, or one per fake
/// `wsl.exe` in a test.
fn home_cache() -> &'static std::sync::OnceLock<String> {
    static HOME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    #[cfg(test)]
    if let Some(fake) = tests::fake_wsl() {
        return fake.home;
    }
    &HOME
}

/// Run a detection child to its end with stdout and stderr captured, or kill
/// it once `limit` has passed (`None`, logged). A `wsl.exe` that never answers
/// -- a distro stuck starting, a profile waiting for input -- otherwise held
/// detection, and with it every Re-check, forever. The pipes are read on
/// their own threads, which are not waited for once the child is gone: a
/// process the child started may still hold them open. `input` is written to
/// the child's stdin, also on a thread of its own; empty means no stdin.
fn output_within(
    cmd: &mut std::process::Command,
    input: &str,
    limit: std::time::Duration,
) -> Option<std::process::Output> {
    let started = std::time::Instant::now();
    let stdin = if input.is_empty() {
        std::process::Stdio::null()
    } else {
        std::process::Stdio::piped()
    };
    let mut child = cmd
        .stdin(stdin)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| tracing::debug!("{:?} did not start: {e}", cmd.get_program()))
        .ok()?;
    if let Some(mut pipe) = child.stdin.take() {
        let input = input.to_owned();
        // A child that exits without reading closes the pipe: not an error.
        std::thread::spawn(move || drop(std::io::Write::write_all(&mut pipe, input.as_bytes())));
    }
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            outcome => {
                tracing::warn!(
                    "{:?} gave no answer within {}s ({outcome:?}); ending it",
                    cmd.get_program(),
                    limit.as_secs()
                );
                crate::util::log_if_err("end a detection child", child.kill());
                crate::util::log_if_err("reap a detection child", child.wait());
                return None;
            }
        }
    };
    let collect = |pipe: Option<std::sync::mpsc::Receiver<Vec<u8>>>| {
        let left = limit.saturating_sub(started.elapsed());
        pipe.and_then(|rx| rx.recv_timeout(left).ok())
            .unwrap_or_default()
    };
    Some(std::process::Output {
        status,
        stdout: collect(stdout),
        stderr: collect(stderr),
    })
}

/// Read `pipe` to its end on a thread of its own, at most 64 KiB of it.
fn drain(pipe: impl std::io::Read + Send + 'static) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        crate::util::log_if_err(
            "read a detection pipe",
            std::io::Read::read_to_end(&mut std::io::Read::take(pipe, 64 * 1024), &mut out),
        );
        // The receiver is gone when the child outlived its deadline.
        drop(tx.send(out));
    });
    rx
}

/// Hide the console window without touching the pipes, for probes whose output
/// we actually read. Discarding stdout here once made the Codex workdir probe
/// return an empty path on every run.
#[cfg_attr(
    not(windows),
    expect(
        clippy::missing_const_for_fn,
        reason = "the Windows build calls creation_flags, which is not const"
    )
)]
fn windowless(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// Windows `CREATE_SUSPENDED`: a CLI child starts paused, so it is in its job
/// before it can start a process of its own.
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;

/// The Job Object a CLI child runs in on Windows. Every process the child
/// starts joins it, and closing it ends them all: dropping it when a request
/// ends (answer, error, Stop, a newer request, a timeout), or the launcher
/// exiting by any path. An npm-installed CLI is `node` plus the CLI's own
/// binary, which `node` starts, and `kill_on_drop` ends only the first.
#[cfg(windows)]
mod tree {
    #![expect(
        unsafe_code,
        reason = "this module wraps the Win32 job object and thread calls"
    )]

    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    /// A kill-on-close job. Dropping it closes the handle, which ends every
    /// process in it.
    pub(super) struct ChildTree(OwnedHandle);

    /// Put the suspended `child` in a new kill-on-close job, then let it run.
    /// A child that cannot be put in a job still runs, as before the job
    /// existed; one that cannot be resumed is an error, and dropping it kills it.
    pub(super) fn start(
        child: &tokio::process::Child,
        label: &str,
    ) -> Result<Option<ChildTree>, String> {
        let job = child.raw_handle().map(|raw| adopt(HANDLE(raw)));
        let tree = match job {
            Some(Ok(tree)) => Some(tree),
            Some(Err(e)) => {
                tracing::warn!(
                    "{label} CLI runs outside a job; Stop ends only its first process: {e}"
                );
                None
            }
            None => None,
        };
        let pid = child
            .id()
            .ok_or_else(|| format!("{label} CLI exited before it started."))?;
        resume(pid).map_err(|e| format!("Failed to start {label} CLI: {e}"))?;
        Ok(tree)
    }

    fn adopt(process: HANDLE) -> windows::core::Result<ChildTree> {
        // SAFETY: no security attributes and no name: plain values only.
        let raw = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }?;
        // SAFETY: `raw` is a new handle nothing else owns or closes.
        let tree = ChildTree(unsafe { OwnedHandle::from_raw_handle(raw.0) });
        let job = HANDLE(tree.0.as_raw_handle());
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `job` is open, and `limits` is a live local of the size passed.
        unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                u32::try_from(size_of_val(&limits)).unwrap_or(0),
            )
        }?;
        // SAFETY: both handles are open: `job` above, `process` owned by the child.
        unsafe { AssignProcessToJobObject(job, process) }?;
        Ok(tree)
    }

    /// Resume the threads of the suspended process `pid`: its one main thread.
    fn resume(pid: u32) -> Result<(), String> {
        // SAFETY: plain values; the snapshot handle is closed below.
        let snapshot =
            unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }.map_err(|e| e.to_string())?;
        let mut entry = THREADENTRY32 {
            dwSize: u32::try_from(size_of::<THREADENTRY32>()).unwrap_or(0),
            ..Default::default()
        };
        let mut resumed = 0usize;
        // SAFETY: `snapshot` is open, and `entry` is a live, `dwSize`-initialised local.
        let mut more = unsafe { Thread32First(snapshot, &raw mut entry) }.is_ok();
        while more {
            if entry.th32OwnerProcessID == pid {
                // SAFETY: plain values; the thread handle is closed below.
                let opened =
                    unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) };
                if let Ok(thread) = opened {
                    // SAFETY: `thread` is the open handle from above.
                    if unsafe { ResumeThread(thread) } != u32::MAX {
                        resumed += 1;
                    }
                    // SAFETY: `thread` is not used again.
                    crate::util::log_if_err("CloseHandle(thread)", unsafe { CloseHandle(thread) });
                }
            }
            // SAFETY: as for Thread32First above.
            more = unsafe { Thread32Next(snapshot, &raw mut entry) }.is_ok();
        }
        // SAFETY: `snapshot` is not used again.
        crate::util::log_if_err("CloseHandle(snapshot)", unsafe { CloseHandle(snapshot) });
        if resumed == 0 {
            return Err(format!("no thread of process {pid} could be resumed"));
        }
        Ok(())
    }
}

/// Escape a string for use inside a `bash -c` / `bash -lic` command.
fn shell_escape(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Build every `wsl.exe` child here, as `wsl.exe --exec <program> <args...>`.
///
/// `--exec` hands the arguments to the Linux program as argv. The `--` form
/// passes the command line to the user's default shell instead, which re-parsed
/// it before `bash` ran: `$(...)`, backticks and `$VAR` expanded, `\\` collapsed
/// and a line after a newline ran, so `shell_escape` was not the only quoting
/// layer and text such as a window title could run commands. Measured with ten
/// hostile inputs: `--` altered six, `--exec` none.
fn wsl_exec(args: &[&str]) -> std::process::Command {
    let cmd = std::process::Command::new("wsl.exe");
    #[cfg(test)]
    let cmd = tests::fake_wsl().map_or(cmd, |fake| {
        let mut cmd = std::process::Command::new(fake.program);
        cmd.args(fake.script);
        cmd
    });
    let mut cmd = cmd;
    cmd.arg("--exec").args(args);
    cmd
}

/// `wsl.exe --exec bash --noediting -lis`, which reads its script from stdin
/// (`wsl_stdin`) once the profile and `.bashrc` have run.
///
/// The script travels on stdin, not as `-c`: a profile that `exec`s another
/// shell (`exec zsh`, `exec sh`) drops a `-c` script, and the new shell then
/// read stdin -- the chat -- as commands. Now that shell reads the script, so
/// it still runs, and the chat stays in a file (`wsl_run_script`).
/// `--noediting` keeps readline from echoing the script to stderr.
fn wsl_bash() -> std::process::Command {
    wsl_exec(&["bash", "--noediting", "-lis"])
}

/// What `wsl_bash` reads on stdin to run `body`, a one-line POSIX `sh`
/// script: the shell that reads it may be one the profile started. The
/// leading blank line is what a profile that reads one line takes; without
/// `HISTFILE` the interactive shell keeps the script out of its history.
fn wsl_stdin(body: &str) -> String {
    format!("\nunset HISTFILE; {body}\n")
}

/// The start of every script that runs a CLI: `WSL_SENTINEL`, on stdout and
/// on stderr. On stderr it ends the interactive shell's own lines (job
/// control warnings, prompts), so only the CLI's are kept. The leading
/// newline ends whatever the profile printed without one (a terminal title
/// escape, an `echo -n` banner), which otherwise shared the marker's line.
fn start_marker() -> String {
    format!("printf '\\n%s\\n' {WSL_SENTINEL}; printf '\\n%s\\n' {WSL_SENTINEL} >&2; ")
}

/// Whether `line` is the marker the script prints before the CLI. It is
/// matched at the line's end, in case output without a newline still
/// precedes it on the same line.
fn is_start_line(line: &str) -> bool {
    line.trim_end().ends_with(WSL_SENTINEL)
}

/// The version probe run inside WSL, with the CLI name quoted like any argument.
/// It ends the shell with the CLI's exit status: a further prompt could print
/// on stdout, where it would pass for the CLI's version line.
fn version_script(name: &str) -> String {
    format!(
        "{}{} --version </dev/null; exit \"$?\"",
        start_marker(),
        shell_escape(name)
    )
}

/// Whether a version probe's stdout holds a line from the CLI after the
/// marker. Exit status 0 alone is not enough: a shell that ran nothing, or a
/// CLI that printed nothing, also exits 0.
fn has_version_line(stdout: &[u8]) -> bool {
    let stdout = String::from_utf8_lossy(stdout);
    let mut lines = stdout.lines();
    lines.any(is_start_line) && lines.any(|line| !line.trim().is_empty())
}

/// The command that runs the CLI `name` from the Windows PATH.
pub(super) fn native_command(name: &str) -> std::process::Command {
    #[cfg(windows)]
    if let Some(path) = std::env::var_os("PATH") {
        return native_command_in(name, &path);
    }
    std::process::Command::new(name)
}

/// `native_command` for the PATH value `path`.
///
/// `Command::new(name)` finds only `name.exe`, but npm installs a CLI as a
/// `name.cmd` batch file. That would have to run through `cmd.exe`, which
/// parses the command line again: `&`, `|` and `%VAR%` in an argument act, and
/// an argument cannot hold a line break -- Claude's system prompt is one
/// argument of many lines. So the batch file is read instead, and what it
/// runs is started directly with the same arguments.
#[cfg(windows)]
fn native_command_in(name: &str, path: &std::ffi::OsStr) -> std::process::Command {
    for dir in std::env::split_paths(path) {
        if dir.join(format!("{name}.exe")).is_file() {
            break;
        }
        let shim = dir.join(format!("{name}.cmd"));
        if !shim.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&shim).unwrap_or_default();
        if let Some(cmd) = npm_shim_command(&text, &dir) {
            return cmd;
        }
        tracing::warn!("{name}.cmd is on PATH, but what it runs could not be read from it");
        break;
    }
    std::process::Command::new(name)
}

/// What an npm batch file in `dir` runs, as a command to which the caller's
/// arguments are appended. Its last line is either `"%dp0%\<program>" %*`, or
/// `"%_prog%" "%dp0%\<script>" %*` where `_prog` is the interpreter beside the
/// batch file when there is one, else the one on PATH. Any other shape is
/// `None`: it is not run.
#[cfg(windows)]
fn npm_shim_command(shim: &str, dir: &std::path::Path) -> Option<std::process::Command> {
    let last = shim.lines().map(str::trim).rfind(|line| !line.is_empty())?;
    let (before, target) = last
        .strip_suffix("%*")?
        .trim_end()
        .strip_suffix('"')?
        .rsplit_once("\"%dp0%\\")?;
    if target.contains(['"', '%']) {
        return None;
    }
    let target = dir.join(target);
    let before = before.trim();
    if before.is_empty() || before == "@" {
        return Some(std::process::Command::new(target));
    }
    if !before.ends_with("\"%_prog%\"") {
        return None;
    }
    let prog = shim.lines().find_map(|line| {
        line.trim()
            .strip_prefix("SET \"_prog=")?
            .strip_suffix('"')
            .filter(|prog| !prog.contains(['%', '\\', '/']))
    })?;
    let local = dir.join(format!("{prog}.exe"));
    let mut cmd = if local.is_file() {
        std::process::Command::new(local)
    } else {
        std::process::Command::new(prog)
    };
    cmd.arg(target);
    Some(cmd)
}

/// Check if a CLI tool is available, first natively on the Windows PATH (an
/// `.exe`, or an npm install: see `native_command_in`), then inside WSL, using
/// `bash -lis`.
///
/// Both `-l` and `-i` are required, and each was measured from the running
/// launcher: `-i` sources `.bashrc`, where nvm puts Codex (plain `-lc` made
/// Codex undetectable), and `-l` sources the profile, where `~/.local/bin` is
/// added -- without it Claude reported "Not found" on a machine that has it
/// installed. The script reaches that bash through `wsl_bash`, so no other
/// shell parses it first. See `WSL_SENTINEL` for how the interactive shell's
/// banner output is kept out of the model stream.
fn detect_cli(name: &str, limit: std::time::Duration) -> CliMode {
    let native = output_within(windowless(native_command(name).arg("--version")), "", limit)
        .is_some_and(|out| out.status.success());
    if native {
        return CliMode::Native;
    }

    let script = wsl_stdin(&version_script(name));
    let wsl = output_within(windowless(&mut wsl_bash()), &script, limit)
        .is_some_and(|out| out.status.success() && has_version_line(&out.stdout));
    if wsl {
        return CliMode::Wsl;
    }

    CliMode::Unavailable
}

/// Detect both CLIs and resolve the Codex working directory in one pass.
///
/// Codex without a usable workdir is reported `Unavailable`: the binary is
/// there but cannot answer, and offering it anyway surfaces as a bare "No such
/// file or directory" from the CLI long after the user picked the provider.
/// `local_data` is the app's local data folder, which holds the workdir of a
/// Codex on the Windows PATH; `None` leaves that Codex unavailable.
pub(crate) fn detect_all(local_data: Option<&std::path::Path>) -> CliConfig {
    detect_named("claude", "codex", super::DETECT_TIMEOUT, local_data)
}

/// `detect_all` for the CLIs named `claude` and `codex`, giving each child it
/// starts at most `limit`.
fn detect_named(
    claude: &str,
    codex: &str,
    limit: std::time::Duration,
    local_data: Option<&std::path::Path>,
) -> CliConfig {
    let claude = detect_cli(claude, limit);
    let detected_codex = detect_cli(codex, limit);
    let workdir = ensure_codex_workdir(detected_codex, limit, local_data);
    let (codex, codex_workdir) = workdir.map_or_else(
        || (CliMode::Unavailable, String::new()),
        |dir| (detected_codex, dir),
    );
    CliConfig {
        claude,
        codex,
        codex_workdir,
    }
}

/// Codex requires a git directory -- ensure a workdir with `git init` exists.
///
/// `None` means no usable directory: the caller must then treat Codex as
/// unavailable rather than spawn it with a path that does not exist, which the
/// CLI reports only as a bare "No such file or directory".
fn ensure_codex_workdir(
    mode: CliMode,
    limit: std::time::Duration,
    local_data: Option<&std::path::Path>,
) -> Option<String> {
    if mode == CliMode::Unavailable {
        return None;
    }
    if mode == CliMode::Wsl {
        // Under the user's home, not shared /tmp. Codex reads instruction files
        // (AGENTS.md) from its working directory, and a fixed
        // `/tmp/aigc-codex-workdir` can be pre-created by any other local user
        // -- the `[ -d dir/.git ]` guard then no-ops and every Codex answer is
        // steered by their file. `-s read-only` blocks writes, not reads.
        //
        // The path is interpolated from `wsl_home`, never written as `$HOME`.
        // Under the old `wsl.exe --` form the user's default shell expanded
        // `$HOME` before bash ran -- which is why an `export HOME=...` in the
        // same script did not help -- so this resolved to "" and Codex died on
        // a missing directory. `wsl_bash` uses `--exec`, which removes that shell.
        let home = wsl_home(limit)?;
        let dir = format!("{home}/.cache/{CODEX_WORKDIR}");
        let quoted = shell_escape(&dir);
        let script = format!(
            "mkdir -p {quoted} && chmod 700 {quoted} && \
             {{ [ -d {quoted}/.git ] || git -C {quoted} init >/dev/null; }}"
        );
        // `windowless`, not `silent`: `silent` discards stderr, and a failure
        // here must say why -- otherwise the only symptom is Codex exiting with
        // "No such file or directory" long afterwards.
        let out = output_within(windowless(&mut wsl_bash()), &wsl_stdin(&script), limit)?;
        if !out.status.success() {
            tracing::warn!(
                "Preparing the Codex workdir {dir} failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
            return None;
        }
        return Some(dir);
    }

    // In the user's own app folder for the same reason: `TEMP` can be a
    // folder shared by every account (`C:\Temp`), where another user could
    // pre-create the workdir and its AGENTS.md.
    let Some(local_data) = local_data else {
        tracing::warn!("Codex has no workdir: the app's local data folder is unknown");
        return None;
    };
    let dir = local_data.join(CODEX_WORKDIR);
    if !dir.exists() {
        crate::util::log_if_err("create the Codex workdir", std::fs::create_dir_all(&dir));
        let init = output_within(
            windowless(
                std::process::Command::new("git")
                    .args(["init"])
                    .current_dir(&dir),
            ),
            "",
            limit,
        );
        if !init.is_some_and(|out| out.status.success()) {
            tracing::warn!("git init of the Codex workdir failed");
        }
    }
    if dir.is_dir() {
        Some(dir.to_string_lossy().into_owned())
    } else {
        tracing::warn!("Codex workdir {} could not be created", dir.display());
        None
    }
}

/// Validate a model name: ASCII alphanumeric + hyphens, dots, underscores.
fn validate_model_name(model: &str) -> Result<(), String> {
    if model.is_empty() || model.len() > 128 {
        return Err("Invalid model name.".to_owned());
    }
    if !model
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
    {
        return Err("Invalid model name.".to_owned());
    }
    Ok(())
}

/// Append `msg` to a prompt as `[role]: content`.
fn push_turn(prompt: &mut String, msg: &ChatMessage) {
    prompt.push('[');
    prompt.push_str(&msg.role);
    prompt.push_str("]: ");
    prompt.push_str(&msg.content);
}

fn build_claude_input(messages: &[ChatMessage], screenshot: Option<&str>) -> String {
    // Collect all messages into a single user turn. Claude stream-json expects
    // one user message; conversation history is concatenated as text context.
    let mut combined_text = String::new();
    for msg in messages {
        if !combined_text.is_empty() {
            combined_text.push('\n');
        }
        push_turn(&mut combined_text, msg);
    }

    let mut content_parts = vec![serde_json::json!({
        "type": "text",
        "text": combined_text,
    })];

    if let Some(data) = screenshot {
        content_parts.push(serde_json::json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": "image/png",
                "data": data,
            }
        }));
    }

    let input_msg = serde_json::json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": content_parts,
        },
        "parent_tool_use_id": null,
        "session_id": null,
    });

    let mut out = serde_json::to_string(&input_msg).unwrap_or_else(|e| {
        tracing::error!("Failed to serialize Claude input: {e}");
        String::new()
    });
    out.push('\n');
    out
}

fn build_codex_input(system_prompt: &str, messages: &[ChatMessage]) -> String {
    let mut text = String::new();
    if !system_prompt.is_empty() {
        text.push_str(system_prompt);
        text.push_str("\n\n");
    }
    for msg in messages {
        push_turn(&mut text, msg);
        text.push('\n');
    }
    text
}

/// Claude's web search, the one tool a request may ask for.
const CLAUDE_SEARCH: &str = "WebSearch";
/// The step `CLAUDE_SEARCH` itself takes at the provider.
const CLAUDE_SEARCH_STEP: &str = "web_search";
/// How Claude's search begins the sentence that stands in for its pages.
const CLAUDE_SEARCH_FAILED: &str = "Web search error:";
/// The permission mode every Claude request asks for.
const CLAUDE_MODE: &str = "dontAsk";

/// What Claude has sent so far.
#[derive(PartialEq, Eq)]
enum Heard {
    Nothing,
    /// Frames, but not yet `init`.
    Frames,
    Init,
}

/// Reads Claude's stream-json. The arguments keep Claude from acting; this
/// notices when one of them did not take. Claude reports its tools and its
/// mode in an `init` frame before anything else.
struct ClaudeParser {
    request_id: u64,
    search: bool,
    heard: Heard,
    /// Text of an earlier message is on screen.
    shown: bool,
    /// A new message began after it.
    apart: bool,
    found: SearchFindings,
}

impl ClaudeParser {
    fn new(request_id: u64, search: bool) -> Self {
        Self {
            request_id,
            search,
            heard: Heard::Nothing,
            shown: false,
            apart: false,
            found: SearchFindings::default(),
        }
    }

    fn stop(&self, guard: &Guard) -> String {
        tracing::warn!("{}", guard_line(self.request_id, "Claude", guard));
        guard.message()
    }

    /// Check what Claude says it runs with: another mode ends the request, a
    /// tool or server nobody asked for is only logged, as the arguments and
    /// the mode still keep it from being used.
    fn init(&mut self, frame: &serde_json::Value) -> Option<Parsed> {
        use serde_json::Value;
        let list = |key| frame.get(key).and_then(Value::as_array);
        let mode = frame.get("permissionMode").and_then(Value::as_str);
        let mode = mode.unwrap_or_default();
        if self.heard != Heard::Init {
            self.heard = Heard::Init;
            let tools = list("tools").map_or(0, Vec::len);
            let asked = list("tools")
                .is_some_and(|tools| self.search && tools.iter().any(|tool| tool == CLAUDE_SEARCH));
            let servers = list("mcp_servers").map_or(0, Vec::len);
            let asked_for = asked.then_some(CLAUDE_SEARCH);
            let line = surface_line(self.request_id, tools, asked_for, servers, mode);
            if tools > usize::from(asked) || servers > 0 {
                tracing::warn!("{line}");
            } else {
                tracing::info!("{line}");
            }
        }
        (mode != CLAUDE_MODE).then(|| Parsed::Error(self.stop(&Guard::Mode(mode.to_owned()))))
    }

    /// The first tool `frame` uses that this request did not ask for.
    fn unasked_tool(&self, frame: &serde_json::Value, nested: bool) -> Option<String> {
        use serde_json::Value;
        let asked = if nested {
            CLAUDE_SEARCH_STEP
        } else {
            CLAUDE_SEARCH
        };
        let whole = frame
            .pointer("/message/content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        whole
            .chain(frame.pointer("/event/content_block"))
            .filter(|block| {
                // `tool_use`, and what runs at the provider: `server_tool_use`.
                let kind = block.get("type").and_then(Value::as_str);
                kind.is_some_and(|kind| kind.ends_with("tool_use"))
            })
            .map(|block| block.get("name").and_then(Value::as_str))
            .find(|name| !self.search || *name != Some(asked))
            .map(|name| name.unwrap_or_default().to_owned())
    }

    /// Keep what a whole frame tells of the search: the query Claude asked for,
    /// or the pages it was given. A failed search mostly comes as a sentence
    /// among the results.
    fn note_search(&mut self, frame: &serde_json::Value) {
        use serde_json::Value;
        let list = |path| {
            let list = frame.pointer(path).and_then(Value::as_array);
            list.into_iter().flatten()
        };
        for block in list("/message/content") {
            let is = |key, word| block.get(key).and_then(Value::as_str) == Some(word);
            if is("type", "tool_use") && is("name", CLAUDE_SEARCH) {
                if let Some(query) = block.pointer("/input/query").and_then(Value::as_str) {
                    self.found.add_query(query);
                }
            } else if block.get("is_error").and_then(Value::as_bool) == Some(true) {
                self.found.failed = true;
            }
        }
        for result in list("/tool_use_result/results") {
            if let Some(text) = result.as_str() {
                self.found.failed |= text.starts_with(CLAUDE_SEARCH_FAILED);
            }
            let pages = result.get("content").and_then(Value::as_array);
            for page in pages.into_iter().flatten() {
                self.found.add_page(page);
            }
        }
    }

    /// The answer text of a `stream_event` frame. A searching answer comes in
    /// several messages, which start their own paragraph.
    fn text(&mut self, frame: &serde_json::Value) -> Option<Parsed> {
        use serde_json::Value;
        let text_of = |path| frame.pointer(path).and_then(Value::as_str);
        if text_of("/event/type") == Some("message_start") {
            self.apart = self.search && self.shown;
        }
        if text_of("/event/delta/type")? != "text_delta" {
            return None;
        }
        let text = text_of("/event/delta/text")?;
        let gap = if self.apart { "\n\n" } else { "" };
        (self.shown, self.apart) = (true, false);
        Some(Parsed::Text(format!("{gap}{text}")))
    }
}

impl StreamParser for ClaudeParser {
    fn line(&mut self, line: &str) -> Option<Parsed> {
        use serde_json::Value;
        let frame: Value = serde_json::from_str(line).ok()?;
        let kind = frame.get("type")?.as_str()?;
        if self.heard == Heard::Nothing {
            self.heard = Heard::Frames;
        }
        match kind {
            "system" => {
                let subtype = frame.get("subtype").and_then(Value::as_str);
                return (subtype == Some("init"))
                    .then(|| self.init(&frame))
                    .flatten();
            }
            // Claude's own reason, also when it failed before `init`.
            "result" => {
                if let Some(message) = claude_result_error(&frame) {
                    return Some(Parsed::Error(message));
                }
            }
            "stream_event" | "assistant" | "user" => {}
            _ => return None,
        }
        if self.heard != Heard::Init {
            return Some(Parsed::Error(self.stop(&Guard::BeforeInit)));
        }
        let nested = frame
            .get("parent_tool_use_id")
            .is_some_and(|id| !id.is_null());
        if let Some(tool) = self.unasked_tool(&frame, nested) {
            return Some(Parsed::Error(self.stop(&Guard::Tool(tool))));
        }
        // A nested step repeats what the search itself reports.
        if nested {
            return None;
        }
        if kind == "stream_event" {
            return self.text(&frame);
        }
        if self.search {
            self.note_search(&frame);
        }
        None
    }

    fn end(&mut self, clean: bool) -> Option<String> {
        // One that failed says why on stderr; one that said nothing at all is
        // told apart by the caller.
        (clean && self.heard == Heard::Frames).then(|| self.stop(&Guard::NoInit))
    }

    fn found(&mut self) -> SearchFindings {
        std::mem::take(&mut self.found)
    }
}

/// The message of a Claude CLI `result` frame that reports an error, or `None`
/// when the frame reports success.
///
/// A frame is an error when `is_error` is true or its `subtype` starts with
/// `error`. The CLI writes its reason to `result` or `errors`; the HTTP status
/// or the subtype stands in only when neither carries text.
fn claude_result_error(frame: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    let subtype = frame.get("subtype").and_then(Value::as_str);
    let is_error = frame.get("is_error").and_then(Value::as_bool) == Some(true)
        || subtype.is_some_and(|subtype| subtype.starts_with("error"));
    if !is_error {
        return None;
    }
    let result = frame
        .get("result")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned);
    let errors = || {
        let list = frame.get("errors").and_then(Value::as_array)?;
        let texts: Vec<&str> = list
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .collect();
        (!texts.is_empty()).then(|| texts.join("; "))
    };
    let status = || {
        let status = frame.get("api_error_status").and_then(Value::as_u64)?;
        Some(format!("Claude CLI error (HTTP {status})"))
    };
    let named = || {
        let subtype = subtype.filter(|subtype| !subtype.is_empty() && *subtype != "success")?;
        Some(format!("Claude CLI error ({subtype})"))
    };
    let message = result
        .or_else(errors)
        .or_else(status)
        .or_else(named)
        .unwrap_or_else(|| "Claude CLI returned an error without a message".to_owned());
    Some(
        message
            .chars()
            .take(super::gemini::MAX_ERROR_MESSAGE_CHARS)
            .collect(),
    )
}

/// The steps by which Codex would act on the PC or hand work on. Its
/// arguments turn all of them off; one that starts anyway ends the request.
const CODEX_ACTS: [&str; 5] = [
    "command_execution",
    "file_change",
    "mcp_tool_call",
    "collab_tool_call",
    "sub_agent_activity",
];
/// A step newer versions report by the name of its `tool` alone, whether it is
/// one of `CODEX_ACTING_TOOLS`, of `CODEX_HARMLESS_TOOLS`, or new.
const CODEX_TOOL: &str = "tool_call";
/// The tools that by themselves touch nothing on the PC. Most models take
/// every step, a search included, inside a script (`exec`, `wait`); what the
/// script does is reported as steps of their own. A namespace is written
/// before the name without a break (`clock`, `message_user`).
const CODEX_HARMLESS_TOOLS: [&str; 15] = [
    "exec",
    "wait",
    "update_plan",
    "tool_search",
    "sleep",
    "clocksleep",
    "clockcurr_time",
    "new_context",
    "get_context_remaining",
    "request_user_input",
    "message_userrequest_user_input",
    "request_user_input_async",
    "message_userrequest_user_input_async",
    "send_message_to_user_async",
    "message_usersend_message_to_user_async",
];
/// The tools known to act: they run or feed a command, change a file, open a
/// picture, draw or search. Any other name ends the request too, but as one
/// only an update of this app can judge.
const CODEX_ACTING_TOOLS: [&str; 7] = [
    "exec_command",
    "write_stdin",
    "local_shell",
    "apply_patch",
    "view_image",
    "image_generation",
    CODEX_SEARCH_TOOL,
];
/// Codex's web search as a tool: a search that failed before it began.
const CODEX_SEARCH_TOOL: &str = "webrun";
/// Codex's web search step.
const CODEX_SEARCH: &str = "web_search";
/// The other steps an answer may hold. `error` is a warning, such as one about
/// a setting: an answer goes on after it.
const CODEX_HARMLESS: [&str; 4] = ["agent_message", "reasoning", "todo_list", "error"];

/// What becomes of a step whose kind this build does not know.
#[derive(Debug, PartialEq, Eq)]
enum UnknownStep {
    /// It is logged, and the answer goes on.
    Log,
    /// One was logged, which is enough for a request.
    Logged,
    /// It ends the request: Codex runs without one of `CODEX_SWITCHES`, and
    /// what that switch held back may come under a new name.
    Stop,
}

/// Reads the events of `codex exec --json`. Only the last message of the turn
/// is the answer, and only once the turn has ended: the ones before it say
/// what Codex is about to do.
struct CodexParser {
    request_id: u64,
    search: bool,
    /// The newest message, until the turn ends.
    message: Option<String>,
    answered: bool,
    /// The newest `error` event: maybe the end, maybe a retry's notice.
    error: Option<String>,
    unknown_step: UnknownStep,
    found: SearchFindings,
}

impl CodexParser {
    fn new(request_id: u64, search: bool) -> Self {
        Self {
            request_id,
            search,
            message: None,
            answered: false,
            error: None,
            unknown_step: UnknownStep::Log,
            found: SearchFindings::default(),
        }
    }

    /// Codex's own reason as the user sees it, logged as well.
    fn failed(&self, reason: &str) -> String {
        let message = cut_chars(
            &format!("Codex CLI failed: ERROR: {reason}"),
            super::gemini::MAX_ERROR_MESSAGE_CHARS,
        );
        tracing::warn!("Request {}: {message}", self.request_id);
        message
    }

    /// What a `CODEX_TOOL` step ends the request with; none if its tool is no
    /// act.
    fn tool_guard(&self, item: &serde_json::Value) -> Option<Guard> {
        let tool = item.get("tool").and_then(serde_json::Value::as_str);
        let tool = tool.unwrap_or_default();
        if CODEX_HARMLESS_TOOLS.contains(&tool) || (self.search && tool == CODEX_SEARCH_TOOL) {
            None
        } else if CODEX_ACTING_TOOLS.contains(&tool) {
            Some(Guard::Step(CODEX_TOOL))
        } else {
            Some(Guard::NewTool)
        }
    }

    /// Keep what a finished search tells. The `query` of a step that opened or
    /// read a page is its address, and that of several queries only the first.
    fn note_search(&mut self, item: &serde_json::Value) {
        use serde_json::Value;
        let list = |path| {
            let list = item.pointer(path).and_then(Value::as_array);
            list.into_iter().flatten()
        };
        let text_of = |path| item.pointer(path).and_then(Value::as_str);
        let mut queries = list("/action/queries").filter_map(Value::as_str).peekable();
        if queries.peek().is_some() {
            queries.for_each(|query| self.found.add_query(query));
        } else if !matches!(text_of("/action/type"), Some("open_page" | "find_in_page")) {
            self.found.add_query(text_of("/query").unwrap_or_default());
        }
        list("/results").for_each(|page| self.found.add_page(page));
    }

    /// A step, read loosely: its other fields differ between versions, and one
    /// version writes `id` twice.
    fn item(&mut self, item: &serde_json::Value, completed: bool) -> Option<Parsed> {
        use serde_json::Value;
        let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
        let known = [CODEX_SEARCH, CODEX_TOOL].contains(&kind) || CODEX_HARMLESS.contains(&kind);
        let guard = if kind == CODEX_TOOL {
            self.tool_guard(item)
        } else {
            CODEX_ACTS
                .into_iter()
                .chain((!self.search).then_some(CODEX_SEARCH))
                .find(|act| *act == kind)
                .map(Guard::Step)
                .or_else(|| {
                    (!known && self.unknown_step == UnknownStep::Stop).then_some(Guard::NewTool)
                })
        };
        if let Some(guard) = guard {
            tracing::warn!("{}", guard_line(self.request_id, "Codex", &guard));
            return Some(Parsed::Error(guard.message()));
        }
        if kind == "agent_message" && completed {
            self.message = item.get("text").and_then(Value::as_str).map(str::to_owned);
        }
        if kind == CODEX_SEARCH && completed {
            self.note_search(item);
        }
        if kind == CODEX_TOOL && completed {
            let tool = item.get("tool").and_then(Value::as_str);
            self.found.failed |= tool == Some(CODEX_SEARCH_TOOL);
        }
        if !known && self.unknown_step == UnknownStep::Log {
            self.unknown_step = UnknownStep::Logged;
            tracing::info!("{}", unknown_step_line(self.request_id, "Codex"));
        }
        None
    }
}

impl StreamParser for CodexParser {
    fn line(&mut self, line: &str) -> Option<Parsed> {
        use serde_json::Value;
        let event: Value = serde_json::from_str(line).ok()?;
        let text_of = |path| event.pointer(path).and_then(Value::as_str);
        match text_of("/type")? {
            kind @ ("item.started" | "item.updated" | "item.completed") => {
                self.item(event.get("item")?, kind == "item.completed")
            }
            "turn.completed" => {
                let text = self.message.take()?;
                self.answered = true;
                Some(Parsed::Text(text))
            }
            "turn.failed" => {
                let reason = text_of("/error/message").unwrap_or("the turn failed");
                Some(Parsed::Error(self.failed(reason)))
            }
            "error" => {
                self.error = text_of("/message").map(str::to_owned);
                None
            }
            _ => None,
        }
    }

    fn end(&mut self, clean: bool) -> Option<String> {
        if clean && self.answered {
            return None;
        }
        self.error.take().map(|reason| self.failed(&reason))
    }

    fn found(&mut self) -> SearchFindings {
        std::mem::take(&mut self.found)
    }
}

/// A new screenshot file name in `dir`.
fn shot_path(dir: &std::path::Path) -> std::path::PathBuf {
    temp_path(dir, "aigc-shot", "png")
}

/// A new file name in `dir`, `<stem>-<pid>-<nanos>.<ext>`. It has to be
/// unique, not secret: the directory belongs to this user and this app.
fn temp_path(dir: &std::path::Path, stem: &str, ext: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    dir.join(format!("{stem}-{}-{nanos}.{ext}", std::process::id()))
}

/// A file written to disk for one CLI request: a screenshot for Codex, or the
/// prompt a CLI in WSL reads. Dropping it deletes the file, so it lives
/// exactly as long as the request's future.
#[derive(Debug)]
struct TempFile {
    path: std::path::PathBuf,
}

impl TempFile {
    /// Write `bytes` to a new file at exactly `path`. Fails if anything already
    /// exists there, so an existing file is never written through. The file is
    /// closed before this returns.
    fn create(path: std::path::PathBuf, bytes: &[u8]) -> Result<Self, String> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| format!("could not create the file: {e}"))?;
        let written = std::io::Write::write_all(&mut file, bytes);
        drop(file);
        // From here the guard owns the file, so a failed write removes it.
        let temp = Self { path };
        written.map_err(|e| format!("could not write the file: {e}"))?;
        Ok(temp)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        match std::fs::remove_file(&self.path) {
            // The WSL script deletes its prompt file itself.
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!("Could not delete a CLI request file: {e}");
            }
            _ => {}
        }
    }
}

const CODEX_SHOT_FAILED: &str = "The screenshot could not be handed to Codex; nothing was sent.";

/// The file Codex reads `png` from, written into `dir`. No screenshot is no
/// file; a screenshot with no folder, or one that cannot be written, is an
/// error: the request must not go out without the image the user asked for.
fn codex_shot(
    dir: Option<&std::path::Path>,
    png: Option<&[u8]>,
) -> Result<Option<TempFile>, String> {
    let Some(png) = png else {
        return Ok(None);
    };
    let dir = dir.ok_or_else(|| CODEX_SHOT_FAILED.to_owned())?;
    TempFile::create(shot_path(dir), png)
        .map(Some)
        .map_err(|e| {
            tracing::warn!("Codex screenshot could not be written: {e}");
            CODEX_SHOT_FAILED.to_owned()
        })
}

/// Delete every regular file in the shots directory: leftovers of a crash, a
/// failed delete or a killed process. Returns how many were removed; a missing
/// directory removes none.
pub(crate) fn sweep_shots(dir: &std::path::Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        match std::fs::remove_file(entry.path()) {
            Ok(()) => removed += 1,
            Err(e) => tracing::warn!("Could not delete a leftover screenshot: {e}"),
        }
    }
    removed
}

/// Codex's arguments, the same in both modes but for the image, which the WSL
/// script adds itself. The prompt goes on stdin, never as an argument, and the
/// `=` form keeps the image path bound to its flag. `--ephemeral` keeps the
/// prompt, the history and the screenshot out of Codex's own session files.
/// `--disable shell_tool` takes away the tool that runs commands, and
/// `--ignore-user-config` skips the user's Codex config file (MCP servers,
/// model, effort), so Codex answers with its own default model. That nothing
/// waits for an approval is said as a setting: `exec` ignores the `-a` flag.
///
/// `web_search=disabled` has to be said: without it Codex searches when it
/// likes. With `search` it is `cached`: the search is answered from the
/// provider's index, which is asked not to open pages, so a hostile page is
/// less able to have the chat sent to an address it names. The
/// `CODEX_SWITCHES` follow, without those in `refused`. `--json` reports every
/// step, not only the answer (`CodexParser`).
fn codex_args(work_dir: &str, image: Option<&str>, refused: &[&str], search: bool) -> Vec<String> {
    let web_search = if search {
        "web_search=cached"
    } else {
        "web_search=disabled"
    };
    let mut args = [
        "-c",
        "approval_policy=never",
        "-s",
        "read-only",
        "--disable",
        "shell_tool",
        "-c",
        web_search,
    ]
    .map(str::to_owned)
    .to_vec();
    for name in CODEX_SWITCHES {
        if !refused.contains(&name) {
            args.extend(["-c".to_owned(), format!("{name}=false")]);
        }
    }
    args.extend(
        [
            "-C",
            work_dir,
            "exec",
            "--skip-git-repo-check",
            "--ephemeral",
            "--ignore-user-config",
            "--json",
        ]
        .map(str::to_owned),
    );
    if let Some(image) = image {
        args.push(format!("--image={image}"));
    }
    args
}

/// The Codex command `wsl_run_script` runs: `codex_args`, each one quoted.
fn codex_wsl_script(work_dir: &str, refused: &[&str], search: bool) -> String {
    format!(
        "codex {}",
        quoted(&codex_args(work_dir, None, refused, search))
    )
}

/// `args` as part of a shell command line, each one quoted.
fn quoted(args: &[String]) -> String {
    let args: Vec<String> = args.iter().map(|arg| shell_escape(arg)).collect();
    args.join(" ")
}

/// The switch Codex says it does not know, if it is one that may be left out.
/// It checks its settings before it reads the prompt, names the first unknown
/// one and ends. Only that sentence counts: a warning, or the error of a
/// request that did go out, may name a switch too.
///
/// One it says without the name: under `agents` an unknown setting is read as
/// one of the user's own agents, so a config error there is `AGENTS_SWITCH`.
fn refused_switch(stderr_tail: &[String]) -> Option<&'static str> {
    let mut lines = stderr_tail.iter().map(|line| line.trim());
    if lines
        .clone()
        .any(|line| line.starts_with("Error loading config.toml:"))
        && lines.clone().any(|line| line == "in `agents`")
    {
        return Some(AGENTS_SWITCH);
    }
    let named = lines.find_map(|line| {
        let rest = line.strip_prefix("Error: unknown configuration field `")?;
        rest.split_once('`').map(|(name, _)| name)
    })?;
    CODEX_SWITCHES.into_iter().find(|name| *name == named)
}

/// The script `wsl_bash` runs for one request: `cli`, a command line with
/// each word quoted, reading its prompt from the file at the Windows path
/// `prompt` -- never from stdin, which is the script itself -- and with an
/// image, `--image=` the file at the Windows path `image`. `wslpath` turns
/// each path into a Linux one; if that fails, the CLI does not start and the
/// script prints `WSL_PATH_UNMAPPED` on stderr after `wslpath`'s own message.
/// The prompt file is deleted as soon as the CLI ends.
fn wsl_run_script(cli: &str, prompt: &str, image: Option<&str>) -> String {
    let unmapped = format!("|| {{ printf '\\n%s\\n' {WSL_PATH_UNMAPPED} >&2; exit 1; }}; ");
    let (img, flag) = image.map_or_else(
        || (String::new(), ""),
        |image| {
            (
                format!("img=$(wslpath -u {}) {unmapped}", shell_escape(image)),
                " --image=\"$img\"",
            )
        },
    );
    format!(
        "f=$(wslpath -u {}) {unmapped}{img}{}{cli}{flag} < \"$f\"; s=$?; rm -f -- \"$f\"; exit \"$s\"",
        shell_escape(prompt),
        start_marker(),
    )
}

/// Claude's arguments, the same in both modes. The prompt goes on stdin.
///
/// Sage only wants text back, so the child runs without the user's setup:
/// `--tools ''` offers no built-in tool, or with `search` only the web search,
/// which `--allowedTools` lets run unasked; `--disallowedTools mcp__*` denies the
/// tools of any MCP server, which `--tools` does not cover, `--safe-mode` skips
/// their CLAUDE.md, plugins, hooks, skills and MCP servers,
/// `--strict-mcp-config` drops every MCP server not named here (none is),
/// `--permission-mode dontAsk` denies instead of asking, and
/// `--no-session-persistence` keeps the conversation off disk.
pub(super) fn claude_args(model: &str, system_prompt: &str, search: bool) -> Vec<String> {
    let tools: &[&str] = if search {
        &["--tools", CLAUDE_SEARCH, "--allowedTools", CLAUDE_SEARCH]
    } else {
        &["--tools", ""]
    };
    let before = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
    ];
    let after = [
        "--disallowedTools",
        "mcp__*",
        "--no-session-persistence",
        "--safe-mode",
        "--strict-mcp-config",
        "--permission-mode",
        CLAUDE_MODE,
        "--model",
        model,
        "--system-prompt",
        system_prompt,
    ];
    [&before, tools, &after]
        .concat()
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// The script `wsl_bash` runs for Claude: `claude_args`, each one quoted, so
/// the empty `--tools` value stays a literal `''`.
fn claude_wsl_script(model: &str, system_prompt: &str, search: bool) -> String {
    format!(
        "claude {}",
        quoted(&claude_args(model, system_prompt, search))
    )
}

/// Stream a Claude response by spawning the Claude CLI in stream-json mode.
/// In WSL the prompt goes through a file in `files_dir` (see `run_in_wsl`).
pub(super) async fn stream_claude<F>(
    clis: &Clis,
    model: &str,
    system_prompt: &str,
    messages: &[ChatMessage],
    screenshot: Option<&str>,
    files_dir: Option<&std::path::Path>,
    on_chunk: F,
) -> Result<SearchFindings, String>
where
    F: FnMut(String) -> Result<(), String> + Send,
{
    if !clis.found.claude.is_available() {
        return Err("Claude CLI is not available on this system.".to_owned());
    }
    validate_model_name(model)?;

    let run = CliRun::plain("Claude", build_claude_input(messages, screenshot));
    let parser = ClaudeParser::new(clis.request_id, clis.search);
    if clis.found.claude == CliMode::Wsl {
        let claude = claude_wsl_script(model, system_prompt, clis.search);
        return run_in_wsl(&claude, None, files_dir, run, on_chunk, parser)
            .await?
            .answered("Claude");
    }
    let mut cmd = Command::from((clis.native)("claude"));
    cmd.args(claude_args(model, system_prompt, clis.search));
    run_to_end(&mut cmd, run, on_chunk, parser)
        .await?
        .answered("Claude")
}

/// Run `cli`, a command line with each word quoted, inside WSL through
/// `wsl_run_script`. The prompt (`run.input`) is written to a file in
/// `files_dir` that the CLI reads, so the shell's stdin carries only the
/// script; the file is gone when this future ends, however it ends. Without
/// a folder, or when the file cannot be written, nothing is sent.
async fn run_in_wsl<F, P>(
    cli: &str,
    image: Option<&str>,
    files_dir: Option<&std::path::Path>,
    mut run: CliRun<'_>,
    on_chunk: F,
    parser: P,
) -> Result<Ended, String>
where
    F: FnMut(String) -> Result<(), String> + Send,
    P: StreamParser,
{
    let label = run.label;
    let prompt = files_dir
        .ok_or_else(|| "there is no folder for it".to_owned())
        .and_then(|dir| {
            TempFile::create(temp_path(dir, "aigc-prompt", "txt"), run.input.as_bytes())
        })
        .map_err(|e| {
            tracing::warn!("{label} prompt file could not be written: {e}");
            format!("The question could not be handed to {label} in WSL; nothing was sent.")
        })?;
    let script = wsl_run_script(cli, &prompt.path.to_string_lossy(), image);
    run.script = Some(wsl_stdin(&script));
    run.skip_until = Some(WSL_SENTINEL);
    let result = run_to_end(&mut Command::from(wsl_bash()), run, on_chunk, parser).await;
    // Only now may the file go: the CLI reads it while `run_to_end` runs.
    drop(prompt);
    result
}

/// Stream a Codex response by spawning the Codex CLI in `exec` mode.
///
/// `png` is a screenshot to show Codex, written as a file into `shots_dir`
/// here and deleted when this future ends, however it ends: answer, error,
/// timeout, Stop or a newer request. When the file cannot be written (or there
/// is no folder) the request ends with an error before Codex is spawned. In
/// WSL the prompt goes through a file in `shots_dir` too (see `run_in_wsl`).
///
/// A Codex that refuses one of the `CODEX_SWITCHES` is started again without
/// it. It had read nothing, so to the user this is still one request, under
/// the same total time limit and with the same screenshot file.
pub(super) async fn stream_codex<F>(
    clis: &Clis,
    system_prompt: &str,
    messages: &[ChatMessage],
    shots_dir: Option<&std::path::Path>,
    png: Option<&[u8]>,
    mut on_chunk: F,
) -> Result<SearchFindings, String>
where
    F: FnMut(String) -> Result<(), String> + Send,
{
    if !clis.found.codex.is_available() {
        return Err("Codex CLI is not available on this system.".to_owned());
    }

    let temp_shot = codex_shot(shots_dir, png)?;
    if temp_shot.is_some() {
        tracing::info!("Codex request: screenshot attached");
    }
    let image = temp_shot
        .as_ref()
        .map(|temp| temp.path.to_string_lossy().into_owned());

    let prompt = build_codex_input(system_prompt, messages);
    let result = loop {
        let refused = clis.refused.list();
        let run = CliRun::plain("Codex", prompt.clone());
        let image = image.as_deref();
        // Boxed: the future is large.
        let started = run_codex(clis, &refused, image, shots_dir, run, &mut on_chunk);
        let ended = match Box::pin(started).await {
            Ok(ended) => ended,
            Err(message) => break Err(message),
        };
        // Only a switch that was sent can be left out, so this ends.
        let Some(name) = ended
            .refused_switch()
            .filter(|name| !refused.contains(name))
        else {
            break ended.answered("Codex");
        };
        if clis.refused.add(name) {
            tracing::warn!("Codex does not know the setting {name}; leaving it out from now on");
        }
    };
    // Only now may the file go: Codex reads it while it runs.
    drop(temp_shot);
    result
}

/// Start Codex once, without the switches in `refused`, and read it to its end.
async fn run_codex<F>(
    clis: &Clis,
    refused: &[&str],
    image: Option<&str>,
    files_dir: Option<&std::path::Path>,
    run: CliRun<'_>,
    on_chunk: F,
) -> Result<Ended, String>
where
    F: FnMut(String) -> Result<(), String> + Send,
{
    let work_dir = clis.found.codex_workdir.as_str();
    let mut parser = CodexParser::new(clis.request_id, clis.search);
    if !refused.is_empty() {
        parser.unknown_step = UnknownStep::Stop;
    }
    if clis.found.codex == CliMode::Wsl {
        let codex = codex_wsl_script(work_dir, refused, clis.search);
        return run_in_wsl(&codex, image, files_dir, run, on_chunk, parser).await;
    }
    let mut cmd = Command::from((clis.native)("codex"));
    cmd.args(codex_args(work_dir, image, refused, clis.search));
    run_to_end(&mut cmd, run, on_chunk, parser).await
}

/// One CLI request as `run_to_end` drives it.
struct CliRun<'a> {
    /// The CLI's name in messages and the log.
    label: &'a str,
    /// The prompt: written to the child's stdin, which is then closed, unless
    /// `script` is set. Lines of it the child echoes to stderr are not kept.
    input: String,
    /// Written to stdin in place of `input`: the script a WSL shell runs.
    script: Option<String>,
    /// When set, stdout up to and including this marker line is skipped.
    skip_until: Option<&'a str>,
    /// How long the child may go without writing a line before it is ended.
    idle: std::time::Duration,
}

impl<'a> CliRun<'a> {
    /// A run that writes `input` to stdin, waits for no marker and uses the
    /// production idle limit.
    const fn plain(label: &'a str, input: String) -> Self {
        Self {
            label,
            input,
            script: None,
            skip_until: None,
            idle: super::REQUEST_TIMEOUT,
        }
    }
}

/// How a CLI ended, once its output was read to the end.
struct Ended {
    status: std::io::Result<std::process::ExitStatus>,
    /// The request's error as the stream told it (`StreamParser::end`).
    reported: Option<String>,
    /// What stdout held.
    streamed: Streamed,
    stderr_tail: Vec<String>,
    stderr_lines: usize,
    found: SearchFindings,
}

impl Ended {
    /// What the web search of the CLI `label` found, unless the request failed.
    fn answered(mut self, label: &str) -> Result<SearchFindings, String> {
        let found = std::mem::take(&mut self.found);
        self.outcome(label).map(|()| found)
    }

    /// The request's result, for the CLI `label`.
    fn outcome(self, label: &str) -> Result<(), String> {
        if let Some(message) = self.reported {
            return Err(message);
        }
        request_outcome(
            label,
            self.status,
            self.streamed == Streamed::Text,
            &self.stderr_tail,
            self.stderr_lines,
        )
    }

    /// The switch Codex refused to start with; none once it wrote any line to
    /// stdout, an event without text included: by then it may have asked.
    fn refused_switch(&self) -> Option<&'static str> {
        let failed = self.status.as_ref().is_ok_and(|status| !status.success());
        if failed && self.streamed == Streamed::Nothing {
            refused_switch(&self.stderr_tail)
        } else {
            None
        }
    }
}

/// Spawn a CLI child, write `input` to stdin, and stream parsed stdout lines to
/// `on_chunk`. stdin/stdout/stderr are driven concurrently in this one future so
/// that aborting the owning task drops the child; `kill_on_drop` then terminates
/// it, and on Windows its job ends every process it started. Note: in WSL mode
/// the direct child is `wsl.exe`, so this ends the relay but may orphan the
/// in-distro CLI process (a known limitation, same as before).
async fn run_to_end<F, P>(
    cmd: &mut Command,
    run: CliRun<'_>,
    mut on_chunk: F,
    mut parser: P,
) -> Result<Ended, String>
where
    F: FnMut(String) -> Result<(), String> + Send,
    P: StreamParser,
{
    let CliRun {
        label,
        input,
        script,
        skip_until,
        idle,
    } = run;
    pipe_and_tie(cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn {label} CLI: {e}"))?;
    // Held until this future ends, however it ends.
    #[cfg(windows)]
    let _tree = tree::start(&child, label)?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| format!("Failed to open {label} stdin."))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("Failed to open {label} stdout."))?;
    let stderr = child.stderr.take();

    let stdin_text = script.as_deref().unwrap_or(&input);
    let write_fut = async move {
        crate::util::log_if_err(
            "write the CLI prompt",
            stdin.write_all(stdin_text.as_bytes()).await,
        );
        crate::util::log_if_err("flush the CLI prompt", stdin.flush().await);
        // Dropping stdin closes the pipe so the CLI knows the input is complete.
        Ok::<(), String>(())
    };

    // Every line the child writes, on either pipe, is a sign of life: Codex
    // reports its steps long before the answer, which comes only at the end.
    let activity = tokio::sync::Notify::new();
    let idle_watch = async {
        while tokio::time::timeout(idle, activity.notified())
            .await
            .is_ok()
        {}
    };

    let stderr_fut = read_stderr_tail(stderr, &input, &activity);

    // Boxed: the read state would make every caller's future large.
    let read_fut = Box::pin(read_answer(
        stdout,
        label,
        skip_until,
        &activity,
        &mut on_chunk,
        &mut parser,
    ));

    // Returning drops the child, which `kill_on_drop` (and its job) ends. A
    // stdout error (the size cap, an error frame) returns at once: a child
    // that outlives its closed stdout may hold stderr open for minutes.
    let joined = tokio::select! {
        joined = async {
            tokio::try_join!(
                write_fut,
                async { Ok(stderr_fut.await) },
                read_fut,
            )
        } => joined,
        () = idle_watch => {
            tracing::warn!("{label} CLI wrote nothing for {}s; ending it", idle.as_secs());
            return Err(super::TIMED_OUT.to_owned());
        }
    };
    let ((), (stderr_tail, stderr_lines), streamed) = joined?;
    tracing::debug!("{label} wrote {stderr_lines} stderr line(s)");
    if streamed == Streamed::NotStarted {
        tracing::warn!("{label} did not start in WSL: no start marker on stdout");
        return Err(not_started_message(label, &stderr_tail));
    }

    // Stdout reaching EOF is NOT success. Without this, a CLI that fails before
    // printing anything -- not logged in, binary missing, WSL distro down --
    // reached the user as a completed, empty answer with no error at all.
    let status = child.wait().await;
    Ok(Ended {
        reported: parser.end(exited_well(&status)),
        status,
        streamed,
        stderr_tail,
        stderr_lines,
        found: parser.found(),
    })
}

fn exited_well(status: &std::io::Result<std::process::ExitStatus>) -> bool {
    status.as_ref().is_ok_and(std::process::ExitStatus::success)
}

/// Pipe all three streams of `cmd` and tie its child to this process: dropped
/// means killed. On Windows it starts suspended, so its job holds it first.
fn pipe_and_tie(cmd: &mut Command) {
    cmd.stdin(std::process::Stdio::piped());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    cmd.kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
}

/// The request's result from how its CLI exited: only a clean exit after some
/// answer text (`emitted`) is a success.
fn request_outcome(
    label: &str,
    status: std::io::Result<std::process::ExitStatus>,
    emitted: bool,
    stderr_tail: &[String],
    stderr_lines: usize,
) -> Result<(), String> {
    let failed = |outcome: &str| cli_failed(label, outcome, stderr_tail, stderr_lines);
    match status {
        Ok(status) if status.success() => {
            if emitted {
                Ok(())
            } else {
                failed("exited with no answer")
            }
        }
        Ok(status) => failed(&format!("exited with {status}")),
        Err(e) => Err(format!("Failed to wait for {label} CLI: {e}")),
    }
}

/// Log how the CLI ended and its error lines, never the rest of stderr (a CLI
/// may repeat the chat there), and return the error the user sees.
fn cli_failed(
    label: &str,
    outcome: &str,
    stderr_tail: &[String],
    stderr_lines: usize,
) -> Result<(), String> {
    let errors = error_lines(stderr_tail);
    let mut line = format!("{label} CLI failed: {outcome}, {stderr_lines} stderr line(s)");
    if !errors.is_empty() {
        line.push_str(": ");
        line.push_str(&errors.join(" / "));
    }
    tracing::warn!("{line}");
    Err(cli_failure_message(label, stderr_tail))
}

/// What a child's stdout held, once read to its end.
#[derive(Debug, PartialEq, Eq)]
enum Streamed {
    /// The marker `skip_until` names never came: the CLI never ran.
    NotStarted,
    /// No line arrived.
    Nothing,
    /// Lines arrived, but no text of an answer.
    Lines,
    /// Text arrived.
    Text,
}

/// Read the child's stdout to its end, passing each parsed line to
/// `on_chunk`. Each line is reported to `activity`.
async fn read_answer<F, P>(
    stdout: tokio::process::ChildStdout,
    label: &str,
    skip_until: Option<&str>,
    activity: &tokio::sync::Notify,
    on_chunk: &mut F,
    parser: &mut P,
) -> Result<Streamed, String>
where
    F: FnMut(String) -> Result<(), String> + Send,
    P: StreamParser,
{
    let mut reader = BufReader::new(stdout);
    let mut bytes = Vec::new();
    let mut total_bytes: usize = 0;
    let mut streamed = Streamed::Nothing;
    // Set only when the command prints WSL_SENTINEL; everything the
    // interactive shell emitted before it is profile noise, not output.
    let mut waiting_for_sentinel = skip_until.is_some();
    loop {
        // Mirror the Gemini stream cap. A line is read only as far as the
        // bytes left under it, so one huge line cannot grow the launcher's
        // memory past the cap before its newline comes.
        let left = MAX_STREAM_BYTES.saturating_sub(total_bytes);
        let read = read_line_capped(&mut reader, &mut bytes, left)
            .await
            .map_err(|e| format!("Failed to read from {label} CLI: {e}"))?;
        match read {
            Line::End => break,
            Line::Cut => return Err(format!("{label} response exceeded the size limit.")),
            Line::Whole => {}
        }
        // A byte that is not UTF-8 (a banner in another locale) is shown as
        // U+FFFD: one stray byte must not fail the whole answer.
        let line = String::from_utf8_lossy(&bytes).into_owned();
        activity.notify_one();
        if waiting_for_sentinel {
            // At the line's end: see `is_start_line`.
            if skip_until.is_some_and(|marker| line.trim_end().ends_with(marker)) {
                waiting_for_sentinel = false;
            } else if !line.trim().is_empty() {
                tracing::debug!("{label}: dropping pre-start shell output: {line}");
            }
            continue;
        }
        // The `+ 1` is the newline the reader strips, so a flood of blank
        // lines counts too.
        total_bytes = total_bytes.saturating_add(line.len() + 1);
        if streamed == Streamed::Nothing {
            streamed = Streamed::Lines;
        }
        match parser.line(&line) {
            Some(Parsed::Text(text)) => {
                streamed = Streamed::Text;
                on_chunk(text)?;
            }
            Some(Parsed::Error(message)) => return Err(message),
            None => {}
        }
    }
    Ok(if waiting_for_sentinel {
        Streamed::NotStarted
    } else {
        streamed
    })
}

/// Count the child's stderr lines and keep the last few: when the child fails
/// without writing any stdout, they are the only thing that can explain why.
/// Codex echoes the whole prompt, and with it the chat, to stderr, so a line of
/// the prompt is only counted, never kept. In WSL the lines up to the start
/// marker are the shell's own (job control warnings, prompts, which run into
/// the marker's line), and the login shell's `logout` follows the CLI's: all
/// of them are dropped once the marker comes.
async fn read_stderr_tail(
    stderr: Option<tokio::process::ChildStderr>,
    prompt: &str,
    activity: &tokio::sync::Notify,
) -> (Vec<String>, usize) {
    let prompt_lines: std::collections::HashSet<&str> = prompt.lines().map(str::trim).collect();
    let mut tail: Vec<String> = Vec::new();
    let mut count = 0usize;
    let mut started = false;
    if let Some(stderr) = stderr {
        let mut reader = BufReader::new(stderr);
        let mut bytes = Vec::new();
        // Only the start of a long line is kept; the rest is read and dropped.
        while let Ok(read) = read_line_capped(&mut reader, &mut bytes, STDERR_LINE_BYTES).await {
            let cut = match read {
                Line::End => break,
                Line::Whole => false,
                Line::Cut => {
                    if skip_line(&mut reader).await.is_err() {
                        break;
                    }
                    cut_to_char(&mut bytes);
                    true
                }
            };
            // Lossy: a CLI whose stderr is no longer read dies of a broken
            // pipe on its next write, so no line may end the reading.
            let line = String::from_utf8_lossy(&bytes).into_owned();
            activity.notify_one();
            if line.trim().is_empty() {
                continue;
            }
            if is_start_line(&line) {
                (started, count) = (true, 0);
                tail.clear();
                continue;
            }
            if started && line.trim() == "logout" {
                continue;
            }
            count += 1;
            // A cut line of the prompt is the start of one.
            let of_prompt = if cut {
                let head = line.trim_start();
                prompt_lines.iter().any(|p| p.starts_with(head))
            } else {
                prompt_lines.contains(line.trim())
            };
            if of_prompt {
                continue;
            }
            if tail.len() == STDERR_TAIL_LINES {
                tail.remove(0);
            }
            tail.push(line);
        }
    }
    (tail, count)
}

/// How a `read_line_capped` call ended.
#[derive(Debug, PartialEq, Eq)]
enum Line {
    /// The pipe is at its end; no line was read.
    End,
    /// A whole line, or the last bytes before the end of the pipe.
    Whole,
    /// The line reached the limit before its newline; the rest is unread.
    Cut,
}

/// Read one line into `line` (cleared first), its `\n` or `\r\n` removed,
/// holding at most `limit` bytes of it: a line that reaches `limit` before its
/// newline is returned `Cut` with the rest left in `reader`.
async fn read_line_capped<R>(
    reader: &mut R,
    line: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<Line>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    line.clear();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(if line.is_empty() {
                Line::End
            } else {
                Line::Whole
            });
        }
        let room = limit - line.len();
        let (used, outcome) = match available.iter().position(|&b| b == b'\n') {
            Some(end) if end < room => {
                line.extend(available.iter().take(end));
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                (end + 1, Some(Line::Whole))
            }
            _ if available.len() >= room => {
                line.extend(available.iter().take(room));
                (room, Some(Line::Cut))
            }
            _ => {
                line.extend_from_slice(available);
                (available.len(), None)
            }
        };
        reader.consume(used);
        if let Some(outcome) = outcome {
            return Ok(outcome);
        }
    }
}

/// Read and drop the rest of a line, up to and including its newline.
async fn skip_line<R>(reader: &mut R) -> std::io::Result<()>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(());
        }
        let (used, done) = available
            .iter()
            .position(|&b| b == b'\n')
            .map_or((available.len(), false), |end| (end + 1, true));
        reader.consume(used);
        if done {
            return Ok(());
        }
    }
}

/// Drop a character that a cut split at the end of `bytes`.
fn cut_to_char(bytes: &mut Vec<u8>) {
    if let Err(e) = std::str::from_utf8(bytes)
        && e.error_len().is_none()
    {
        bytes.truncate(e.valid_up_to());
    }
}

/// `text` cut to `max` characters.
fn cut_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// The stderr lines that report an error, such as Codex's
/// `ERROR: unexpected status 401 Unauthorized`.
fn error_lines(stderr_tail: &[String]) -> Vec<&str> {
    stderr_tail
        .iter()
        .map(|line| line.trim())
        .filter(|line| {
            line.contains("ERROR")
                || line
                    .get(..5)
                    .is_some_and(|head| head.eq_ignore_ascii_case("error"))
        })
        .collect()
}

/// Surface the child's own stderr when it has any -- "Invalid API key, please
/// run /login" is actionable in a way that a generic failure string is not.
/// Its error lines say why when there are any; the rest is context. Cut like
/// every other provider error, since the overlay shows it whole.
fn cli_failure_message(label: &str, stderr_tail: &[String]) -> String {
    let errors = error_lines(stderr_tail);
    let reason = if errors.is_empty() {
        stderr_tail.join(" / ")
    } else {
        errors.join(" / ")
    };
    if reason.is_empty() {
        format!("{label} CLI produced no output. Check the launcher log.")
    } else {
        cut_chars(
            &format!("{label} CLI failed: {reason}"),
            super::gemini::MAX_ERROR_MESSAGE_CHARS,
        )
    }
}

/// The error for a WSL run whose script never printed its start marker: the
/// shell, or whatever the profile started in its place, never reached the
/// CLI. A profile that starts a shell which cannot run a POSIX script (fish)
/// ends here, as does one that reads stdin. The shell's output is cut, the
/// hint after it is not. A script that could not map a file's Windows path
/// (`WSL_PATH_UNMAPPED`) says so instead: the profile is not the cause.
fn not_started_message(label: &str, stderr_tail: &[String]) -> String {
    if stderr_tail
        .iter()
        .any(|line| line.trim_end().ends_with(WSL_PATH_UNMAPPED))
    {
        return format!(
            "{label} did not start in WSL: the Windows drive is not reachable from WSL, so \
             the question could not be handed to the CLI. Sage needs WSL to mount the Windows \
             drives (automount in /etc/wsl.conf)."
        );
    }
    let reason = if stderr_tail.is_empty() {
        "the WSL shell ended before it ran the CLI".to_owned()
    } else {
        cut_chars(
            &stderr_tail.join(" / "),
            super::gemini::MAX_ERROR_MESSAGE_CHARS,
        )
    };
    format!(
        "{label} did not start in WSL: {reason}. If ~/.profile or ~/.bashrc starts \
         another shell (such as exec fish) or reads input, do that only in a terminal, \
         for example behind [ -t 0 ] &&."
    )
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Reads a CLI that prints plain text, for the tests of what both share.
    struct PlainText;

    impl StreamParser for PlainText {
        fn line(&mut self, line: &str) -> Option<Parsed> {
            Some(Parsed::Text(format!("{line}\n")))
        }

        fn end(&mut self, _clean: bool) -> Option<String> {
            None
        }
    }

    /// `run_to_end`, then the request's result.
    async fn run_cli<F, P>(
        cmd: &mut Command,
        run: CliRun<'_>,
        on_chunk: F,
        parser: P,
    ) -> Result<(), String>
    where
        F: FnMut(String) -> Result<(), String> + Send,
        P: StreamParser,
    {
        let label = run.label;
        run_to_end(cmd, run, on_chunk, parser).await?.outcome(label)
    }

    /// The events of a Codex answer with one message, `text`.
    fn codex_answer(text: &str) -> [String; 4] {
        [
            r#"{"type":"thread.started","thread_id":"t"}"#.to_owned(),
            r#"{"type":"turn.started"}"#.to_owned(),
            codex_message(text),
            CODEX_DONE.to_owned(),
        ]
    }

    fn codex_message(text: &str) -> String {
        let text = serde_json::to_string(text).unwrap();
        format!(
            r#"{{"type":"item.completed","item":{{"id":"item_0","type":"agent_message","text":{text}}}}}"#
        )
    }

    const CODEX_DONE: &str = r#"{"type":"turn.completed","usage":{"input_tokens":1}}"#;

    /// A stand-in for `wsl.exe`, used by every `wsl_exec` on this thread.
    #[derive(Clone)]
    pub(super) struct FakeWsl {
        pub(super) program: std::path::PathBuf,
        /// The script `program` runs, when it is a shell.
        pub(super) script: Option<std::path::PathBuf>,
        /// This fake's own `wsl_home` cache, so tests never share one.
        pub(super) home: &'static std::sync::OnceLock<String>,
    }

    thread_local! {
        static FAKE_WSL: std::cell::RefCell<Option<FakeWsl>> = const { std::cell::RefCell::new(None) };
    }

    pub(super) fn fake_wsl() -> Option<FakeWsl> {
        FAKE_WSL.with_borrow(Clone::clone)
    }

    /// Puts a fake `wsl.exe` in place on this thread until it is dropped.
    pub(in crate::ai) struct FakeWslGuard(std::path::PathBuf);

    impl Drop for FakeWslGuard {
        fn drop(&mut self) {
            FAKE_WSL.set(None);
            crate::util::log_if_err("remove the fake wsl", std::fs::remove_dir_all(&self.0));
        }
    }

    /// Install a fake `wsl.exe` running `unix` (a `sh` script body) or, on
    /// Windows, `windows` (a batch file body). It gets the real arguments,
    /// starting with `--exec`.
    pub(in crate::ai) fn install_fake_wsl(name: &str, unix: &str, windows: &str) -> FakeWslGuard {
        let dir = fresh_dir(&format!("fake-wsl-{name}"));
        // On Unix the script is run by `sh`, not executed itself: a child
        // another test forks while this file is open for writing keeps it
        // open until it execs, and executing the file then fails with
        // "Text file busy".
        let (program, script) = if cfg!(windows) {
            let path = dir.join("wsl.cmd");
            std::fs::write(&path, format!("@echo off\r\n{windows}\r\n")).unwrap();
            (path, None)
        } else {
            let path = dir.join("wsl.exe");
            std::fs::write(&path, format!("#!/bin/sh\n{unix}\n")).unwrap();
            ("/bin/sh".into(), Some(path))
        };
        let home = Box::leak(Box::new(std::sync::OnceLock::new()));
        FAKE_WSL.set(Some(FakeWsl {
            program,
            script,
            home,
        }));
        FakeWslGuard(dir)
    }

    /// Names no install has, so the native probes find nothing.
    const NO_CLAUDE: &str = "aigc-test-absent-claude";
    const NO_CODEX: &str = "aigc-test-absent-codex";
    const SCALED_DETECT: std::time::Duration = std::time::Duration::from_secs(1);

    /// What a WSL that has the CLI prints for its version probe.
    const UNIX_VERSION_ANSWER: &str = "printf '\\n%s\\ncli 1.0\\n' __AIGC_STREAM_BEGIN__";
    const WINDOWS_VERSION_ANSWER: &str = "echo.\r\necho __AIGC_STREAM_BEGIN__\r\necho cli 1.0";

    #[test]
    fn detection_gives_up_on_a_wsl_that_never_answers() {
        let _fake = install_fake_wsl("hang", "exec sleep 10", "ping -n 11 127.0.0.1 >nul");
        let started = std::time::Instant::now();
        let cfg = detect_named(NO_CLAUDE, NO_CODEX, SCALED_DETECT, None);
        let took = started.elapsed();
        println!("{cfg:?} after {took:?}");
        assert!(
            took < std::time::Duration::from_secs(5),
            "detection waited {took:?}"
        );
        assert_eq!(
            (cfg.claude, cfg.codex),
            (CliMode::Unavailable, CliMode::Unavailable)
        );
    }

    /// A Codex on the Windows PATH works in the app's own local data folder,
    /// never in a shared temp folder; without that folder it has no workdir.
    #[test]
    fn the_native_codex_workdir_is_in_the_app_data_folder() {
        let profile = fresh_dir("local-data");
        let workdir = ensure_codex_workdir(CliMode::Native, SCALED_DETECT, Some(&profile));
        let made = workdir
            .as_deref()
            .is_some_and(|dir| std::path::Path::new(dir).is_dir());
        let unknown = ensure_codex_workdir(CliMode::Native, SCALED_DETECT, None);
        std::fs::remove_dir_all(&profile).unwrap();
        println!("workdir {workdir:?}, without the folder {unknown:?}");
        assert_eq!(
            workdir.map(std::path::PathBuf::from),
            Some(profile.join(CODEX_WORKDIR))
        );
        assert!(made, "the workdir was not created");
        assert_eq!(unknown, None);
    }

    /// WSL fails the first home lookup (the VM still starting), then answers.
    #[test]
    fn a_failed_wsl_home_lookup_is_tried_again() {
        let dir = fresh_dir("home-retry-count");
        let count = dir.join("asked");
        let unix = format!(
            "[ -f '{c}' ] && {{ echo /srv/probe-home; exit 0; }}\n: > '{c}'; echo 'wsl: VM starting' >&2; exit 1",
            c = count.display()
        );
        let windows = format!(
            "if exist \"{c}\" (echo /srv/probe-home\r\nexit /b 0)\r\ntype nul > \"{c}\"\r\necho wsl: VM starting 1>&2\r\nexit /b 1",
            c = count.display()
        );
        let _fake = install_fake_wsl("home-retry", &unix, &windows);
        let first = wsl_home(SCALED_DETECT);
        let second = wsl_home(SCALED_DETECT);
        let workdir = ensure_codex_workdir(CliMode::Wsl, SCALED_DETECT, None);
        std::fs::remove_dir_all(&dir).unwrap();
        println!("first {first:?}, second {second:?}, workdir {workdir:?}");
        assert_eq!(first, None);
        assert_eq!(second, Some("/srv/probe-home"));
        assert_eq!(
            workdir.as_deref(),
            Some("/srv/probe-home/.cache/aigc-codex-workdir")
        );
    }

    /// Codex works in a folder under this home, so only an absolute path from a
    /// lookup that succeeded counts as one.
    #[test]
    fn a_doubtful_wsl_home_is_no_home() {
        for (name, unix, windows) in [
            ("home-relative", "echo probe-home", "echo probe-home"),
            (
                "home-failed",
                "echo /srv/probe-home; exit 1",
                "echo /srv/probe-home\r\nexit /b 1",
            ),
        ] {
            let _fake = install_fake_wsl(name, unix, windows);
            assert_eq!(wsl_home(std::time::Duration::from_secs(10)), None, "{name}");
        }
    }

    /// The version probe answers; only the home lookup (`--exec sh ...`) hangs.
    #[test]
    fn detection_gives_up_on_a_wsl_home_lookup_that_hangs() {
        let unix = format!("[ \"$2\" = sh ] && exec sleep 10\n{UNIX_VERSION_ANSWER}");
        let windows = format!(
            "if \"%2\"==\"sh\" (ping -n 11 127.0.0.1 >nul\r\nexit /b 1)\r\n{WINDOWS_VERSION_ANSWER}"
        );
        let _fake = install_fake_wsl("home-hang", &unix, &windows);
        let started = std::time::Instant::now();
        let cfg = detect_named(NO_CLAUDE, NO_CODEX, SCALED_DETECT, None);
        let took = started.elapsed();
        println!("{cfg:?} after {took:?}");
        assert!(
            took < std::time::Duration::from_secs(5),
            "detection waited {took:?}"
        );
        assert_eq!(cfg.claude, CliMode::Wsl);
        assert_eq!(cfg.codex, CliMode::Unavailable, "Codex without a workdir");
    }

    fn msg(role: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role: role.to_owned(),
            content: content.to_owned(),
        }
    }

    // ---------------- WSL spawning ----------------

    #[test]
    fn every_wsl_spawn_uses_the_builder() {
        let needle = concat!("Command::new(", "\"wsl.exe\")");
        let (files, count) = crate::util::count_in_sources(needle, None);
        println!("scanned {files} files, found {count} occurrence(s) of {needle}");
        assert!(files > 0, "the source scan found no files");
        assert_eq!(count, 1, "every wsl.exe child must be built by wsl_exec");
    }

    #[test]
    fn wsl_bash_passes_script_without_a_second_shell() {
        let cmd = wsl_bash();
        assert_eq!(cmd.get_program(), "wsl.exe");
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            ["--exec", "bash", "--noediting", "-lis"]
        );
        assert_eq!(wsl_stdin("S"), "\nunset HISTFILE; S\n");
    }

    #[test]
    fn version_probe_escapes_the_name() {
        assert_eq!(
            version_script("x; y"),
            format!("{}'x; y' --version </dev/null; exit \"$?\"", start_marker())
        );
    }

    /// A WSL stand-in that runs the real `bash` of this host: `wsl.exe --exec
    /// <program...>` runs the program with `HOME` at a fresh directory whose
    /// `.profile` is `profile`, and a `bin` first on PATH holding `wslpath`
    /// (prints the path it is given) and the CLIs in `clis` (name, `sh` body).
    /// Returns the guard and the fake's directory, which holds an empty
    /// `files` folder for the request's temp files.
    #[cfg(unix)]
    fn install_profiled_wsl(
        name: &str,
        profile: &str,
        clis: &[(&str, &str)],
    ) -> (FakeWslGuard, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;
        let root =
            std::env::temp_dir().join(format!("aigc-test-fake-wsl-{name}-{}", std::process::id()));
        let wsl = format!(
            "shift\nHOME='{r}/home' PATH='{r}/bin':/usr/bin:/bin exec \"$@\"",
            r = root.display()
        );
        let guard = install_fake_wsl(name, &wsl, "");
        let mut files = vec![
            ("home/.profile".to_owned(), profile.to_owned()),
            (
                "bin/wslpath".to_owned(),
                "#!/bin/sh\nprintf '%s\\n' \"$2\"".to_owned(),
            ),
        ];
        for (cli, body) in clis {
            files.push((format!("bin/{cli}"), format!("#!/bin/sh\n{body}\n")));
        }
        for (file, body) in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::create_dir(root.join("files")).unwrap();
        (guard, root)
    }

    /// A memory of refused switches no other test shares.
    fn no_refusals() -> &'static RefusedSwitches {
        Box::leak(Box::new(RefusedSwitches::new()))
    }

    /// A fake `codex` that keeps what it reads on stdin in `~/capture`, then answers.
    #[cfg(unix)]
    const CAPTURING_CODEX: (&str, &str) = (
        "codex",
        r#"cat > "$HOME/capture"
printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"The answer."}}' \
    '{"type":"turn.completed"}'"#,
    );

    /// Ask the fake WSL's Codex one question; returns the result and the answer.
    #[cfg(unix)]
    async fn ask_codex_in_wsl(root: &std::path::Path) -> (Result<(), String>, String) {
        let clis = Clis {
            request_id: 1,
            search: false,
            found: CliConfig {
                claude: CliMode::Unavailable,
                codex: CliMode::Wsl,
                codex_workdir: "/work".to_owned(),
            },
            native: native_command,
            refused: no_refusals(),
        };
        let messages = [msg("user", "QUESTION-TEXT")];
        let mut chunks = Vec::new();
        let result = stream_codex(
            &clis,
            "SYSTEM-TEXT",
            &messages,
            Some(&root.join("files")),
            None,
            |text| {
                chunks.push(text);
                Ok(())
            },
        )
        .await;
        (result.map(drop), chunks.concat())
    }

    /// The temp files a request left in the fake's `files` folder.
    #[cfg(unix)]
    fn left_files(root: &std::path::Path) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(root.join("files"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    }

    /// A profile that replaces bash with `sh` hands it the rest of stdin: the
    /// script must still run there, and the CLI must read the question from
    /// its file -- never the shell, which would run each line as a command.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_profile_that_starts_another_shell_still_runs_the_cli() {
        let (_fake, root) = install_profiled_wsl("exec-sh", "exec sh\n", &[CAPTURING_CODEX]);
        let (result, answer) = ask_codex_in_wsl(&root).await;
        let captured = std::fs::read_to_string(root.join("home/capture")).unwrap_or_default();
        println!("{result:?} {answer:?}\ncaptured {captured:?}");
        assert_eq!(result, Ok(()));
        assert_eq!(answer.trim(), "The answer.");
        assert!(captured.contains("QUESTION-TEXT"), "{captured:?}");
        assert!(captured.contains("SYSTEM-TEXT"), "{captured:?}");
        assert_eq!(left_files(&root), Vec::<std::path::PathBuf>::new());
    }

    /// A CLI that fails in WSL says why in its own words; the `logout` the login
    /// shell prints after it is not one of them.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_cli_failing_in_wsl_is_quoted_without_the_shell() {
        const FAILING: (&str, &str) = ("codex", "echo 'Not signed in.' >&2\nexit 1");
        let (_fake, root) = install_profiled_wsl("failing", "", &[FAILING]);
        let (result, answer) = ask_codex_in_wsl(&root).await;
        assert_eq!(result, Err("Codex CLI failed: Not signed in.".to_owned()));
        assert_eq!(answer, "");
    }

    /// A profile that reads stdin gets the script, never the chat.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_profile_that_reads_stdin_never_sees_the_chat() {
        let (_fake, root) =
            install_profiled_wsl("reads-stdin", "cat > \"$HOME/seen\"\n", &[CAPTURING_CODEX]);
        let (result, answer) = ask_codex_in_wsl(&root).await;
        let seen = std::fs::read_to_string(root.join("home/seen")).unwrap_or_default();
        println!("{result:?} {answer:?}\nseen {seen:?}");
        assert!(!seen.contains("QUESTION-TEXT"), "{seen:?}");
        assert!(!seen.contains("SYSTEM-TEXT"), "{seen:?}");
        let error = result.unwrap_err();
        assert!(error.contains("did not start in WSL"), "{error}");
        assert_eq!(left_files(&root), Vec::<std::path::PathBuf>::new());
    }

    /// A WSL that cannot map the prompt file's Windows path (its drive is not
    /// mounted): the error names that, not the profile, and the CLI never runs.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unmapped_windows_drive_is_named_as_the_cause() {
        let unmapped = (
            "wslpath",
            "echo \"wslpath: $2: Result not representable\" >&2\nexit 1",
        );
        let (_fake, root) = install_profiled_wsl("unmapped", "", &[CAPTURING_CODEX, unmapped]);
        let (result, answer) = ask_codex_in_wsl(&root).await;
        println!("{result:?} {answer:?}");
        let error = result.unwrap_err();
        assert!(
            error.contains("Windows drive is not reachable from WSL"),
            "{error}"
        );
        assert!(
            !error.contains("~/.profile"),
            "the profile is blamed: {error}"
        );
        assert!(!root.join("home/capture").exists(), "the CLI ran");
        assert_eq!(left_files(&root), Vec::<std::path::PathBuf>::new());
    }

    /// A profile that sets the terminal title prints it without a newline, so
    /// it shares a line with the start marker; the answer must still arrive,
    /// and the CLI must still be found.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_profile_printing_without_a_newline_keeps_the_answer() {
        const VERSIONED: (&str, &str) = ("aigc-test-versioned-cli", "echo 'cli 1.0'");
        let (_fake, root) = install_profiled_wsl(
            "title",
            "printf '\\033]0;x\\007'\n",
            &[CAPTURING_CODEX, VERSIONED],
        );
        let (result, answer) = ask_codex_in_wsl(&root).await;
        let found = detect_cli(VERSIONED.0, std::time::Duration::from_secs(10));
        println!("{result:?} {answer:?}, detected {found:?}");
        assert_eq!(result, Ok(()));
        assert_eq!(answer.trim(), "The answer.");
        assert_eq!(found, CliMode::Wsl);
    }

    /// Only a CLI that prints its own version line counts as installed: a
    /// shell that ran nothing, or a CLI that printed nothing, also ends with 0.
    /// One profile prints at every prompt, as some distributions' do, and the
    /// last a long banner before the marker.
    #[cfg(unix)]
    #[test]
    fn detection_needs_the_version_line() {
        const VERSIONED: &str = "aigc-test-versioned-cli";
        const SILENT: &str = "aigc-test-silent-cli";
        let limit = std::time::Duration::from_secs(10);
        let clis = [(VERSIONED, "echo 'cli 1.0'"), (SILENT, "exit 0")];
        for profile in [
            "exec sh\n",
            "",
            "PROMPT_COMMAND='printf noise'\n",
            "printf '%05000d\\n' 0\n",
        ] {
            let (_fake, _) = install_profiled_wsl("detect", profile, &clis);
            let found = [NO_CODEX, SILENT, VERSIONED].map(|name| detect_cli(name, limit));
            println!("profile {profile:?}: {found:?}");
            assert_eq!(
                found,
                [CliMode::Unavailable, CliMode::Unavailable, CliMode::Wsl],
                "profile {profile:?}"
            );
        }
    }

    /// Every input must come back byte for byte: anything else means a shell
    /// other than the `bash` we start parsed the script.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs WSL"]
    fn wsl_round_trips_hostile_text() {
        let inputs = [
            "$(echo INJECTED)",
            "`echo INJECTED`",
            "$HOME and $USER",
            "say \"hi\"",
            "it's",
            r"a\\b",
            r"ends with \",
            "line one\n$(echo INJECTED)",
            "%PATH% !bang!",
            "caf\u{e9} \u{65e5}\u{672c}",
        ];
        let marker = format!("{WSL_SENTINEL}\n");
        for input in inputs {
            let script = format!(
                "printf '%s\\n' {WSL_SENTINEL}; printf '%s' {}",
                shell_escape(input)
            );
            let out = output_within(
                &mut wsl_bash(),
                &wsl_stdin(&script),
                std::time::Duration::from_secs(60),
            )
            .unwrap();
            let stdout = String::from_utf8(out.stdout).unwrap();
            let result = stdout
                .strip_prefix(&marker)
                .or_else(|| {
                    stdout
                        .split_once(&format!("\n{marker}"))
                        .map(|(_, rest)| rest)
                })
                .unwrap();
            println!("input  {input:?}\nresult {result:?}");
            assert_eq!(result, input);
        }
    }

    /// The real WSL runs a CLI (`cat`) on a prompt file under a Windows path:
    /// the prompt comes back unchanged and the file is gone afterwards.
    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "needs WSL"]
    async fn wsl_hands_the_prompt_file_to_the_cli() {
        let dir = fresh_dir("wsl-prompt-file");
        let prompt = "line one\n$(echo INJECTED) it's `x`\n";
        let mut chunks = Vec::new();
        let result = run_in_wsl(
            "cat",
            None,
            Some(&dir),
            CliRun::plain("Test", prompt.to_owned()),
            |text| {
                chunks.push(text);
                Ok(())
            },
            PlainText,
        )
        .await
        .and_then(|ended| ended.outcome("Test"));
        let left = std::fs::read_dir(&dir).unwrap().count();
        std::fs::remove_dir_all(&dir).unwrap();
        println!("{result:?} {chunks:?}, {left} file(s) left");
        assert_eq!(result, Ok(()));
        assert_eq!(chunks.concat(), prompt);
        assert_eq!(left, 0);
    }

    // ---------------- npm installs on Windows ----------------

    /// The `.cmd` file npm writes for a CLI whose entry point is a script,
    /// with an invented package.
    #[cfg(windows)]
    const NPM_SHIM: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n\
        :start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  \
        SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  \
        SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || \
        title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@example\\fakecli\\bin\\fakecli.js\" %*\r\n";

    /// Arguments `cmd.exe` would act on, and an empty one (`--tools ''`).
    /// Claude's system prompt is one argument and spans many lines.
    #[cfg(windows)]
    fn hostile_args(marker: &std::path::Path) -> Vec<String> {
        let marker = marker.display();
        vec![
            format!("a & echo INJECTED > \"{marker}\""),
            format!("b | echo INJECTED > \"{marker}\""),
            format!("c ^& echo INJECTED > \"{marker}\""),
            "%PATH% %COMSPEC% !bang!".to_owned(),
            String::new(),
            r#"say "hi" \" and \\"#.to_owned(),
            format!("line one\nline two & echo INJECTED > \"{marker}\""),
            format!("line one\r\n\"& echo INJECTED > \"{marker}\""),
        ]
    }

    #[cfg(windows)]
    #[test]
    fn an_npm_installed_cli_is_found_and_runs_without_cmd_exe() {
        let dir = fresh_dir("npm-shim");
        let bin = dir.join(r"node_modules\@example\fakecli\bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(
            bin.join("fakecli.js"),
            "process.stdout.write(JSON.stringify(process.argv.slice(2)));",
        )
        .unwrap();
        std::fs::write(dir.join("fakecli.cmd"), NPM_SHIM).unwrap();
        let marker = dir.join("INJECTED");
        let args = hostile_args(&marker);

        let mut cmd = native_command_in("fakecli", dir.as_os_str());
        let program = std::path::Path::new(cmd.get_program()).to_owned();
        let out = cmd.args(&args).output();
        println!("program {program:?}, output {out:?}");
        let out = out.expect("the npm-installed CLI runs");
        let seen: Vec<String> = serde_json::from_slice(&out.stdout).unwrap();
        let injected = marker.exists();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(seen, args, "every argument arrives as written");
        assert!(!injected, "an argument ran a command");
        assert!(
            !program
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("cmd.exe")),
            "the CLI ran through cmd.exe"
        );
    }

    #[cfg(windows)]
    #[test]
    fn npm_shims_resolve_like_the_batch_file() {
        let dir = fresh_dir("npm-forms");
        let path = |dirs: &[&std::path::Path]| std::env::join_paths(dirs).unwrap();
        let program = |cmd: &std::process::Command| std::path::PathBuf::from(cmd.get_program());
        let args = |cmd: &std::process::Command| {
            cmd.get_args()
                .map(std::path::PathBuf::from)
                .collect::<Vec<_>>()
        };

        // A script run by `node`: the one beside the batch file comes first.
        let script = dir.join(r"node_modules\@example\fakecli\bin\fakecli.js");
        std::fs::write(dir.join("fakecli.cmd"), NPM_SHIM).unwrap();
        let cmd = native_command_in("fakecli", &path(&[&dir]));
        assert_eq!(
            (program(&cmd), args(&cmd)),
            ("node".into(), vec![script.clone()])
        );
        std::fs::write(dir.join("node.exe"), b"").unwrap();
        let cmd = native_command_in("fakecli", &path(&[&dir]));
        assert_eq!(
            (program(&cmd), args(&cmd)),
            (dir.join("node.exe"), vec![script])
        );

        // A program the batch file runs itself.
        let exe = dir.join(r"node_modules\@example\exetool\bin\exetool.exe");
        std::fs::write(
            dir.join("exetool.cmd"),
            "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\n\
             SETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\node_modules\\@example\\exetool\\bin\\exetool.exe\"   %*\r\n",
        )
        .unwrap();
        let cmd = native_command_in("exetool", &path(&[&dir]));
        assert_eq!((program(&cmd), args(&cmd)), (exe, vec![]));

        // PATH order decides: an `.exe` in an earlier folder wins.
        let first = dir.join("first");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::write(first.join("fakecli.exe"), b"").unwrap();
        let cmd = native_command_in("fakecli", &path(&[&first, &dir]));
        assert_eq!((program(&cmd), args(&cmd)), ("fakecli".into(), vec![]));

        // A batch file in another shape is not run.
        std::fs::write(dir.join("other.cmd"), "@echo off\r\nsomething.exe %*\r\n").unwrap();
        let cmd = native_command_in("other", &path(&[&dir]));
        assert_eq!((program(&cmd), args(&cmd)), ("other".into(), vec![]));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // ---------------- shell_escape ----------------

    #[test]
    fn shell_escape_wraps_in_single_quotes() {
        assert_eq!(shell_escape("plain"), "'plain'");
    }

    #[test]
    fn shell_escape_preserves_spaces_and_special_chars() {
        assert_eq!(shell_escape("a b $c & d"), "'a b $c & d'");
    }

    #[test]
    fn shell_escape_escapes_inner_single_quote() {
        assert_eq!(shell_escape("it's"), "'it'\\''s'");
    }

    #[test]
    fn shell_escape_handles_empty_string() {
        assert_eq!(shell_escape(""), "''");
    }

    // ---------------- stderr lines ----------------

    #[tokio::test]
    async fn a_skipped_line_ends_after_its_newline() {
        // Read two bytes at a time, so the line spans several reads.
        let mut reader = BufReader::with_capacity(2, b"a long rest\nnext".as_slice());
        skip_line(&mut reader).await.unwrap();
        let mut rest = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut reader, &mut rest)
            .await
            .unwrap();
        assert_eq!(rest, "next");
    }

    #[test]
    fn a_cut_drops_only_a_split_character() {
        for (bytes, kept) in [
            (b"ab\xC3".as_slice(), b"ab".as_slice()),
            ("ab\u{e9}".as_bytes(), "ab\u{e9}".as_bytes()),
            (b"a\xFFb", b"a\xFFb"),
        ] {
            let mut bytes = bytes.to_vec();
            cut_to_char(&mut bytes);
            assert_eq!(bytes, kept);
        }
    }

    #[test]
    fn error_lines_are_told_from_the_rest() {
        let tail = [
            "warning: slow start",
            "  2026-01-01 ERROR: status 401",
            "Error: not signed in",
            "no errors so far",
            "err",
        ]
        .map(str::to_owned);
        assert_eq!(
            error_lines(&tail),
            ["2026-01-01 ERROR: status 401", "Error: not signed in"]
        );
    }

    // ---------------- validate_model_name ----------------

    #[test]
    fn validate_model_name_accepts_typical_ids() {
        for ok in [
            "gemini-2.5-flash",
            "claude-haiku-4-5",
            "gpt-4o",
            "model_v2",
            "Some.Model.With.Dots",
            "a",
        ] {
            assert!(validate_model_name(ok).is_ok(), "should accept: {ok}");
        }
    }

    #[test]
    fn validate_model_name_rejects_empty_and_oversize() {
        assert!(validate_model_name("").is_err());
        validate_model_name(&"a".repeat(128)).unwrap();
        let oversize = "a".repeat(129);
        assert!(validate_model_name(&oversize).is_err());
    }

    #[test]
    fn validate_model_name_rejects_path_traversal() {
        for bad in [
            "../foo", "foo/bar", "foo\\bar", "foo bar", "foo:bar", "foo$",
        ] {
            assert!(validate_model_name(bad).is_err(), "should reject: {bad}");
        }
    }

    #[test]
    fn validate_model_name_rejects_non_ascii() {
        assert!(validate_model_name("mod\u{e8}le").is_err());
    }

    // ---------------- build_codex_input ----------------

    #[test]
    fn codex_input_omits_system_prompt_when_empty() {
        let out = build_codex_input("", &[msg("user", "hello")]);
        assert_eq!(out, "[user]: hello\n");
    }

    #[test]
    fn codex_input_includes_system_prompt_with_blank_line() {
        let out = build_codex_input("Be terse.", &[msg("user", "hi")]);
        assert_eq!(out, "Be terse.\n\n[user]: hi\n");
    }

    #[test]
    fn codex_input_concatenates_messages_in_order() {
        let out = build_codex_input(
            "",
            &[msg("user", "q1"), msg("assistant", "a1"), msg("user", "q2")],
        );
        assert_eq!(out, "[user]: q1\n[assistant]: a1\n[user]: q2\n");
    }

    #[test]
    fn system_prompt_reaches_the_clis_unchanged() {
        let prompt = crate::ai::prompt::assemble(crate::ai::prompt::PromptKind::Chat {
            hints: true,
            search: true,
        });
        println!("system prompt: {} bytes", prompt.len());
        let codex = build_codex_input(&prompt, &[msg("user", "Where now?")]);
        assert!(
            codex.starts_with(&format!("{prompt}\n\n")),
            "Codex input does not open with the prompt"
        );
        let args = claude_args(DEFAULT_CLAUDE_MODEL, &prompt, false);
        let flags: Vec<usize> = args
            .iter()
            .enumerate()
            .filter(|(_, arg)| *arg == "--system-prompt")
            .map(|(at, _)| at)
            .collect();
        assert_eq!(
            flags.len(),
            1,
            "--system-prompt given {} times",
            flags.len()
        );
        assert_eq!(args.get(flags[0] + 1), Some(&prompt));
        let script = claude_wsl_script(DEFAULT_CLAUDE_MODEL, &prompt, false);
        assert!(
            script.contains(&shell_escape(&prompt)),
            "the WSL script does not carry the quoted prompt"
        );
    }

    // ---------------- build_claude_input ----------------

    #[test]
    fn claude_input_emits_one_ndjson_line_terminated_by_newline() {
        let out = build_claude_input(&[msg("user", "hello")], None);
        assert!(out.ends_with('\n'));
        assert_eq!(out.matches('\n').count(), 1);
    }

    #[test]
    fn claude_input_concatenates_history_as_single_user_turn() {
        let out = build_claude_input(
            &[msg("user", "q1"), msg("assistant", "a1"), msg("user", "q2")],
            None,
        );
        let v: serde_json::Value = serde_json::from_str(out.trim_end()).unwrap();
        assert_eq!(v["type"], "user");
        assert_eq!(v["message"]["role"], "user");
        let parts = v["message"]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(
            parts[0]["text"].as_str().unwrap(),
            "[user]: q1\n[assistant]: a1\n[user]: q2"
        );
    }

    #[test]
    fn claude_input_appends_image_part_when_screenshot_present() {
        let out = build_claude_input(&[msg("user", "look")], Some("AAAAFAKE=="));
        let v: serde_json::Value = serde_json::from_str(out.trim_end()).unwrap();
        let parts = v["message"]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[1]["type"], "image");
        assert_eq!(parts[1]["source"]["type"], "base64");
        assert_eq!(parts[1]["source"]["media_type"], "image/png");
        assert_eq!(parts[1]["source"]["data"], "AAAAFAKE==");
    }

    #[test]
    fn claude_input_omits_image_when_no_screenshot() {
        let out = build_claude_input(&[msg("user", "hi")], None);
        let v: serde_json::Value = serde_json::from_str(out.trim_end()).unwrap();
        let parts = v["message"]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 1);
    }

    // ---------------- parse_claude_line ----------------

    const CLAUDE_INIT: &str = r#"{"type":"system","subtype":"init","tools":[],"mcp_servers":[],"permissionMode":"dontAsk"}"#;

    /// `line` as an answer without search reads it once Claude has started.
    fn parse_claude_line(line: &str) -> Option<Parsed> {
        let mut parser = ClaudeParser::new(1, false);
        assert_eq!(parser.line(CLAUDE_INIT), None);
        parser.line(line)
    }

    #[test]
    fn parse_claude_line_extracts_text_delta() {
        let line = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"PONG"}}}"#;
        assert_eq!(
            parse_claude_line(line),
            Some(Parsed::Text("PONG".to_owned()))
        );
    }

    #[test]
    fn parse_claude_line_ignores_non_text_deltas() {
        let start = r#"{"type":"stream_event","event":{"type":"message_start","message":{"role":"assistant"}}}"#;
        let block = r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}"#;
        assert_eq!(parse_claude_line(start), None);
        assert_eq!(parse_claude_line(block), None);
    }

    #[test]
    fn parse_claude_line_ignores_system_and_assistant_frames() {
        let system =
            r#"{"type":"system","subtype":"init","session_id":"x","permissionMode":"dontAsk"}"#;
        let assistant = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"PONG"}]}}"#;
        assert_eq!(parse_claude_line(system), None);
        assert_eq!(parse_claude_line(assistant), None);
    }

    #[test]
    fn parse_claude_line_treats_successful_result_as_stream_end() {
        let line = r#"{"type":"result","subtype":"success","is_error":false,"result":"PONG"}"#;
        assert_eq!(parse_claude_line(line), None);
    }

    #[test]
    fn parse_claude_line_surfaces_error_result_message() {
        let line = r#"{"type":"result","subtype":"success","is_error":true,"result":"API Error: 529 overloaded"}"#;
        assert_eq!(
            parse_claude_line(line),
            Some(Parsed::Error("API Error: 529 overloaded".to_owned()))
        );
    }

    #[test]
    fn parse_claude_line_uses_fallback_when_error_result_has_no_message() {
        let line = r#"{"type":"result","is_error":true}"#;
        assert_eq!(
            parse_claude_line(line),
            Some(Parsed::Error(
                "Claude CLI returned an error without a message".to_owned()
            ))
        );
    }

    #[test]
    fn claude_result_error_table() {
        use serde_json::json;
        const FALLBACK: &str = "Claude CLI returned an error without a message";
        let row = |frame: serde_json::Value| {
            let got = claude_result_error(&frame);
            let shown = frame.to_string().chars().take(100).collect::<String>();
            let message = got
                .as_deref()
                .map(|got| got.chars().take(100).collect::<String>());
            println!("{shown} -> {message:?}");
            got
        };
        assert_eq!(
            row(json!({"type":"result","subtype":"success","is_error":true,"result":"X"})),
            Some("X".to_owned())
        );
        assert_eq!(
            row(json!({"type":"result","subtype":"error_during_execution","errors":["A","B"]})),
            Some("A; B".to_owned())
        );
        let http = row(json!({"type":"result","is_error":true,"api_error_status":529})).unwrap();
        assert!(http.contains("HTTP 529"), "{http}");
        let turns = row(json!({"type":"result","subtype":"error_max_turns"})).unwrap();
        assert!(turns.contains("error_max_turns"), "{turns}");
        assert_eq!(
            row(json!({"type":"result","is_error":true})),
            Some(FALLBACK.to_owned())
        );
        let long = row(json!({"type":"result","is_error":true,"result":"\u{e9}".repeat(1000)}));
        assert_eq!(long.map(|message| message.chars().count()), Some(300));
        assert_eq!(
            row(json!({"type":"result","subtype":"success","is_error":false,"result":"PONG"})),
            None
        );
        assert_eq!(
            row(json!({"type":"result","is_error":true,"result":"  ","errors":["  ",7,"B"]})),
            Some("B".to_owned())
        );
        assert_eq!(
            row(json!({"type":"result","subtype":"success","is_error":true})),
            Some(FALLBACK.to_owned())
        );
    }

    #[test]
    fn no_generic_claude_error_text() {
        let needle = concat!("Unknown Claude", " CLI error");
        let (files, count) = crate::util::count_in_sources(needle, None);
        println!("scanned {files} files, found {count} occurrence(s) of {needle}");
        assert!(files > 0, "the source scan found no files");
        assert_eq!(count, 0, "a Claude error must carry the CLI's own text");
    }

    #[test]
    fn parse_claude_line_skips_malformed_or_empty_lines() {
        assert_eq!(parse_claude_line("not json"), None);
        assert_eq!(parse_claude_line(""), None);
    }

    // ---------------- Codex screenshot file ----------------

    /// A fresh, empty directory for one test.
    fn fresh_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("aigc-test-{name}-{}", std::process::id()));
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "{e}");
        }
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn temp_shot_is_deleted_on_drop() {
        let dir = fresh_dir("drop");
        let path = shot_path(&dir);
        let shot = TempFile::create(path.clone(), b"PNGDATA").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"PNGDATA");
        drop(shot);
        assert!(!path.exists(), "the screenshot outlived its guard");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn temp_shot_never_writes_through_an_existing_file() {
        let dir = fresh_dir("existing");
        let path = dir.join("taken.png");
        std::fs::write(&path, b"ORIGINAL").unwrap();
        TempFile::create(path.clone(), b"NEW").unwrap_err();
        assert_eq!(std::fs::read(&path).unwrap(), b"ORIGINAL");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn codex_shot_failure_is_an_error() {
        let no_dir = codex_shot(None, Some(b"PNG"));
        println!("png, no folder: {no_dir:?}");
        assert_eq!(no_dir.unwrap_err(), CODEX_SHOT_FAILED);

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let missing = std::env::temp_dir().join(format!("aigc-test-missing-{nanos}"));
        assert!(!missing.exists());
        let unwritable = codex_shot(Some(&missing), Some(b"PNG"));
        println!("png, missing folder: {unwritable:?}");
        assert_eq!(unwritable.unwrap_err(), CODEX_SHOT_FAILED);

        let dir = fresh_dir("codex-shot");
        let none = codex_shot(Some(&dir), None);
        println!("folder, no png: {none:?}");
        assert!(none.unwrap().is_none());

        let written = codex_shot(Some(&dir), Some(b"PNG")).unwrap().unwrap();
        println!("folder and png: {written:?}");
        assert_eq!(std::fs::read(&written.path).unwrap(), b"PNG");
        let path = written.path.clone();
        drop(written);
        assert!(!path.exists(), "the screenshot outlived its guard");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shot_path_names_a_file_in_the_directory() {
        let dir = std::path::Path::new("shots-dir");
        let path = shot_path(dir);
        assert_eq!(path.parent(), Some(dir));
        let name = path.file_name().unwrap().to_str().unwrap();
        println!("{name}");
        let (pid, nanos) = name
            .strip_prefix("aigc-shot-")
            .and_then(|rest| rest.strip_suffix(".png"))
            .and_then(|middle| middle.split_once('-'))
            .unwrap();
        let digits =
            |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
        assert!(digits(pid), "process id {pid:?}");
        assert!(digits(nanos), "timestamp {nanos:?}");
    }

    #[test]
    fn sweep_removes_leftover_shots() {
        let dir = fresh_dir("sweep");
        for name in ["a.png", "b.png", "c.png"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        assert_eq!(sweep_shots(&dir), 3);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(sweep_shots(&dir), 0, "a missing directory is not an error");
    }

    #[test]
    fn codex_args_add_one_image_token() {
        let plain = codex_args("W", None, &[], false);
        assert_eq!(
            plain,
            [
                "-c",
                "approval_policy=never",
                "-s",
                "read-only",
                "--disable",
                "shell_tool",
                "-c",
                "web_search=disabled",
                "-c",
                "features.view_image=false",
                "-c",
                "features.image_generation=false",
                "-c",
                "features.multi_agent=false",
                "-c",
                "features.apps=false",
                "-c",
                "features.plugins=false",
                "-c",
                "features.hooks=false",
                "-c",
                "features.goals=false",
                "-c",
                "agents.enabled=false",
                "-C",
                "W",
                "exec",
                "--skip-git-repo-check",
                "--ephemeral",
                "--ignore-user-config",
                "--json"
            ]
        );
        assert!(plain.iter().all(|arg| !arg.contains("--image")));

        let with_image = codex_args("W", Some(r"C:\shots\a b.png"), &[], false);
        let (last, before) = with_image.split_last().unwrap();
        assert_eq!(before, plain.as_slice());
        assert_eq!(last, r"--image=C:\shots\a b.png");
        assert_eq!(
            with_image
                .iter()
                .filter(|arg| arg.contains("--image"))
                .count(),
            1
        );
    }

    #[test]
    fn codex_wsl_script_hands_the_image_over() {
        assert_eq!(
            codex_wsl_script("/srv/work dir", &CODEX_SWITCHES, false),
            "codex '-c' 'approval_policy=never' '-s' 'read-only' \
             '--disable' 'shell_tool' '-c' 'web_search=disabled' \
             '-C' '/srv/work dir' 'exec' '--skip-git-repo-check' '--ephemeral' '--ignore-user-config' '--json'"
        );

        let prompt = r"C:\files\aigc-prompt-1.txt";
        let start = start_marker();
        let unmapped = r"|| { printf '\n%s\n' __AIGC_PATH_UNMAPPED__ >&2; exit 1; };";
        assert_eq!(
            wsl_run_script("cli 'a'", prompt, None),
            format!(
                r#"f=$(wslpath -u 'C:\files\aigc-prompt-1.txt') {unmapped} {start}cli 'a' < "$f"; s=$?; rm -f -- "$f"; exit "$s""#
            )
        );

        let image = r"C:\shots\it's $(x) a.png";
        let script = wsl_run_script("cli 'a'", prompt, Some(image));
        println!("{script}");
        assert!(script.contains(&format!("wslpath -u {}", shell_escape(image))));
        assert_eq!(
            script,
            format!(
                r#"f=$(wslpath -u 'C:\files\aigc-prompt-1.txt') {unmapped} img=$(wslpath -u 'C:\shots\it'\''s $(x) a.png') {unmapped} {start}cli 'a' --image="$img" < "$f"; s=$?; rm -f -- "$f"; exit "$s""#
            )
        );
        assert_eq!(script.matches("--image=").count(), 1);
    }

    #[test]
    fn codex_runs_ephemeral() {
        for image in [None, Some(r"C:\shots\a b.png")] {
            let args = codex_args("W", image, &[], false);
            println!("{args:?}");
            assert_eq!(
                args.iter().filter(|arg| *arg == "--ephemeral").count(),
                1,
                "{args:?}"
            );
            let skip = args
                .iter()
                .position(|arg| arg == "--skip-git-repo-check")
                .unwrap();
            assert_eq!(
                args.get(skip + 1).map(String::as_str),
                Some("--ephemeral"),
                "{args:?}"
            );

            let script = wsl_run_script(&codex_wsl_script("/srv/work dir", &[], false), "P", image);
            println!("{script}");
            assert_eq!(script.matches("--ephemeral").count(), 1, "{script}");
            assert!(
                script.contains("'--skip-git-repo-check' '--ephemeral'"),
                "{script}"
            );
        }
    }

    /// Every index at which `flag` appears in `args`.
    fn positions(args: &[String], flag: &str) -> Vec<usize> {
        args.iter()
            .enumerate()
            .filter(|(_, arg)| *arg == flag)
            .map(|(at, _)| at)
            .collect()
    }

    #[test]
    fn claude_children_are_locked_down() {
        let prompt = "You are Sage. It's $(x) `y`";
        let args = claude_args("claude-haiku-4-5", prompt, false);
        println!("{args:?}");
        let after = |flag: &str| {
            let at = positions(&args, flag);
            assert_eq!(at.len(), 1, "{flag} in {args:?}");
            args.get(at[0] + 1).map(String::as_str)
        };
        for flag in [
            "--safe-mode",
            "--strict-mcp-config",
            "--no-session-persistence",
        ] {
            assert_eq!(positions(&args, flag).len(), 1, "{flag} in {args:?}");
        }
        assert_eq!(after("--permission-mode"), Some("dontAsk"));
        assert_eq!(after("--tools"), Some(""));
        assert_eq!(after("--disallowedTools"), Some("mcp__*"));
        assert_eq!(after("--model"), Some("claude-haiku-4-5"));
        assert_eq!(after("--system-prompt"), Some(prompt));

        let script = claude_wsl_script("claude-haiku-4-5", prompt, false);
        println!("{script}");
        assert!(script.starts_with("claude "), "{script}");
        for flag in [
            "'--safe-mode'",
            "'--strict-mcp-config'",
            "'--permission-mode' 'dontAsk'",
            "'--tools' ''",
            "'--disallowedTools' 'mcp__*'",
            "'--no-session-persistence'",
        ] {
            assert_eq!(script.matches(flag).count(), 1, "{flag} in {script}");
        }
        assert!(script.contains(&shell_escape(prompt)), "{script}");
    }

    #[test]
    fn codex_children_are_locked_down() {
        for image in [None, Some(r"C:\shots\a b.png")] {
            let args = codex_args("W", image, &[], false);
            println!("{args:?}");
            let exec = positions(&args, "exec");
            assert_eq!(exec.len(), 1, "{args:?}");
            let disable = positions(&args, "--disable");
            assert_eq!(disable.len(), 1, "{args:?}");
            assert!(disable[0] < exec[0], "--disable must come before exec");
            assert_eq!(
                args.get(disable[0] + 1).map(String::as_str),
                Some("shell_tool")
            );
            let ignore = positions(&args, "--ignore-user-config");
            assert_eq!(ignore.len(), 1, "{args:?}");
            assert!(ignore[0] > exec[0], "--ignore-user-config must follow exec");

            let script = wsl_run_script(&codex_wsl_script("/srv/work dir", &[], false), "P", image);
            println!("{script}");
            assert_eq!(script.matches(" 'exec' ").count(), 1, "{script}");
            let (before, after) = script.split_once(" 'exec' ").unwrap();
            assert_eq!(
                before.matches("'--disable' 'shell_tool'").count(),
                1,
                "{script}"
            );
            assert!(!after.contains("--disable"), "{script}");
            assert_eq!(after.matches("--ignore-user-config").count(), 1, "{script}");
            assert!(!before.contains("--ignore-user-config"), "{script}");
        }
    }

    /// Nobody asked for a search, so none may be sent: Codex searches unless it
    /// is told not to, and Claude has no tool to search with.
    #[test]
    fn no_request_searches_unasked() {
        let codex = codex_args("W", None, &[], false);
        let script = codex_wsl_script("W", &[], false);
        let claude = claude_args(DEFAULT_CLAUDE_MODEL, "P", false);
        let claude_script = claude_wsl_script(DEFAULT_CLAUDE_MODEL, "P", false);
        println!("{codex:?}\n{script}\n{claude:?}\n{claude_script}");
        let at = positions(&codex, "web_search=disabled");
        assert_eq!(at.len(), 1);
        assert_eq!(codex.get(at[0] - 1).map(String::as_str), Some("-c"));
        assert!(at[0] < positions(&codex, "exec")[0]);
        assert_eq!(script.matches("'-c' 'web_search=disabled'").count(), 1);
        for line in [
            codex.join(" "),
            script.clone(),
            claude.join(" "),
            claude_script,
        ] {
            for word in ["live", "cached", "--search", "WebSearch", "WebFetch"] {
                assert!(!line.contains(word), "{word} in {line}");
            }
        }
        // The same words in both modes: none needs an escape here.
        assert_eq!(
            script.replace('\'', ""),
            format!("codex {}", codex.join(" "))
        );
    }

    /// A searching Codex asks the index, never the live web, and gets nothing
    /// else, in both modes.
    #[test]
    fn a_searching_codex_gets_only_the_index() {
        let args = codex_args("W", None, &[], true);
        let line = args.join(" ");
        println!("{line}");
        assert_eq!(line.matches("-c web_search=cached ").count(), 1);
        assert_eq!(line.matches("web_search").count(), 1);
        assert!(!line.contains("live") && !line.contains("--search"));
        assert_eq!(
            line.replace("=cached", "=disabled"),
            codex_args("W", None, &[], false).join(" ")
        );
        assert_eq!(
            codex_wsl_script("W", &[], true).replace('\'', ""),
            format!("codex {line}")
        );
    }

    /// A searching request gets its one tool and no other, in both modes.
    #[test]
    fn a_searching_claude_gets_only_the_search() {
        let args = claude_args(DEFAULT_CLAUDE_MODEL, "P", true);
        let line = args.join(" ");
        println!("{line}");
        assert!(
            line.contains(" --tools WebSearch --allowedTools WebSearch --disallowedTools mcp__* ")
        );
        assert_eq!(line.matches("WebSearch").count(), 2);
        assert!(!line.contains("WebFetch") && !args.contains(&String::new()));
        let plain = claude_args(DEFAULT_CLAUDE_MODEL, "P", false);
        let others = |args: &[String]| -> Vec<String> {
            let mut args = args.to_vec();
            args.retain(|arg| !["WebSearch", "--allowedTools", ""].contains(&arg.as_str()));
            args
        };
        assert_eq!(others(&args), others(&plain), "nothing else differs");
        assert_eq!(
            claude_wsl_script(DEFAULT_CLAUDE_MODEL, "P", true).replace('\'', ""),
            format!("claude {line}")
        );
    }

    /// Only Codex's refusal of a switch that may be left out names one: not a
    /// warning about it, another error, or a setting that must stay.
    #[test]
    fn only_a_refusal_names_a_switch() {
        let refusal = |name: &str| {
            format!(
                "Error: unknown configuration field `{name}` for -c/--config. \
                 Use a dedicated flag."
            )
        };
        for name in CODEX_SWITCHES {
            let tail = ["WARNING: proceeding".to_owned(), refusal(name)];
            assert_eq!(refused_switch(&tail), Some(name));
        }
        for line in [
            refusal("web_search"),
            refusal("features.shell_tool"),
            refusal("features.invented"),
            refusal("features.hooks.more"),
            "Warning: -c/--config for agents.enabled is deprecated.".to_owned(),
            "ERROR: unexpected status 401 Unauthorized, features.hooks".to_owned(),
            "Error: unknown configuration field `features.hooks".to_owned(),
            String::new(),
        ] {
            assert_eq!(refused_switch(std::slice::from_ref(&line)), None, "{line}");
        }
    }

    /// What a Codex that no longer knows `agents.enabled` says: it takes the
    /// name for one of the user's agents and never repeats it.
    const UNNAMED_REFUSAL: &str = "Error loading config.toml: invalid type: boolean `false`, \
        expected struct AgentRoleToml\nin `agents`";

    /// That error stands for the one switch under `agents`, and only whole.
    #[test]
    fn a_config_error_in_agents_is_a_refusal_of_that_switch() {
        let tail = |text: &str| text.lines().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(
            refused_switch(&tail(UNNAMED_REFUSAL)),
            Some("agents.enabled")
        );
        for text in [
            "Error loading config.toml: invalid type: boolean `false`",
            "in `agents`",
            "Error loading config.toml: invalid type: boolean `false`\nin `features`",
            "Error loading config.toml: invalid type: boolean `false`\nin `agents.reviewer`",
            "Error loading rules:\nin `agents`",
        ] {
            assert_eq!(refused_switch(&tail(text)), None, "{text}");
        }
    }

    /// The request goes out again without it, and keeps the other seven.
    #[tokio::test]
    async fn a_config_error_in_agents_does_not_cost_the_answer() {
        for mode in BOTH_MODES {
            let codex = Picky {
                refuses: vec![("agents.enabled", UNNAMED_REFUSAL.to_owned())],
                first: None,
            };
            let run = PickyRun::new("agents", mode, &codex);
            let (result, shown) = run.ask().await;
            assert_eq!(result, Ok(()), "{mode:?}");
            assert_eq!(shown.trim(), "Go north.", "{mode:?}");
            let (_, others) = CODEX_SWITCHES.split_last().unwrap();
            assert_eq!(
                run.starts(),
                [CODEX_SWITCHES.to_vec(), others.to_vec()],
                "{mode:?}"
            );
        }
    }

    #[test]
    fn a_refused_switch_is_kept_once() {
        let refused = no_refusals();
        assert!(refused.add("features.hooks"));
        assert!(!refused.add("features.hooks"), "told twice");
        assert_eq!(refused.list(), ["features.hooks"]);
    }

    thread_local! {
        /// The stand-in Codex `picky_native` runs on this test's thread.
        static PICKY: std::cell::RefCell<std::path::PathBuf> = std::cell::RefCell::default();
    }

    thread_local! {
        /// The file `typing_native` prints on this test's thread.
        static TYPED: std::cell::RefCell<std::path::PathBuf> = std::cell::RefCell::default();
    }

    /// A stand-in for either CLI that prints the file in `TYPED`.
    fn typing_native(_name: &str) -> std::process::Command {
        let file = TYPED.with_borrow(Clone::clone);
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("cmd.exe");
            cmd.raw_arg(format!("/d /c type \"{}\"& rem ", file.display()));
            cmd
        }
        #[cfg(unix)]
        {
            let mut cmd = std::process::Command::new("sh");
            cmd.args(["-c", "cat \"$0\""]).arg(file);
            cmd
        }
    }

    /// Ask `cli`, which is on the PATH or in WSL and prints `lines`, one
    /// question; returns the result and the text shown.
    async fn ask_typing(
        cli: &str,
        mode: CliMode,
        search: bool,
        lines: &[&str],
    ) -> (Result<(), String>, String) {
        let (result, shown) = findings_typing(cli, mode, search, lines).await;
        (result.map(drop), shown)
    }

    /// `ask_typing`, with what the search found.
    async fn findings_typing(
        cli: &str,
        mode: CliMode,
        search: bool,
        lines: &[&str],
    ) -> (Result<SearchFindings, String>, String) {
        // Two tests may ask at the same time.
        static ASKED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let asked = ASKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("typing-{cli}-{asked}");
        let root = fresh_dir(&name);
        let file = root.join("stream");
        std::fs::write(&file, format!("{}\n", lines.join("\n"))).unwrap();
        let shell = file.display();
        let _wsl = (mode == CliMode::Wsl).then(|| {
            install_fake_wsl(
                &name,
                &format!("cat >/dev/null; echo {WSL_SENTINEL}; cat '{shell}'"),
                &format!("findstr . >nul\r\necho {WSL_SENTINEL}\r\ntype \"{shell}\""),
            )
        });
        TYPED.set(file);
        let clis = Clis {
            request_id: 1,
            search,
            found: CliConfig {
                claude: mode,
                codex: mode,
                codex_workdir: "work".to_owned(),
            },
            native: typing_native,
            refused: no_refusals(),
        };
        let mut shown = String::new();
        let on_chunk = |text: String| {
            shown.push_str(&text);
            Ok(())
        };
        let messages = [msg("user", "QUESTION-TEXT")];
        let dir = Some(root.as_path());
        let result = match cli {
            "claude" => {
                let model = DEFAULT_CLAUDE_MODEL;
                stream_claude(&clis, model, "S", &messages, None, dir, on_chunk).await
            }
            _ => stream_codex(&clis, "S", &messages, dir, None, on_chunk).await,
        };
        std::fs::remove_dir_all(&root).unwrap();
        println!("{mode:?}: {result:?} {shown:?}");
        (result, shown)
    }

    fn picky_native(name: &str) -> std::process::Command {
        assert_eq!(name, "codex");
        let file = PICKY.with_borrow(Clone::clone);
        // Run by `sh`, not executed itself: see `install_fake_wsl`.
        if cfg!(windows) {
            return std::process::Command::new(file);
        }
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.arg(file);
        cmd
    }

    /// What a stand-in Codex does: it ends with the error `says` when its
    /// arguments hold `when`, for the first such pair, else answers.
    struct Picky {
        refuses: Vec<(&'static str, String)>,
        /// Prints this before it looks at its arguments.
        first: Option<&'static str>,
    }

    impl Picky {
        fn refusing(names: &[&'static str]) -> Self {
            let says =
                |name| format!("Error: unknown configuration field `{name}` for -c/--config.");
            Self {
                refuses: names.iter().map(|name| (*name, says(*name))).collect(),
                first: None,
            }
        }

        /// The stand-in as a `sh` script. It wants the screenshot to exist and
        /// the question on stdin.
        fn unix(&self, starts: &str) -> String {
            use std::fmt::Write as _;
            let mut body = format!("printf '%s\\n' \"$*\" >> '{starts}'\n");
            if let Some(text) = self.first {
                writeln!(body, "printf '%s\\n' '{text}'").unwrap();
            }
            for (when, says) in &self.refuses {
                writeln!(
                    body,
                    "case \"$*\" in *'{when}'*) printf '%s\\n' '{says}' >&2; exit 1;; esac"
                )
                .unwrap();
            }
            body + "for last; do :; done\n[ -f \"${last#--image=}\" ] || exit 4\n\
                    grep -q QUESTION-TEXT || exit 3\n"
                + &format!(
                    "printf '%s\\n' '{}' '{CODEX_DONE}'\n",
                    codex_message("Go north.")
                )
        }

        /// The stand-in as a batch file. `args` puts its arguments on a pipe or
        /// in a file; `answer` ends it.
        fn windows(&self, args: &str, starts: &str, answer: &str) -> String {
            use std::fmt::Write as _;
            let mut body = format!("{args}>>\"{starts}\"\r\n");
            if let Some(text) = self.first {
                write!(body, "echo {text}\r\n").unwrap();
            }
            for (when, says) in &self.refuses {
                let says = says.replace('\n', "& >&2 echo ");
                write!(
                    body,
                    "{args}|findstr /c:\"{when}\" >nul && (>&2 echo {says}& exit /b 1)\r\n"
                )
                .unwrap();
            }
            body + answer
        }
    }

    /// "Go north." as a batch file prints it.
    fn batch_answer() -> String {
        format!(
            "echo {}\r\necho {CODEX_DONE}\r\n",
            codex_message("Go north.")
        )
    }

    /// A request to a stand-in Codex on the PATH or in WSL, and what it left.
    struct PickyRun {
        wsl: Option<FakeWslGuard>,
        root: std::path::PathBuf,
        clis: Clis,
    }

    impl PickyRun {
        fn new(name: &str, mode: CliMode, codex: &Picky) -> Self {
            let name = format!("picky-{name}-{mode:?}");
            let (wsl, root) = if mode == CliMode::Wsl {
                Self::in_wsl(&name, codex)
            } else {
                let root = fresh_dir(&name);
                let starts = root.join("starts").display().to_string();
                let (file, body) = if cfg!(windows) {
                    let answer = format!(
                        "findstr QUESTION-TEXT >nul || exit /b 3\r\n{}",
                        batch_answer()
                    );
                    let body = codex.windows("echo %*", &starts, &answer);
                    ("codex.cmd", format!("@echo off\r\n{body}"))
                } else {
                    ("codex", codex.unix(&starts))
                };
                std::fs::write(root.join(file), body).unwrap();
                std::fs::create_dir(root.join("files")).unwrap();
                PICKY.set(root.join(file));
                (None, root)
            };
            let clis = Clis {
                request_id: 1,
                search: false,
                found: CliConfig {
                    claude: CliMode::Unavailable,
                    codex: mode,
                    codex_workdir: "work".to_owned(),
                },
                native: picky_native,
                refused: no_refusals(),
            };
            Self { wsl, root, clis }
        }

        /// On Unix the script runs in a real `bash`; on Windows the fake looks
        /// for the arguments in the script it is given.
        #[cfg(unix)]
        fn in_wsl(name: &str, codex: &Picky) -> (Option<FakeWslGuard>, std::path::PathBuf) {
            let starts = std::env::temp_dir()
                .join(format!("aigc-test-fake-wsl-{name}-{}", std::process::id()))
                .join("starts");
            let body = codex.unix(&starts.display().to_string());
            let (fake, root) = install_profiled_wsl(name, "", &[("codex", &body)]);
            (Some(fake), root)
        }

        #[cfg(windows)]
        fn in_wsl(name: &str, codex: &Picky) -> (Option<FakeWslGuard>, std::path::PathBuf) {
            let root = std::env::temp_dir()
                .join(format!("aigc-test-fake-wsl-{name}-{}", std::process::id()));
            let script = root.join("script").display().to_string();
            let starts = root.join("starts").display().to_string();
            let body = codex.windows(&format!("type \"{script}\""), &starts, &batch_answer());
            let fake = install_fake_wsl(
                name,
                "",
                &format!(
                    "findstr . >\"{script}\"\r\necho {WSL_SENTINEL}\r\n>&2 echo {WSL_SENTINEL}\r\n{body}"
                ),
            );
            std::fs::create_dir(root.join("files")).unwrap();
            (Some(fake), root)
        }

        /// Ask one question with a screenshot; returns the result and the text
        /// shown, once no file is left of it.
        async fn ask(&self) -> (Result<(), String>, String) {
            let mut shown = String::new();
            let files = self.root.join("files");
            let result = stream_codex(
                &self.clis,
                "SYSTEM-TEXT",
                &[msg("user", "QUESTION-TEXT")],
                Some(&files),
                Some(b"PNG"),
                |text| {
                    shown.push_str(&text);
                    Ok(())
                },
            )
            .await;
            println!("{result:?} {shown:?}");
            assert_eq!(
                std::fs::read_dir(files).unwrap().count(),
                0,
                "a file is left"
            );
            (result.map(drop), shown)
        }

        /// The settings each start got turned off, one list per start.
        fn starts(&self) -> Vec<Vec<&'static str>> {
            let starts = std::fs::read_to_string(self.root.join("starts")).unwrap();
            println!("{starts}");
            starts
                .lines()
                .map(|line| {
                    for kept in ["web_search=disabled", "shell_tool", "--image="] {
                        assert!(line.contains(kept), "no {kept} in {line}");
                    }
                    CODEX_SWITCHES
                        .into_iter()
                        .filter(|name| line.contains(&format!("{name}=false")))
                        .collect()
                })
                .collect()
        }
    }

    impl Drop for PickyRun {
        fn drop(&mut self) {
            // The WSL guard deletes its own folder.
            if self.wsl.is_none() {
                crate::util::log_if_err(
                    "remove the test's Codex",
                    std::fs::remove_dir_all(&self.root),
                );
            }
        }
    }

    const BOTH_MODES: [CliMode; 2] = [CliMode::Native, CliMode::Wsl];

    /// An update that drops two switches costs two unseen starts, once: the
    /// question is answered, and the next one is not refused again.
    #[tokio::test]
    async fn a_refused_switch_does_not_cost_the_answer() {
        for mode in BOTH_MODES {
            let codex = Picky::refusing(&["features.hooks", "features.goals"]);
            let run = PickyRun::new("two", mode, &codex);
            for _ in 0..2 {
                let (result, shown) = run.ask().await;
                assert_eq!(result, Ok(()), "{mode:?}");
                assert_eq!(shown.trim(), "Go north.", "{mode:?}");
            }
            let without = |gone: &[&str]| {
                let mut names = CODEX_SWITCHES.to_vec();
                names.retain(|name| !gone.contains(name));
                names
            };
            let both = without(&["features.hooks", "features.goals"]);
            assert_eq!(both.len(), 6);
            assert_eq!(
                run.starts(),
                [
                    without(&[]),
                    without(&["features.hooks"]),
                    both.clone(),
                    both
                ],
                "{mode:?}"
            );
        }
    }

    /// A Codex that knows none of the switches is started nine times and still
    /// told not to search or run commands (`starts` checks every line).
    #[tokio::test]
    async fn every_switch_can_be_refused_but_not_the_search_one() {
        for mode in BOTH_MODES {
            let run = PickyRun::new("all", mode, &Picky::refusing(&CODEX_SWITCHES));
            let (result, shown) = run.ask().await;
            assert_eq!(result, Ok(()), "{mode:?}");
            assert_eq!(shown.trim(), "Go north.", "{mode:?}");
            let sent: Vec<usize> = run.starts().iter().map(Vec::len).collect();
            assert_eq!(sent, [8, 7, 6, 5, 4, 3, 2, 1, 0], "{mode:?}");
        }
    }

    /// With every switch in place a step of a new kind is only logged. With one
    /// left out it may be what the switch held back, so it ends the request.
    #[tokio::test]
    async fn a_new_step_ends_the_request_once_a_switch_is_missing() {
        for mode in BOTH_MODES {
            let codex = Picky {
                refuses: Vec::new(),
                first: Some(r#"{"type":"item.started","item":{"type":"invented_kind"}}"#),
            };
            let run = PickyRun::new("new-step", mode, &codex);
            let (result, shown) = run.ask().await;
            assert_eq!((result, shown.trim()), (Ok(()), "Go north."), "{mode:?}");

            assert!(run.clis.refused.add("features.hooks"));
            let (result, shown) = run.ask().await;
            let error = "Stopped: Codex used a tool this version of Sage does not know. \
                         An update of Sage or another provider helps.";
            assert_eq!(
                (result, shown.trim()),
                (Err(error.to_owned()), ""),
                "{mode:?}"
            );
        }
    }

    /// A refusal that is not of a switch, or that comes after output, even an
    /// event without text, is the error the user sees; Codex is not started
    /// again and forgets nothing.
    #[tokio::test]
    async fn any_other_refusal_is_shown_and_starts_nothing_again() {
        let picky = |when, says: &str, first| Picky {
            refuses: vec![(when, says.to_owned())],
            first,
        };
        let unknown =
            |name| format!("Error: unknown configuration field `{name}` for -c/--config.");
        let shell = "Error: Unknown feature flag: shell_tool";
        for mode in BOTH_MODES {
            for (label, codex) in [
                ("search", Picky::refusing(&["web_search"])),
                ("shell", picky("shell_tool", shell, None)),
                (
                    "unlisted",
                    picky("exec", &unknown("features.invented"), None),
                ),
                (
                    "late",
                    picky(
                        "exec",
                        &unknown("features.hooks"),
                        Some(r#"{"type":"turn.started"}"#),
                    ),
                ),
            ] {
                let says = codex.refuses[0].1.clone();
                let run = PickyRun::new(label, mode, &codex);
                let (result, text) = run.ask().await;
                assert_eq!(result, Err(format!("Codex CLI failed: {says}")), "{label}");
                assert_eq!(text, "", "{label} {mode:?}");
                assert_eq!(run.starts(), [CODEX_SWITCHES.to_vec()], "{label} {mode:?}");
                assert!(run.clis.refused.list().is_empty(), "{label} {mode:?}");
            }
        }
    }

    /// Stop, or the total time limit, may come while Codex runs for the second
    /// time: dropping the request ends that process and deletes its files.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_request_dropped_after_a_refusal_leaves_nothing() {
        let run = PickyRun::new(
            "drop",
            CliMode::Native,
            &Picky::refusing(&["features.hooks"]),
        );
        let pid_file = run.root.join("pid");
        let codex = run.root.join("codex");
        let body = std::fs::read_to_string(&codex).unwrap();
        let hang = format!("echo $$ > '{}'; exec sleep 60\n", pid_file.display());
        let (before, _answer) = body.rsplit_once("printf").unwrap();
        std::fs::write(&codex, format!("{before}{hang}")).unwrap();
        let files = run.root.join("files");
        let started = async {
            loop {
                let pid = std::fs::read_to_string(&pid_file).unwrap_or_default();
                if pid.ends_with('\n') {
                    break pid.trim().to_owned();
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        let pid = tokio::select! {
            (result, _) = run.ask() => panic!("the request ended: {result:?}"),
            pid = tokio::time::timeout(std::time::Duration::from_secs(30), started) => pid.unwrap(),
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while runs(&pid) && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(!runs(&pid), "Codex outlived its request");
        assert_eq!(run.starts().len(), 2);
        assert_eq!(
            std::fs::read_dir(files).unwrap().count(),
            0,
            "a file is left"
        );
    }

    // ---------------- what Claude's stream may hold ----------------

    const SEARCH_INIT: &str = r#"{"type":"system","subtype":"init","tools":["WebSearch"],"mcp_servers":[],"permissionMode":"dontAsk"}"#;
    const NORTH: &str = r#"{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Go north."}}}"#;
    const RESULT: &str = r#"{"type":"result","subtype":"success","is_error":false}"#;

    /// An `assistant` frame that uses `tool`, below another one if `nested`.
    fn tool_use(kind: &str, tool: &str, nested: bool) -> String {
        let parent = if nested { "\"toolu_1\"" } else { "null" };
        format!(
            r#"{{"type":"assistant","parent_tool_use_id":{parent},"message":{{"content":[{{"type":"text","text":"x"}},{{"type":"{kind}","id":"toolu_2","name":"{tool}","input":{{"query":"invented boss"}}}}]}}}}"#
        )
    }

    /// The first error `lines` end in, read by an answer with or without
    /// search whose CLI then exits well; none if they are an answer.
    fn claude_error(search: bool, lines: &[&str]) -> Option<String> {
        let mut parser = ClaudeParser::new(1, search);
        for line in lines {
            if let Some(Parsed::Error(message)) = parser.line(line) {
                return Some(message);
            }
        }
        parser.end(true)
    }

    /// What Claude 2.1 printed for a searched answer an invented provider gave,
    /// without the fields nothing reads. Its search is one top-level tool use:
    /// the search's own step does not show.
    const CLAUDE_SEARCHED: [&str; 10] = [
        r#"{"type":"system","subtype":"ui_invalidate","event":"ui.render"}"#,
        r#"{"type":"system","subtype":"init","tools":["WebSearch"],"mcp_servers":[],"model":"claude-haiku-4-5","permissionMode":"dontAsk","slash_commands":["compact"],"output_style":"default"}"#,
        r#"{"type":"system","subtype":"status","status":"requesting"}"#,
        r#"{"type":"stream_event","event":{"type":"message_start","message":{"role":"assistant","content":[]}},"parent_tool_use_id":null}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"I will look that up."}},"parent_tool_use_id":null}"#,
        r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"toolu_1","name":"WebSearch","input":{"query":"foo boss weakness"}}]},"parent_tool_use_id":null}"#,
        r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"Web search results"}]},"parent_tool_use_id":null,"tool_use_result":{"query":"foo boss weakness","results":[{"tool_use_id":"srvtoolu_1","content":[{"title":"Foo guide","url":"https://example.com/foo"},{"title":"Foo wiki","url":"https://example.org/wiki/foo"}]},"Foo is weak to fire."],"searchCount":1}}"#,
        r#"{"type":"stream_event","event":{"type":"message_start","message":{"role":"assistant","content":[]}},"parent_tool_use_id":null}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Go north."}},"parent_tool_use_id":null}"#,
        r#"{"type":"result","subtype":"success","is_error":false,"api_error_status":null,"result":"Go north."}"#,
    ];

    #[test]
    fn claude_answers_in_the_shape_it_really_prints() {
        let shown = |search: bool, lines: &[&str]| {
            let mut parser = ClaudeParser::new(1, search);
            let mut shown = String::new();
            for line in lines {
                match parser.line(line) {
                    Some(Parsed::Text(text)) => shown.push_str(&text),
                    other => assert_eq!(other, None, "{line}"),
                }
            }
            assert_eq!(parser.end(true), None);
            shown
        };
        let searched = shown(true, &CLAUDE_SEARCHED);
        assert_eq!(searched, "I will look that up.\n\nGo north.");

        let init = CLAUDE_SEARCHED[1].replace("\"WebSearch\"", "");
        let plain = [CLAUDE_SEARCHED[0], &init, CLAUDE_SEARCHED[2]];
        let plain = [&plain, &CLAUDE_SEARCHED[7..]].concat();
        assert_eq!(shown(false, &plain), "Go north.");
    }

    /// What `lines` tell of a search, and that they end no request.
    fn findings_of(mut parser: impl StreamParser, lines: &[&str]) -> SearchFindings {
        for line in lines {
            let parsed = parser.line(line);
            assert!(!matches!(parsed, Some(Parsed::Error(_))), "{line}");
        }
        let found = parser.found();
        println!("{found:?}");
        found
    }

    fn found(queries: &[&str], pages: &[(&str, &str)], failed: bool) -> SearchFindings {
        SearchFindings {
            queries: queries.iter().map(|query| (*query).to_owned()).collect(),
            sources: pages
                .iter()
                .map(|(title, url)| ((*title).to_owned(), (*url).to_owned()))
                .collect(),
            failed,
        }
    }

    const GUIDE: (&str, &str) = ("Foo guide", "https://example.com/foo");
    const WIKI: (&str, &str) = ("Foo wiki", "https://example.org/wiki/foo");

    #[test]
    fn claude_tells_what_it_searched() {
        let claude =
            |search: bool, lines: &[&str]| findings_of(ClaudeParser::new(1, search), lines);
        let (asked, result) = (CLAUDE_SEARCHED[5], CLAUDE_SEARCHED[6]);
        let both = found(&["foo boss weakness"], &[GUIDE, WIKI], false);
        assert_eq!(claude(true, &CLAUDE_SEARCHED), both);

        // A nested step repeats what the search itself reports.
        let nested = |line: &str| {
            line.replace(
                "\"parent_tool_use_id\":null",
                "\"parent_tool_use_id\":\"toolu_1\"",
            )
        };
        let nested_step = nested(asked).replace("WebSearch", "web_search");
        let lines = [SEARCH_INIT, &nested_step, &nested(result)];
        assert_eq!(claude(true, &lines), SearchFindings::default());

        let unasked = claude(false, &[CLAUDE_INIT, result]);
        assert_eq!(unasked, SearchFindings::default(), "nobody asked for it");

        let failed = r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"Web search results"}]},"parent_tool_use_id":null,"tool_use_result":{"query":"foo boss weakness","results":["Web search error: unavailable","I could not search."],"searchCount":0}}"#;
        let refused = r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","is_error":true,"content":"no"}]},"parent_tool_use_id":null,"tool_use_result":"Error: no"}"#;
        for line in [failed, refused] {
            assert_eq!(
                claude(true, &[SEARCH_INIT, asked, line]),
                found(&["foo boss weakness"], &[], true),
                "{line}"
            );
        }
    }

    #[test]
    fn codex_tells_what_it_searched() {
        let codex = |search: bool, lines: &[&str]| findings_of(CodexParser::new(1, search), lines);
        for lines in CODEX_SEARCHED {
            let once = found(&["foo boss weakness"], &[GUIDE], false);
            assert_eq!(codex(true, lines), once);
        }
        let started = CODEX_SEARCHED[0][2].replace("item.completed", "item.started");
        assert_eq!(codex(true, &[&started]), SearchFindings::default());

        // A search that failed before it began has no step of its own.
        for (step, failed) in [("item.completed", true), ("item.started", false)] {
            let line = format!(
                r#"{{"type":"{step}","item":{{"type":"tool_call","tool":"webrun","query":"foo"}}}}"#
            );
            assert_eq!(codex(true, &[&line]), found(&[], &[], failed), "{line}");
        }
        let script = r#"{"type":"item.completed","item":{"type":"tool_call","tool":"exec"}}"#;
        assert_eq!(codex(true, &[script]), SearchFindings::default());

        // What a step reports as its query is an address, or a part of one
        // query, unless it is a plain search.
        for (query, action, queries) in [
            (
                "https://example.com/foo",
                r#"{"type":"open_page","url":"https://example.com/foo"}"#,
                &[][..],
            ),
            (
                "'fire' in https://example.com/foo",
                r#"{"type":"find_in_page","url":"https://example.com/foo","pattern":"fire"}"#,
                &[],
            ),
            (
                "foo boss ...",
                r#"{"type":"search","queries":["foo boss","foo fire"]}"#,
                &["foo boss", "foo fire"],
            ),
            (
                "foo",
                r#"{"type":"search","query":"foo","queries":[]}"#,
                &["foo"],
            ),
        ] {
            let line = format!(
                r#"{{"type":"item.completed","item":{{"type":"web_search","query":"{query}","action":{action}}}}}"#
            );
            assert_eq!(codex(true, &[&line]), found(queries, &[], false), "{line}");
        }
    }

    /// What a CLI found reaches the caller with the answer, however the CLI is
    /// installed.
    #[tokio::test]
    async fn a_searched_answer_brings_what_was_found() {
        let codex = [CODEX_SEARCHED[1], &[CODEX_DONE]].concat();
        for mode in BOTH_MODES {
            let (result, shown) = findings_typing("claude", mode, true, &CLAUDE_SEARCHED).await;
            let both = found(&["foo boss weakness"], &[GUIDE, WIKI], false);
            assert_eq!(result, Ok(both));
            assert_eq!(shown, "I will look that up.\n\nGo north.");

            let (result, shown) = findings_typing("codex", mode, true, &codex).await;
            let one = found(&["foo boss weakness"], &[GUIDE], false);
            assert_eq!((result, shown.as_str()), (Ok(one), "Go north."));
        }
    }

    /// Whatever Claude does that the request did not ask for ends it, with a
    /// text that names it.
    #[test]
    fn claude_is_stopped_when_it_leaves_its_limits() {
        let mode = |mode: &str| CLAUDE_INIT.replace("dontAsk", mode);
        let status = r#"{"type":"system","subtype":"status"}"#;
        let started = r#"{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_start","content_block":{"type":"tool_use","name":"Read"}}}"#;
        let user = r#"{"type":"user","message":{"content":[]}}"#;
        let bash = tool_use("tool_use", "Bash", false);
        let search = tool_use("tool_use", "WebSearch", false);
        let fetch = tool_use("tool_use", "WebFetch", false);
        let own_step = tool_use("server_tool_use", "web_search", false);
        let nested = tool_use("tool_use", "Bash", true);
        let nested_step = tool_use("server_tool_use", "web_search", true);
        let (auto, later) = (mode("auto"), mode("plan"));
        let no_mode = CLAUDE_INIT.replace("permissionMode", "other");
        let early = "answered before";
        for (search, lines, named) in [
            (false, &[auto.as_str(), NORTH][..], "(auto)"),
            (false, &[no_mode.as_str(), NORTH], "(no name)"),
            (false, &[CLAUDE_INIT, NORTH, &later], "(plan)"),
            (false, &[status, NORTH, CLAUDE_INIT], early),
            (false, &[&bash], early),
            (false, &[user], early),
            (false, &[RESULT], early),
            (false, &[status], "did not report"),
            (false, &[CLAUDE_INIT, &bash], "(Bash)"),
            (false, &[CLAUDE_INIT, started], "(Read)"),
            (false, &[CLAUDE_INIT, &search], "(WebSearch)"),
            (false, &[CLAUDE_INIT, &nested_step], "(web_search)"),
            (true, &[SEARCH_INIT, &fetch], "(WebFetch)"),
            (true, &[SEARCH_INIT, &own_step], "(web_search)"),
            (true, &[SEARCH_INIT, &search, &nested], "(Bash)"),
        ] {
            let error = claude_error(search, lines);
            println!("search {search}: {error:?}");
            let error = error.unwrap();
            assert!(
                error.starts_with("Stopped: ") && error.contains(named),
                "{named}: {error}"
            );
        }
    }

    /// A tool or server nobody asked for that is only listed, a search with its
    /// own step, and lines that are no frames, cost no answer.
    #[test]
    fn claude_is_not_stopped_for_what_it_lists() {
        let listed = CLAUDE_INIT
            .replace("\"tools\":[]", "\"tools\":[\"Invented\"]")
            .replace(
                "[],\"perm",
                "[{\"name\":\"invented\",\"status\":\"connected\"}],\"perm",
            );
        assert_eq!(listed.matches("nvented").count(), 2);
        let search = tool_use("tool_use", "WebSearch", false);
        let step = tool_use("server_tool_use", "web_search", true);
        let status = r#"{"type":"system","subtype":"status"}"#;
        for (search, lines) in [
            (false, &["a banner", status, &listed, NORTH, RESULT][..]),
            (true, &[SEARCH_INIT, &search, &step, NORTH, RESULT]),
        ] {
            assert_eq!(claude_error(search, lines), None);
        }
    }

    /// Claude's own reason wins, also when it failed before it started; one
    /// that failed without a reason leaves it to stderr.
    #[test]
    fn a_claude_that_fails_before_init_gives_its_own_reason() {
        let failed =
            r#"{"type":"result","subtype":"success","is_error":true,"result":"Please log in."}"#;
        assert_eq!(
            claude_error(false, &[failed]).as_deref(),
            Some("Please log in.")
        );
        let mut parser = ClaudeParser::new(1, false);
        assert_eq!(parser.line(r#"{"type":"system","subtype":"status"}"#), None);
        assert_eq!(parser.end(false), None);
        assert_eq!(claude_error(false, &["a banner"]), None, "it said nothing");
    }

    /// The messages around a search are paragraphs of their own, a nested one
    /// is not shown, and without search nothing is put between two pieces.
    #[test]
    fn claude_text_is_joined_by_message() {
        let start =
            r#"{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_start"}}"#;
        let nested = NORTH.replace("null", "\"toolu_1\"");
        for (search, init, expected) in [
            (false, CLAUDE_INIT, "Go north.Go north.Go north."),
            (true, SEARCH_INIT, "Go north.\n\nGo north.Go north."),
        ] {
            let mut parser = ClaudeParser::new(1, search);
            let mut shown = String::new();
            for line in [init, start, NORTH, start, &nested, NORTH, NORTH] {
                match parser.line(line) {
                    Some(Parsed::Text(text)) => shown.push_str(&text),
                    other => assert_eq!(other, None),
                }
            }
            assert_eq!(shown, expected, "search {search}");
        }
    }

    /// The same through the whole path, on the PATH and in WSL: the text shown
    /// before a stop stays.
    #[tokio::test]
    async fn a_claude_request_is_checked_as_it_runs() {
        let bash = tool_use("tool_use", "Bash", false);
        let search = tool_use("tool_use", "WebSearch", false);
        for mode in BOTH_MODES {
            let answered = [SEARCH_INIT, &search, NORTH, RESULT];
            let (result, shown) = ask_typing("claude", mode, true, &answered).await;
            assert_eq!((result, shown.as_str()), (Ok(()), "Go north."));

            let stopped = [CLAUDE_INIT, NORTH, &bash, NORTH];
            let (result, shown) = ask_typing("claude", mode, false, &stopped).await;
            let error = "Stopped: the Claude CLI used a tool Sage did not ask for (Bash).";
            assert_eq!(
                (result, shown.as_str()),
                (Err(error.to_owned()), "Go north.")
            );

            let silent = [r#"{"type":"system","subtype":"status"}"#];
            let (result, _) = ask_typing("claude", mode, false, &silent).await;
            let error = "Stopped: the Claude CLI did not report its tool settings.";
            assert_eq!(result, Err(error.to_owned()));
        }
    }

    /// One line says what Claude runs with, a warning only if that is more
    /// than was asked for; no line holds a name or a query Claude sent.
    #[cfg(unix)]
    #[test]
    fn the_claude_check_logs_counts_and_fixed_words() {
        let buf = captured_log();
        let listed = SEARCH_INIT.replace("[\"WebSearch\"]", "[\"WebSearch\",\"SECRET-TOOL\"]");
        let search = tool_use("tool_use", "WebSearch", false);
        let odd = tool_use("tool_use", "SECRET-TOOL", false);
        for (id, init) in [(4801, SEARCH_INIT), (4802, listed.as_str())] {
            let mut parser = ClaudeParser::new(id, true);
            for line in [init, init, &search] {
                assert_eq!(parser.line(line), None);
            }
            assert!(matches!(parser.line(&odd), Some(Parsed::Error(_))));
        }
        let log = buf.text();
        let of = |id: &str| -> Vec<&str> { log.lines().filter(|l| l.contains(id)).collect() };
        let (plain, extra) = (of("Request 4801:"), of("Request 4802:"));
        println!("{plain:#?}\n{extra:#?}");
        assert_eq!(
            (plain.len(), extra.len()),
            (2, 2),
            "one line each, then the stop"
        );
        assert!(
            plain[0].contains("INFO") && plain[0].contains("tools 1 [WebSearch], MCP servers 0")
        );
        assert!(
            extra[0].contains("WARN") && extra[0].contains("tools 2 [WebSearch], MCP servers 0")
        );
        assert!(plain[1].ends_with("Claude guard stopped the request: unrequested tool"));
        assert!(!log.contains("SECRET-TOOL") && !log.contains("invented boss"));
    }

    // ---------------- run_cli line handling ----------------

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_output_keeps_line_breaks() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "cat"]);
        let mut chunks = Vec::new();
        let result = run_cli(
            &mut cmd,
            CliRun::plain("Codex", codex_answer("One.\nTwo.\n\n- a\n- b\n").join("\n")),
            |text| {
                chunks.push(text);
                Ok(())
            },
            CodexParser::new(1, false),
        )
        .await;
        let joined = chunks.concat();
        println!("{joined:?}");
        assert_eq!(result, Ok(()));
        assert_eq!(joined, "One.\nTwo.\n\n- a\n- b\n");
    }

    #[cfg(unix)]
    #[derive(Clone, Default)]
    pub(in crate::ai) struct LogBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    #[cfg(unix)]
    impl std::io::Write for LogBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .map_err(|e| std::io::Error::other(format!("log buffer: {e}")))?
                .extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[cfg(unix)]
    impl LogBuf {
        pub(in crate::ai) fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    /// Everything logged while the tests run. A process-wide subscriber,
    /// installed once: a thread-local one misses events whenever a parallel
    /// test registered the call site first (measured: the captured log came
    /// back empty in 3 of 5 full runs). Each test uses a label no other test
    /// uses, which keeps the other tests' lines out of its assertions.
    #[cfg(unix)]
    pub(in crate::ai) fn captured_log() -> LogBuf {
        static LOG: std::sync::OnceLock<LogBuf> = std::sync::OnceLock::new();
        LOG.get_or_init(|| {
            let buf = LogBuf::default();
            let writer = buf.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_writer(move || writer.clone())
                .finish();
            tracing::subscriber::set_global_default(subscriber).unwrap();
            buf
        })
        .clone()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_cli_keeps_the_chat_out_of_the_log() {
        let buf = captured_log();
        // Codex echoes the whole prompt to stderr, then writes its own error
        // line when the request fails (not logged in, usage limit, network).
        let input = build_codex_input(
            "Answer briefly.",
            &[msg(
                "user",
                "<game_context>\nname: \"Invented Game\"\n</game_context>\n\nWhere is SECRET-QUESTION?\nERROR: my save will not load",
            )],
        );
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "echo user >&2; cat >&2; echo 'ERROR: unexpected status 401 Unauthorized' >&2; exit 1",
        ]);
        let result = run_cli(
            &mut cmd,
            CliRun::plain("Echo", input),
            |_| Ok(()),
            PlainText,
        )
        .await;
        let log = buf.text();
        println!("result: {result:?}");
        println!("log:\n{log}");
        let shown = result.expect_err("a failed CLI is an error");
        for chat_text in ["SECRET-QUESTION", "Invented Game", "my save"] {
            assert!(!log.contains(chat_text), "{chat_text} reached the log");
            assert!(!shown.contains(chat_text), "{chat_text} reached the error");
        }
        assert_eq!(
            shown,
            "Echo CLI failed: ERROR: unexpected status 401 Unauthorized"
        );
        let line = log
            .lines()
            .find(|line| line.contains("Echo CLI failed"))
            .expect("the failure is logged");
        assert!(
            line.contains("exit status: 1")
                && line.ends_with("stderr line(s): ERROR: unexpected status 401 Unauthorized"),
            "the log names how the CLI ended and its own error line: {line}"
        );
    }

    /// A CLI that ends well but prints nothing gave no answer: the user is told,
    /// and the log says that its exit was not the reason.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_cli_that_exits_well_without_an_answer_is_logged_as_such() {
        let buf = captured_log();
        let mut cmd = Command::new("true");
        let result = run_cli(
            &mut cmd,
            CliRun::plain("Mute", String::new()),
            |_| Ok(()),
            PlainText,
        )
        .await;
        let log = buf.text();
        println!("result: {result:?}\nlog:\n{log}");
        assert_eq!(
            result,
            Err("Mute CLI produced no output. Check the launcher log.".to_owned())
        );
        assert!(
            log.contains("Mute CLI failed: exited with no answer, 0 stderr line(s)"),
            "the log does not say how the CLI ended"
        );
    }

    /// A CLI whose exit cannot be read is a failure even after some text: the
    /// answer may be cut.
    #[test]
    fn a_cli_whose_exit_is_unknown_is_a_failure() {
        let unknown = Err(std::io::Error::other("no such child"));
        assert_eq!(
            request_outcome("Codex", unknown, true, &[], 0),
            Err("Failed to wait for Codex CLI: no such child".to_owned())
        );
    }

    /// A chat line longer than the part of a stderr line that is kept is still
    /// known as the prompt's when the CLI echoes it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_long_echoed_chat_line_stays_out_of_the_error() {
        let long = format!("ERROR SECRET-QUESTION {}", "word ".repeat(2000));
        let input = build_codex_input("Answer briefly.", &[msg("user", &long)]);
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "cat >&2; exit 1"]);
        let result = run_cli(
            &mut cmd,
            CliRun::plain("Longline", input),
            |_| Ok(()),
            PlainText,
        )
        .await;
        println!("result: {result:?}");
        let shown = result.expect_err("a failed CLI is an error");
        assert!(
            !shown.contains("SECRET-QUESTION"),
            "the chat reached the error"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_stderr_is_not_copied_into_the_log() {
        let buf = captured_log();
        // Codex echoes the prompt -- and so the conversation -- to stderr.
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo 'user: SECRET-PROMPT' >&2; echo answer"]);
        let result = run_cli(
            &mut cmd,
            CliRun::plain("Probe", String::new()),
            |_| Ok(()),
            PlainText,
        )
        .await;
        let log = buf.text();
        assert_eq!(result, Ok(()));
        assert!(
            !log.contains("SECRET-PROMPT"),
            "stderr text reached the log"
        );
        assert!(
            log.contains("Probe wrote 1 stderr line(s)"),
            "the stderr line count is logged"
        );
    }

    /// An answer far longer than usual, but under the cap, arrives whole.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_long_cli_answer_arrives_whole() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "head -c 1500000 /dev/zero | tr '\\0' a"]);
        let mut text = String::new();
        let result = run_cli(
            &mut cmd,
            CliRun::plain("Codex", String::new()),
            |chunk| {
                text.push_str(&chunk);
                Ok(())
            },
            PlainText,
        )
        .await;
        assert_eq!(result, Ok(()));
        assert_eq!(text.trim_end().len(), 1_500_000);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn blank_lines_count_toward_the_byte_cap() {
        let script = format!(
            "head -c {} /dev/zero | tr '\\0' '\\n'",
            MAX_STREAM_BYTES + 10
        );
        let mut cmd = Command::new("sh");
        cmd.args(["-c", &script]);
        let result = run_cli(
            &mut cmd,
            CliRun::plain("Codex", String::new()),
            |_| Ok(()),
            PlainText,
        )
        .await;
        println!("{result:?}");
        assert_eq!(
            result,
            Err("Codex response exceeded the size limit.".to_owned())
        );
    }

    /// `script` run by `sh` as a Codex child; the result and how long it took.
    /// A run still going after 20 s counts as hung.
    #[cfg(unix)]
    async fn run_sh(script: &str) -> (Result<(), String>, std::time::Duration) {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            run_cli(
                &mut cmd,
                CliRun::plain("Codex", String::new()),
                |_| Ok(()),
                PlainText,
            ),
        )
        .await
        .unwrap_or_else(|_| Err("still waiting after 20 s".to_owned()));
        (result, started.elapsed())
    }

    /// One 3 MB line, then the child stays alive with both pipes open: the
    /// cap is hit inside the line, and the error does not wait for the child
    /// to close stderr.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_size_cap_holds_within_a_line_and_does_not_wait_for_stderr() {
        let (result, took) =
            run_sh("trap '' PIPE; head -c 3000000 /dev/zero | tr '\\0' a; sleep 8; echo done >&2")
                .await;
        println!("{result:?} after {took:?}");
        assert_eq!(
            result,
            Err("Codex response exceeded the size limit.".to_owned())
        );
        assert!(
            took < std::time::Duration::from_secs(4),
            "it waited {took:?}"
        );
    }

    /// The same line with stderr already closed: only the line's own length
    /// can end the read before its newline comes.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_size_cap_does_not_wait_for_the_end_of_a_long_line() {
        let (result, took) =
            run_sh("exec 2>&-; trap '' PIPE; head -c 3000000 /dev/zero | tr '\\0' a; sleep 8")
                .await;
        println!("{result:?} after {took:?}");
        assert_eq!(
            result,
            Err("Codex response exceeded the size limit.".to_owned())
        );
        assert!(
            took < std::time::Duration::from_secs(4),
            "it waited {took:?}"
        );
    }

    /// A child that fails with one 3 MB error line on stderr: the error
    /// reaching the overlay is cut like every other provider error.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_huge_stderr_line_gives_a_short_failure_message() {
        let (result, _) = run_sh(
            "printf 'ERROR: '>&2; head -c 3000000 /dev/zero | tr '\\0' e >&2; echo >&2; exit 1",
        )
        .await;
        let message = result.unwrap_err();
        println!(
            "{} chars: {}",
            message.chars().count(),
            message.get(..80).unwrap_or(&message)
        );
        assert!(
            message.starts_with("Codex CLI failed: ERROR: eee"),
            "{message:.80}"
        );
        assert!(
            message.chars().count() <= super::super::gemini::MAX_ERROR_MESSAGE_CHARS,
            "{} chars",
            message.chars().count()
        );
    }

    /// A Latin-1 byte on stderr (a localized warning) and on stdout (a banner
    /// before the start marker, a word of the answer): the answer still
    /// arrives, and stderr is read to its end.
    #[cfg(unix)]
    #[tokio::test]
    async fn invalid_utf8_on_either_pipe_keeps_the_answer() {
        let buf = captured_log();
        let script = format!(
            "printf 'warn \\351t\\351\\n' >&2; printf 'Bienvenue \\351\\n'; echo {WSL_SENTINEL}; \
             for i in 1 2; do echo \"working $i\" >&2; done; printf 'caf\\351 ok\\n'"
        );
        let mut cmd = Command::new("sh");
        cmd.args(["-c", &script]);
        let mut run = CliRun::plain("Latin", String::new());
        run.skip_until = Some(WSL_SENTINEL);
        let mut text = String::new();
        let result = run_cli(
            &mut cmd,
            run,
            |chunk| {
                text.push_str(&chunk);
                Ok(())
            },
            PlainText,
        )
        .await;
        println!("{result:?}: {text:?}");
        assert_eq!(result, Ok(()));
        assert_eq!(text, "caf\u{fffd} ok\n");
        assert!(
            buf.text().contains("Latin wrote 3 stderr line(s)"),
            "stderr was not read to its end"
        );
    }

    #[test]
    fn a_long_stderr_tail_is_cut_in_the_failure_messages() {
        let tail = vec!["x".repeat(1000); STDERR_TAIL_LINES];
        let failed = cli_failure_message("Codex", &tail);
        let not_started = not_started_message("Codex", &tail);
        println!(
            "{} / {} chars",
            failed.chars().count(),
            not_started.chars().count()
        );
        assert_eq!(
            failed.chars().count(),
            super::super::gemini::MAX_ERROR_MESSAGE_CHARS
        );
        assert!(not_started.starts_with("Codex did not start in WSL: xxx"));
        assert!(
            not_started.ends_with("behind [ -t 0 ] &&."),
            "the hint is kept"
        );
        assert!(not_started.chars().count() < 2 * super::super::gemini::MAX_ERROR_MESSAGE_CHARS);
    }

    /// The idle limit of the tests whose child keeps writing: 16 times the
    /// pause between its lines, so a busy machine does not reach it.
    #[cfg(unix)]
    const STEADY_LIMIT: std::time::Duration = std::time::Duration::from_secs(8);

    /// `script` run by `sh` with the idle limit `idle`; the result, the text
    /// and how long it took. A run still going after 60 s counts as hung.
    #[cfg(unix)]
    async fn run_with_idle_limit(
        idle: std::time::Duration,
        script: &str,
    ) -> (Result<(), String>, String, std::time::Duration) {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        let mut run = CliRun::plain("Idle", String::new());
        run.idle = idle;
        let started = std::time::Instant::now();
        let mut text = String::new();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            run_cli(
                &mut cmd,
                run,
                |chunk| {
                    text.push_str(&chunk);
                    Ok(())
                },
                PlainText,
            ),
        )
        .await
        .unwrap_or_else(|_| Err("still waiting after 60 s".to_owned()));
        (result, text, started.elapsed())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_cli_answer_that_keeps_streaming_outlives_the_idle_limit() {
        let script = "for i in $(seq 18); do echo \"line $i\"; sleep 0.5; done";
        let (result, text, took) = run_with_idle_limit(STEADY_LIMIT, script).await;
        println!("{result:?} after {took:?}: {text:?}");
        assert_eq!(result, Ok(()));
        assert_eq!(text.lines().count(), 18);
        assert!(took > STEADY_LIMIT, "too short to reach the limit");
    }

    /// Codex prints its progress on stderr and the answer only at the end.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_cli_reporting_progress_on_stderr_is_not_cut() {
        let script = "for i in $(seq 18); do echo \"working $i\" >&2; sleep 0.5; done; echo answer";
        let (result, text, took) = run_with_idle_limit(STEADY_LIMIT, script).await;
        println!("{result:?} after {took:?}: {text:?}");
        assert_eq!(result, Ok(()));
        assert_eq!(text, "answer\n");
        assert!(took > STEADY_LIMIT, "too short to reach the limit");
    }

    /// The child would be silent for longer than a hung run is waited for, so
    /// only the limit can end it with this error.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_cli_that_goes_silent_times_out() {
        let idle = std::time::Duration::from_secs(1);
        let (result, text, took) = run_with_idle_limit(idle, "echo first; exec sleep 90").await;
        println!("{result:?} after {took:?}: {text:?}");
        assert_eq!(result, Err("Request timed out. Try again.".to_owned()));
    }

    // ---------------- what Codex's stream may hold ----------------

    /// Answer lines that happen to be JSON objects, in the shapes that were
    /// once read as protocol frames: a typed object, a `text` field, a
    /// `content` array and a refusal-shaped object.
    const JSON_ANSWER: &str = r#"Put this in the save file:
{"type": "weapon", "name": "Iron Sword", "damage": 12}
{"text": "Press E", "key": "E"}
{"content":[{"type":"output_text","text":"hello"}]}
{"type": "refusal", "content": "sample"}
42
"#;

    /// The text a plain Codex printed is the text its events carry: line
    /// breaks, and an answer that itself looks like events.
    #[tokio::test]
    async fn a_codex_answer_written_as_json_reaches_the_user_unchanged() {
        for mode in BOTH_MODES {
            let trap = codex_message("not the answer");
            for text in ["One.\nTwo.\n\n- a\n- b\n", JSON_ANSWER, &trap, "caf\u{e9}"] {
                let events = codex_answer(text);
                let events = events.each_ref().map(String::as_str);
                let (result, shown) = ask_typing("codex", mode, false, &events).await;
                assert_eq!((result, shown.as_str()), (Ok(()), text));
            }
        }
    }

    /// Only the last message, and only when the turn has ended.
    #[tokio::test]
    async fn only_the_last_codex_message_is_the_answer() {
        let first = codex_message("I will look that up.");
        let last = codex_message("Go north.");
        for mode in BOTH_MODES {
            let ended = [first.as_str(), &last, CODEX_DONE];
            let (result, shown) = ask_typing("codex", mode, false, &ended).await;
            assert_eq!((result, shown.as_str()), (Ok(()), "Go north."));

            let (result, shown) = ask_typing("codex", mode, false, &[&first, &last]).await;
            let error = "Codex CLI produced no output. Check the launcher log.";
            assert_eq!((result, shown.as_str()), (Err(error.to_owned()), ""));
        }
        let mut parser = CodexParser::new(1, false);
        assert_eq!(parser.line(&last), None, "shown before the turn ended");
        let started = last.replace("item.completed", "item.updated");
        let mut parser = CodexParser::new(1, false);
        assert_eq!(parser.line(&started), None);
        assert_eq!(parser.line(CODEX_DONE), None, "an unfinished message");
    }

    #[tokio::test]
    async fn a_codex_stream_over_the_size_cap_is_refused() {
        let long = codex_message(&"a".repeat(MAX_STREAM_BYTES));
        for mode in BOTH_MODES {
            let (result, shown) = ask_typing("codex", mode, false, &[&long, CODEX_DONE]).await;
            let error = "Codex response exceeded the size limit.";
            assert_eq!((result, shown.as_str()), (Err(error.to_owned()), ""));
        }
    }

    /// A step of `kind`, as one version writes it: with `id` twice.
    fn codex_step(event: &str, kind: &str) -> String {
        format!(
            r#"{{"type":"{event}","item":{{"id":"item_1","type":"{kind}","id":"ws_1","query":"invented boss","action":{{"type":"search"}}}}}}"#
        )
    }

    /// A step newer versions report by the name of its tool alone.
    fn codex_tool(event: &str, tool: &str) -> String {
        format!(
            r#"{{"type":"{event}","item":{{"id":"item_1","type":"tool_call","tool":"{tool}"}}}}"#
        )
    }

    /// A step that acts ends the request at its first event and is named; so
    /// does a search nobody asked for.
    #[tokio::test]
    async fn codex_is_stopped_when_it_acts() {
        for (search, kind) in [
            (false, "command_execution"),
            (true, "command_execution"),
            (false, "file_change"),
            (false, "mcp_tool_call"),
            (true, "collab_tool_call"),
            (true, "sub_agent_activity"),
            (false, "web_search"),
        ] {
            let error = format!("Stopped: Codex started a {kind} step, which Sage does not allow.");
            for event in ["item.started", "item.updated", "item.completed"] {
                let mut parser = CodexParser::new(1, search);
                let parsed = parser.line(&codex_step(event, kind));
                assert_eq!(parsed, Some(Parsed::Error(error.clone())), "{event}");
            }
        }
        for (search, tool) in [
            (true, "view_image"),
            (true, "image_generation"),
            (true, "local_shell"),
            (false, "exec_command"),
            (false, "webrun"),
        ] {
            let mut parser = CodexParser::new(1, search);
            let parsed = parser.line(&codex_tool("item.started", tool));
            let error = "Stopped: Codex started a tool_call step, which Sage does not allow.";
            assert_eq!(parsed, Some(Parsed::Error(error.to_owned())), "{tool}");
        }
        // A tool an update brings may read a file, so it ends the request too;
        // the user is told what helps, not a name that says nothing to them.
        let unknown = "Stopped: Codex used a tool this version of Sage does not know. \
                       An update of Sage or another provider helps.";
        let nameless = codex_tool("item.started", "x").replace("tool\":\"x", "other\":\"x");
        for step in [codex_tool("item.started", "invented_tool"), nameless] {
            let parsed = CodexParser::new(1, true).line(&step);
            assert_eq!(parsed, Some(Parsed::Error(unknown.to_owned())), "{step}");
        }
        let step = codex_step("item.started", "file_change");
        let last = codex_message("Done.");
        for mode in BOTH_MODES {
            let (result, shown) =
                ask_typing("codex", mode, true, &[&step, &last, CODEX_DONE]).await;
            let error = "Stopped: Codex started a file_change step, which Sage does not allow.";
            assert_eq!((result, shown.as_str()), (Err(error.to_owned()), ""));
        }
    }

    /// A warning, a kind an update brings and a search that was asked for do
    /// not cost the answer.
    #[tokio::test]
    async fn codex_is_not_stopped_by_a_notice_or_an_unknown_step() {
        let answer = codex_message("Go north.");
        let retry = r#"{"type":"error","message":"Reconnecting... 1/5"}"#;
        for mode in BOTH_MODES {
            for (search, kind) in [
                (false, "error"),
                (false, "invented_kind"),
                (false, "reasoning"),
                (true, "web_search"),
            ] {
                let (began, ended) = (
                    codex_step("item.started", kind),
                    codex_step("item.completed", kind),
                );
                let events = ["a banner", &began, retry, &ended, &answer, CODEX_DONE];
                let (result, shown) = ask_typing("codex", mode, search, &events).await;
                assert_eq!((result, shown.as_str()), (Ok(()), "Go north."), "{kind}");
            }
        }
    }

    /// Newer versions run every step of most models, a search included, inside
    /// a script, and report the script, a plan or a pause as a tool.
    #[test]
    fn codex_is_not_stopped_by_a_tool_that_does_nothing_on_the_pc() {
        for (search, tool) in [
            (false, "exec"),
            (true, "exec"),
            (false, "wait"),
            (false, "update_plan"),
            (false, "sleep"),
            (false, "clockcurr_time"),
            (false, "message_usersend_message_to_user_async"),
            (true, "webrun"),
        ] {
            let mut parser = CodexParser::new(1, search);
            for event in ["item.started", "item.completed"] {
                assert_eq!(parser.line(&codex_tool(event, tool)), None, "{tool}");
            }
            assert_eq!(parser.unknown_step, UnknownStep::Log, "{tool}");
            assert_eq!(parser.line(&codex_message("Go north.")), None);
            let answer = Parsed::Text("Go north.".to_owned());
            assert_eq!(parser.line(CODEX_DONE), Some(answer), "{tool}");
        }
    }

    /// What Codex 0.166 and 0.179 printed for a searched answer an invented
    /// provider gave: the older one writes a search's `id` twice, the newer one
    /// also reports the script the search ran in.
    const CODEX_SEARCHED: [&[&str]; 2] = [
        &[
            r#"{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"I will look that up."}}"#,
            r#"{"type":"item.started","item":{"id":"item_1","type":"web_search","id":"exec-1","query":"","action":{"type":"other"}}}"#,
            r#"{"type":"item.completed","item":{"id":"item_1","type":"web_search","id":"exec-1","query":"foo boss weakness","action":{"type":"search","query":"foo boss weakness"},"results":[{"type":"text_result","ref_id":"turn0search0","url":"https://example.com/foo","title":"Foo guide","snippet":"x"}]}}"#,
            r#"{"type":"item.completed","item":{"id":"item_2","type":"agent_message","text":"Go north."}}"#,
        ],
        &[
            r#"{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"I will look that up.","phase":"commentary"}}"#,
            r#"{"type":"item.started","item":{"id":"item_1","type":"tool_call","tool":"exec"}}"#,
            r#"{"type":"item.started","item":{"id":"item_2","type":"web_search","call_id":"exec-1","query":"","action":{"type":"other"}}}"#,
            r#"{"type":"item.completed","item":{"id":"item_2","type":"web_search","call_id":"exec-1","query":"foo boss weakness","action":{"type":"search","query":"foo boss weakness"},"results":[{"type":"text_result","ref_id":"turn0search0","url":"https://example.com/foo","title":"Foo guide","snippet":"x"}]}}"#,
            r#"{"type":"item.completed","item":{"id":"item_1","type":"tool_call","tool":"exec"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_3","type":"agent_message","text":"Go north."}}"#,
        ],
    ];

    #[test]
    fn codex_answers_in_the_shape_it_really_prints() {
        for lines in CODEX_SEARCHED {
            let mut parser = CodexParser::new(1, true);
            for line in lines {
                assert_eq!(parser.line(line), None, "{line}");
            }
            assert_eq!(parser.unknown_step, UnknownStep::Log);
            let answer = Parsed::Text("Go north.".to_owned());
            assert_eq!(parser.line(CODEX_DONE), Some(answer));
            assert_eq!(parser.end(true), None);

            let mut parser = CodexParser::new(1, false);
            let stopped = lines.iter().find_map(|line| parser.line(line));
            let error = "Stopped: Codex started a web_search step, which Sage does not allow.";
            assert_eq!(stopped, Some(Parsed::Error(error.to_owned())));
        }
    }

    /// With `--json` Codex says what went wrong on stdout; the user sees the
    /// sentence it used to print on stderr.
    #[tokio::test]
    async fn a_codex_failure_is_told_in_its_own_words() {
        let failed = r#"{"type":"turn.failed","error":{"message":"unexpected status 401"}}"#;
        let error = r#"{"type":"error","message":"unexpected status 401"}"#;
        let shown = "Codex CLI failed: ERROR: unexpected status 401";
        for mode in BOTH_MODES {
            for events in [&[error, failed][..], &[failed], &[error]] {
                let (result, text) = ask_typing("codex", mode, false, events).await;
                assert_eq!((result, text.as_str()), (Err(shown.to_owned()), ""));
            }
        }
        let after = |clean, lines: &[&str]| {
            let mut parser = CodexParser::new(1, false);
            for line in lines {
                parser.line(line);
            }
            parser.end(clean)
        };
        let answer = codex_message("Go north.");
        let answered = [error, &answer, CODEX_DONE];
        assert_eq!(after(true, &answered), None, "a retry that worked");
        assert_eq!(after(false, &answered).as_deref(), Some(shown));
        assert_eq!(after(false, &[]), None, "left to stderr");
        let long = error.replace("401", &"x".repeat(1000));
        let long = after(false, &[&long]).unwrap();
        assert_eq!(
            long.chars().count(),
            super::super::gemini::MAX_ERROR_MESSAGE_CHARS
        );
    }

    /// No line holds what Codex searched for or a name it made up, and an
    /// unknown step is told once.
    #[cfg(unix)]
    #[test]
    fn the_codex_check_logs_fixed_words() {
        let buf = captured_log();
        let mut parser = CodexParser::new(4803, true);
        let odd = codex_step("item.started", "SECRET_KIND");
        let search = codex_step("item.completed", "web_search");
        for line in [&search, &odd, &odd, &codex_message("SECRET-ANSWER")] {
            assert_eq!(parser.line(line), None);
        }
        let act = codex_step("item.started", "mcp_tool_call");
        assert!(matches!(parser.line(&act), Some(Parsed::Error(_))));
        let log = buf.text();
        let lines: Vec<&str> = log
            .lines()
            .filter(|line| line.contains("Request 4803:"))
            .collect();
        println!("{lines:#?}");
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("Codex took an unknown step"));
        assert!(lines[1].ends_with("Codex guard stopped the request: item type mcp_tool_call"));
        for word in ["SECRET_KIND", "SECRET-ANSWER", "invented boss"] {
            assert!(!log.contains(word), "{word}");
        }
    }

    // ---------------- quitting and stopping ----------------

    /// Whether `pid` still runs. A killed process its parent has not reaped
    /// yet is a zombie (`Z`), which no longer runs.
    #[cfg(unix)]
    fn runs(pid: &str) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rsplit_once(") ")
                .is_some_and(|(_, rest)| !rest.starts_with('Z') && !rest.starts_with('X'))
        })
    }

    #[cfg(unix)]
    #[test]
    fn quitting_ends_the_cli_and_deletes_its_screenshot() {
        let dir = fresh_dir("quit");
        // One file a crash left behind, and the one the running request holds.
        std::fs::write(dir.join("aigc-shot-left-behind.png"), b"OLD").unwrap();
        let shot = TempFile::create(shot_path(&dir), b"PNGDATA").unwrap();
        let (pid_tx, pid_rx) = std::sync::mpsc::channel();
        let handle = tauri::async_runtime::spawn(async move {
            let _shot = shot;
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "echo $$; exec sleep 60"]);
            let ended = run_cli(
                &mut cmd,
                CliRun::plain("Quit", String::new()),
                |pid| pid_tx.send(pid).map_err(|e| e.to_string()),
                PlainText,
            )
            .await;
            println!("the request ended: {ended:?}");
        });
        let ai = super::super::AiState::default();
        super::super::install_in(&ai.chat, 1, false, || handle).unwrap();
        let pid = pid_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the CLI started");
        let pid = pid.trim().to_owned();
        assert!(runs(&pid), "the CLI {pid} is not running");

        ai.stop_for_exit(Some(&dir));

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while runs(&pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let still_runs = runs(&pid);
        if still_runs {
            std::process::Command::new("kill")
                .args(["-9", &pid])
                .status()
                .unwrap();
        }
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        std::fs::remove_dir_all(&dir).unwrap();
        println!("after quit: CLI running {still_runs}, files {left:?}");
        assert!(!still_runs, "the CLI kept running after quit");
        assert!(left.is_empty(), "files left after quit: {left:?}");
    }

    /// The processes a CLI starts on Windows, and how a test watches them.
    #[cfg(windows)]
    mod windows_tree {
        #![expect(
            unsafe_code,
            reason = "the test opens, waits on and ends a process by its pid"
        )]

        use super::*;
        use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess,
            WaitForSingleObject,
        };

        const START_A_CHILD: &str = "$i = New-Object System.Diagnostics.ProcessStartInfo \
            'ping.exe', '-n 60 127.0.0.1'; $i.UseShellExecute = $false; \
            $i.RedirectStandardOutput = $true; $p = [System.Diagnostics.Process]::Start($i); \
            [Console]::Out.WriteLine($p.Id); [Console]::Out.Flush(); Start-Sleep -Seconds 60";

        /// An npm-installed CLI is `node` plus the CLI's own binary, which
        /// `node` starts. Stop must end that second process too.
        #[tokio::test]
        async fn stopping_a_request_ends_the_process_its_cli_started() {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let request = tokio::spawn(async move {
                let mut cmd = Command::new("powershell.exe");
                cmd.args(["-NoProfile", "-NonInteractive", "-Command", START_A_CHILD]);
                let ended = run_cli(
                    &mut cmd,
                    CliRun::plain("Tree", String::new()),
                    |line| tx.send(line).map_err(|e| e.to_string()),
                    PlainText,
                )
                .await;
                println!("the request ended: {ended:?}");
            });
            let pid: u32 = loop {
                let line = tokio::time::timeout(std::time::Duration::from_secs(30), rx.recv())
                    .await
                    .expect("the CLI printed its child's pid")
                    .expect("the CLI is still running");
                if let Ok(pid) = line.trim().parse() {
                    break pid;
                }
            };
            // SAFETY: OpenProcess takes plain values; the handle is closed below.
            let started =
                unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, pid) }
                    .unwrap();

            request.abort();
            println!("stopped: {:?}", request.await);

            // SAFETY: `started` is the open handle from above.
            let wait = unsafe { WaitForSingleObject(started, 5000) };
            if wait != WAIT_OBJECT_0 {
                // SAFETY: as above; ends what the test started when Stop did not.
                crate::util::log_if_err("end the test's process", unsafe {
                    TerminateProcess(started, 1)
                });
            }
            // SAFETY: `started` is not used again.
            crate::util::log_if_err("CloseHandle(process)", unsafe { CloseHandle(started) });
            assert_eq!(
                wait, WAIT_OBJECT_0,
                "process {pid}, started by the CLI, outlived the request"
            );
        }
    }
}
