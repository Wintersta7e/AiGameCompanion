// Starts the built program on an account without its data and proves what only
// the built program can: that it starts, keeps a stored library, and that its
// panel works over another program's window.
//
//   node crates/launcher/scripts/app-smoke.ts <exe> [--only <case>]
//
// It prints a line per case (ok, FAIL with what was seen, not run with why) and
// the counts. It refuses an account that holds the program's data, and outside
// a hosted runner every build without the test identifier. It ends only
// processes it started and deletes only folders it created. On a hosted runner,
// never on a PC, it sets a policy of the machine for its run. The one question
// it asks goes to a stand-in for Claude, never to a provider.
// Exit status: 0 pass, 1 fail or refused, 2 usage.
import type { ChildProcess } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync } from 'node:fs';
import { readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import {
  AUTOSTART_NAME,
  CHAT_KEY,
  SAVED_ANSWER,
  SAVED_QUESTION,
  STAND_IN,
  STAND_IN_ANSWER,
  STORED_NAMES,
  caseLine,
  chatFileName,
  errorSaid,
  fileProblem,
  identifierIn,
  isHostedRunner,
  logErrors,
  pageProblem,
  portPolicy,
  refusal,
  standInCli,
  startWorkEnded,
  storedChat,
  storedLibrary,
  summary,
  takenHotkeys,
  type MainPage,
  type Outcome,
  type PortPolicy,
  type Verdict,
} from './app-smoke-checks.ts';
import {
  Desk,
  POWERSHELL,
  Page,
  StandIn,
  freePort,
  problemAfter,
  startProgram,
  until,
  type ListedProcess,
} from './app-smoke-windows.ts';

const STARTS = 5;
const HOTKEY = 'ctrl+shift+g';
const MAIN_WINDOW = 'AI Game Companion';
const PANEL_WINDOW = 'Sage Overlay';

interface Rig {
  readonly exe: string;
  readonly desk: Desk;
  readonly port: number;
  /** The folder of the stand-in for Claude. */
  readonly tools: string;
  readonly roaming: string;
  readonly local: string;
  /** Every process a start brought up, so that all of them can be ended. */
  readonly started: ListedProcess[];
  /** The running program and its main page, once that is up. */
  pid: number | null;
  main: Page | null;
  standIn: StandIn | null;
  /** The policy this run wrote and has to remove. */
  policy: PortPolicy | null;
}
interface Running {
  readonly pid: number;
  readonly main: Page;
}
type Result = readonly [verdict: Verdict, said: string];

/** Fail the case unless `held`. */
function must(held: boolean, otherwise: string): asserts held {
  if (!held) throw new Error(otherwise);
}
const found = <T>(value: T | null, otherwise: string): T => {
  must(value !== null, otherwise);
  return value;
};

const LIBRARY = storedLibrary(POWERSHELL);
const CHAT = storedChat(new Date());
const libraryFile = (rig: Rig): string => path.join(rig.roaming, 'launcher-state.json');
const chatFile = (rig: Rig): string => path.join(rig.local, 'chats', chatFileName(CHAT_KEY));
const readText = (file: string): string => (existsSync(file) ? readFileSync(file, 'utf8') : '');
const logOf = (rig: Rig): string => readText(path.join(rig.roaming, 'launcher.log'));

/** The errors in the log of the last start; each start begins a new log. */
const logProblem = (rig: Rig): string | null => {
  const errors = logErrors(logOf(rig));
  return errors.length === 0 ? null : `the log: ${errors.join(' | ')}`;
};

const storeData = (rig: Rig): void => {
  mkdirSync(rig.roaming, { recursive: true });
  mkdirSync(path.dirname(chatFile(rig)), { recursive: true });
  writeFileSync(libraryFile(rig), JSON.stringify(LIBRARY));
  writeFileSync(chatFile(rig), JSON.stringify(CHAT));
};

const pidOf = (child: ChildProcess): number =>
  found(child.pid ?? null, 'the program did not start');

/** End the running program, as a crash would, with everything it started. */
const end = async (rig: Rig): Promise<void> => {
  if (rig.pid === null) return;
  rig.main?.close();
  const tree = await rig.desk.tree(rig.pid);
  rig.started.push(...tree);
  rig.pid = null;
  rig.main = null;
  await rig.desk.end(tree);
};

const portGiven = async (rig: Rig, pid: number): Promise<string> => {
  try {
    return await rig.desk.portGiven(pid, rig.port);
  } catch (error: unknown) {
    return errorSaid(error);
  }
};

/** The page of the window `label`; past the limit, an error with what was seen last. */
const pageOf = async (
  rig: Rig,
  pid: number,
  label: string,
  limitMs: number,
  otherwise: string,
): Promise<Page> => {
  let seen = '';
  const page = await until(limitMs, async () => {
    const look = await Page.find(rig.port, label);
    if (look.page === null) ({ seen } = look);
    return look.page;
  });
  if (page !== null) return page;
  const given = await portGiven(rig, pid);
  throw new Error(
    `${otherwise}; last seen: ${seen}; port in the command line of its WebView2: ${given}`,
  );
};

/** Start the program. One that an earlier case left behind is ended first. */
const start = async (rig: Rig): Promise<Running> => {
  await end(rig);
  const pid = pidOf(startProgram(rig.exe, rig.port, rig.tools, rig.policy));
  rig.pid = pid;
  rig.started.push(...(await rig.desk.tree(pid)));
  const main = await pageOf(rig, pid, 'main', 30_000, 'the main page never came up');
  rig.main = main;
  return { pid, main };
};

/** The program with the stored library; the cases from the third on share one start. */
const withLibrary = async (rig: Rig): Promise<Running> => {
  if (rig.pid !== null && rig.main !== null) return { pid: rig.pid, main: rig.main };
  await end(rig);
  storeData(rig);
  return start(rig);
};

const MAIN_PAGE = `({
  text: document.body?.textContent ?? '',
  alerts: [...document.querySelectorAll('[role="alert"]')]
    .map((e) => e.textContent.trim())
    .filter((text) => text !== ''),
})`;
/** What stays wrong with the main page until the limit; null once it is as wanted. */
const mainProblem = (main: Page, names: readonly string[]): Promise<string | null> =>
  problemAfter(15_000, async () => {
    const page = await main.evaluate(MAIN_PAGE);
    return pageProblem(page as MainPage | null, names);
  });

const startWork = async (rig: Rig): Promise<void> => {
  found(
    await until(60_000, () => (logOf(rig).includes('CLI availability') ? true : null)),
    'the look for the command line tools never ended',
  );
};

const firstStart = async (rig: Rig): Promise<Result> => {
  const { main } = await start(rig);
  const ended = await until(60_000, () => (startWorkEnded(logOf(rig)) ? true : null));
  const problem = await mainProblem(main, []);
  must(problem === null, `the main page: ${problem ?? ''}`);
  must(ended !== null, 'the first scan or the look for the command line tools never ended');
  await end(rig);
  return ['ok', 'the main page is up, and neither it nor the log holds an error'];
};

/** What each of so many starts, one after the other, does wrong. */
const startProblems = async (rig: Rig, starts: number): Promise<(string | null)[]> => {
  if (starts === 0) return [];
  const { main } = await start(rig);
  const problem = (await mainProblem(main, STORED_NAMES)) ?? logProblem(rig);
  await end(rig);
  return [problem, ...(await startProblems(rig, starts - 1))];
};

const storedStarts = async (rig: Rig): Promise<Result> => {
  await end(rig);
  storeData(rig);
  const problems = await startProblems(rig, STARTS);
  const bad = problems.filter((problem) => problem !== null);
  const said = `${STARTS - bad.length} of ${STARTS} starts showed the ${STORED_NAMES.length} stored games`;
  return bad.length === 0 ? ['ok', said] : ['FAIL', `${said}; ${[...new Set(bad)].join('; ')}`];
};

const switchIs = (label: string, on: boolean): string =>
  `document.querySelector('[role="switch"][aria-label="${label}"]')?.ariaChecked === '${on}'`;

/** The one setting the cases change. */
const CHANGED = { 'settings.minimize_to_tray': false };

const olderLibrary = async (rig: Rig): Promise<Result> => {
  const { main } = await withLibrary(rig);
  const problem = await mainProblem(main, STORED_NAMES);
  must(problem === null, `the main page: ${problem ?? ''}`);
  await main.click('button[aria-label="Settings"]');
  await main.click('[role="dialog"] button', 'Launcher');
  const holds = async (expression: string): Promise<true | null> =>
    (await main.evaluate(expression)) === true ? true : null;
  // Off in the stored file and on by default: now the page has read the file.
  const read = await until(10_000, () => holds(switchIs('Scan games on startup', false)));
  must(read !== null, 'Settings does not show the stored settings');
  await main.click('[role="switch"][aria-label="Minimize to tray"]');
  await main.click('[role="dialog"] button', 'Save changes');
  const lost = await problemAfter(10_000, () =>
    fileProblem(LIBRARY, readText(libraryFile(rig)), CHANGED),
  );
  must(lost === null, `the library's file after a changed setting: ${lost ?? ''}`);
  return ['ok', 'the games open, and a changed setting loses no field, known or not'];
};

const isMinimized = async (rig: Rig, pid: number): Promise<boolean> => {
  const windows = await rig.desk.windows(pid);
  const main = found(
    windows.find((window) => window.title === MAIN_WINDOW) ?? null,
    'no main window',
  );
  return main.minimized || !main.visible;
};

const secondStart = async (rig: Rig): Promise<Result> => {
  const { pid, main } = await withLibrary(rig);
  await main.click('button[aria-label="Minimize"]');
  const away = await until(10_000, async () => ((await isMinimized(rig, pid)) ? true : null));
  must(away !== null, 'the main window did not minimize');
  const second = startProgram(rig.exe, rig.port, rig.tools, rig.policy);
  const tree = await rig.desk.tree(pidOf(second));
  rig.started.push(...tree);
  const gone = await until(20_000, () => (second.exitCode === null ? null : true));
  must(gone !== null, 'the second process stays');
  const back = await until(10_000, async () => ((await isMinimized(rig, pid)) ? null : true));
  must(back !== null, 'the first window stays minimized');
  const first = await rig.desk.tree(pid);
  must(first.length > 0, 'the first process ended');
  return ['ok', 'the second process ends, and the first shows its window'];
};

const panelShown = async (rig: Rig, pid: number): Promise<boolean> => {
  const windows = await rig.desk.windows(pid);
  return windows.some((window) => window.title === PANEL_WINDOW && window.visible);
};

/** The stand-in's window, in front. */
const standInFront = async (rig: Rig): Promise<StandIn> => {
  rig.standIn ??= new StandIn();
  const standIn = rig.standIn;
  const hwnd = found(await until(30_000, () => standIn.hwnd), 'the stand-in window never opened');
  const front = await until(10_000, async () => {
    if ((await rig.desk.foreground()) === standIn.pid) return true;
    await rig.desk.front(hwnd);
    return null;
  });
  must(front !== null, 'the stand-in window never came to the front; no key was sent');
  return standIn;
};

interface Panel {
  readonly pid: number;
  readonly page: Page;
  readonly standIn: StandIn;
}
const INPUT = "document.querySelector('input.text-input')";

/** The panel, shown by its hotkey over the stand-in, with its input focused. */
const openPanel = async (rig: Rig): Promise<Panel> => {
  const { pid } = await withLibrary(rig);
  await startWork(rig);
  const taken = takenHotkeys(logOf(rig));
  must(taken.length === 0, `another program holds ${taken.join(', ')}; no key was sent`);
  const page = await pageOf(rig, pid, 'overlay', 10_000, 'no panel page');
  if (await panelShown(rig, pid)) await page.click('button[aria-label="Hide"]');
  const standIn = await standInFront(rig);
  await rig.desk.press(standIn.pid, HOTKEY);
  const shown = await until(10_000, async () => ((await panelShown(rig, pid)) ? true : null));
  must(shown !== null, 'the hotkey does not show the panel');
  const ready = await until(15_000, async () => {
    const owner = await rig.desk.foreground();
    const focused = await page.evaluate(`${INPUT}?.matches(':focus')`);
    return owner === pid && focused === true ? true : null;
  });
  must(ready !== null, 'the panel is shown, but its input does not have the focus');
  return { pid, page, standIn };
};

const hotkeyPanel = async (rig: Rig): Promise<Result> => {
  // Shows that a letter typed into the stand-in would be seen.
  const before = await standInFront(rig);
  await rig.desk.type(before.pid, 'k');
  const seen = await until(10_000, () => (before.text === '' ? null : true));
  must(seen !== null, 'the stand-in does not report what is typed into it');
  const typed = before.text;

  const { pid, page, standIn } = await openPanel(rig);
  const named = await page.evaluate("document.querySelector('.game-title')?.textContent");
  must(named === STAND_IN, `the panel names "${String(named)}", not "${STAND_IN}"`);
  await rig.desk.type(pid, 'sage');
  const arrived = await until(10_000, async () =>
    String(await page.evaluate(`${INPUT}.value`)).toLowerCase() === 'sage' ? true : null,
  );
  must(arrived !== null, 'what is typed does not reach the panel');
  must(standIn.text === typed, `the program behind the panel got "${standIn.text}"`);

  await rig.desk.press(pid, HOTKEY);
  const hidden = await until(10_000, async () => ((await panelShown(rig, pid)) ? null : true));
  must(hidden !== null, 'the hotkey does not hide the panel');
  const back = await until(10_000, async () =>
    (await rig.desk.foreground()) === standIn.pid ? true : null,
  );
  must(back !== null, 'the focus does not go back to the program behind the panel');
  return ['ok', 'it opens over the program, names it, takes the keys and gives the focus back'];
};

const panelText = async (page: Page): Promise<string> =>
  String(await page.evaluate("document.querySelector('.msglist')?.textContent"));

const olderChat = async (rig: Rig): Promise<Result> => {
  const { page } = await openPanel(rig);
  const shown = await until(10_000, async () => {
    const text = await panelText(page);
    return text.includes(SAVED_QUESTION) && text.includes(SAVED_ANSWER) ? true : null;
  });
  must(shown !== null, 'the panel does not show the saved question and answer');
  return ['ok', 'the panel shows the saved question and answer'];
};

const answerSaved = async (rig: Rig): Promise<Result> => {
  const { pid, page } = await openPanel(rig);
  const where = await page.evaluate(
    "window.__TAURI_INTERNALS__.invoke('available_providers').then((found) => found.claude_where)",
  );
  must(where === 'PATH', `Claude was found in "${String(where)}", not the stand-in; nothing sent`);
  const provider = String(await page.evaluate("document.querySelector('.prov-name')?.textContent"));
  must(provider.includes('Claude'), `the panel would ask ${provider}; nothing was sent`);
  await rig.desk.type(pid, 'where');
  await rig.desk.press(pid, 'enter');
  const answered = await until(20_000, async () => {
    const text = await panelText(page);
    return text.includes(STAND_IN_ANSWER) ? true : null;
  });
  must(answered !== null, 'the answer does not appear');
  const saved = await until(10_000, () =>
    readText(chatFile(rig)).includes(STAND_IN_ANSWER) ? true : null,
  );
  must(saved !== null, 'the answer is not saved');
  const lost = fileProblem(CHAT, readText(chatFile(rig)));
  must(lost === null, `the chat's file after a new answer: ${lost ?? ''}`);
  return ['ok', 'the answer of a stand-in for Claude appears and joins the saved chat'];
};

const SHOT = `(() => {
  const error = document.querySelector('.shot-error')?.textContent.trim() ?? null;
  const canvas = document.querySelector('.shot-frame.landed canvas');
  if (!canvas) return { error, share: null };
  const { data } = canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height);
  let alike = 0;
  for (let i = 0; i < data.length; i += 4)
    if (Math.abs(data[i] - 200) < 9 && Math.abs(data[i + 1] - 30) < 9 && Math.abs(data[i + 2] - 120) < 9)
      alike += 1;
  return { error, share: (4 * alike) / data.length };
})()`;

const screenshot = async (rig: Rig): Promise<Result> => {
  const { page } = await openPanel(rig);
  await page.click('button[aria-label^="Take screenshot"]');
  const shot = await until(15_000, async () => {
    const seen = (await page.evaluate(SHOT)) as { error: string | null; share: number | null };
    return seen.error === null && seen.share === null ? null : seen;
  });
  must(shot !== null, 'the screenshot button brings neither a picture nor an error');
  if (shot.share === null) {
    const refused = await rig.desk.graphics();
    must(refused !== 0, shot.error ?? 'no picture');
    return ['not run', `no graphics device here (error ${refused}): ${shot.error ?? ''}`];
  }
  const percent = Math.round(shot.share * 100);
  must(percent >= 50, `only ${percent}% of the picture has the color of the other window`);
  return ['ok', `the picture shows the other window (${percent}% in its color)`];
};

const quit = async (rig: Rig): Promise<Result> => {
  const { pid, main } = await withLibrary(rig);
  const tree = await rig.desk.tree(pid);
  rig.started.push(...tree);
  // With the setting on, closing the window only hides it.
  const kept = fileProblem(LIBRARY, readText(libraryFile(rig)), CHANGED);
  must(kept === null, `the case older-library has to come first: ${kept ?? ''}`);
  await main.click('button[aria-label="Close"]');
  const left = await problemAfter(20_000, async () => {
    const alive = await rig.desk.alive(tree);
    return alive.length === 0 ? null : alive.map((process) => process.name).join(', ');
  });
  must(left === null, `still there: ${left ?? ''}`);
  rig.pid = null;
  rig.main = null;
  const lost = fileProblem(LIBRARY, readText(libraryFile(rig)), CHANGED);
  must(lost === null, `the library's file: ${lost ?? ''}`);
  return ['ok', 'no process is left, and the library reads as before'];
};

const trayMenu = (): Promise<Result> =>
  Promise.resolve(['not run', "a script cannot open the tray's menu; quit is tried by the window"]);

const CASES: readonly (readonly [string, (rig: Rig) => Promise<Result>])[] = [
  ['first-start', firstStart],
  ['stored-library', storedStarts],
  ['older-library', olderLibrary],
  ['second-start', secondStart],
  ['hotkey-panel', hotkeyPanel],
  ['older-chat', olderChat],
  ['answer', answerSaved],
  ['screenshot', screenshot],
  ['quit', quit],
  ['tray-menu', trayMenu],
];

const EVIDENCE = path.join(process.env['RUNNER_TEMP'] ?? tmpdir(), 'app-smoke');

/** The log and, where the screen is nobody's, a picture of it. */
const keepEvidence = async (rig: Rig, name: string): Promise<void> => {
  mkdirSync(EVIDENCE, { recursive: true });
  const log = path.join(rig.roaming, 'launcher.log');
  if (existsSync(log)) copyFileSync(log, path.join(EVIDENCE, `${name}.log`));
  process.stdout.write(`--- launcher.log\n${logOf(rig)}---\n`);
  if (isHostedRunner(process.env)) await rig.desk.picture(path.join(EVIDENCE, `${name}.png`));
};

const runCase = async (
  rig: Rig,
  name: string,
  body: (rig: Rig) => Promise<Result>,
): Promise<Outcome> => {
  const began = Date.now();
  let result: Result;
  try {
    result = await body(rig);
    const problem = logProblem(rig);
    if (problem !== null && result[0] === 'ok') result = ['FAIL', problem];
  } catch (error: unknown) {
    result = ['FAIL', error instanceof Error ? error.message : String(error)];
  }
  const outcome: Outcome = { name, verdict: result[0], said: result[1] };
  const seconds = Math.round((Date.now() - began) / 1000);
  process.stdout.write(`${caseLine(outcome)} (${seconds} s)\n`);
  if (outcome.verdict !== 'FAIL') return outcome;
  try {
    await keepEvidence(rig, name);
  } catch (error: unknown) {
    process.stdout.write(`the evidence of ${name} is incomplete: ${String(error)}\n`);
  }
  return outcome;
};

const cleanUp = async (rig: Rig): Promise<void> => {
  rig.standIn?.close();
  await end(rig);
  await rig.desk.end(rig.started);
  rig.desk.close();
  for (const folder of [rig.roaming, rig.local, rig.tools])
    rmSync(folder, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
};

/** Set the policy where it may be set, before the first start; what went wrong, or null. */
const policyProblem = async (rig: Rig): Promise<string | null> => {
  const policy = portPolicy(process.env, rig.exe, rig.port);
  if (policy === null) return null;
  try {
    await rig.desk.setPolicy(policy);
    rig.policy = policy;
    return null;
  } catch (error: unknown) {
    return errorSaid(error);
  }
};

const inOrder = async (rig: Rig, cases: typeof CASES): Promise<Outcome[]> => {
  const [next, ...later] = cases;
  return next === undefined ? [] : [await runCase(rig, ...next), ...(await inOrder(rig, later))];
};

const runCases = async (rig: Rig, only: string | null): Promise<number> => {
  const chosen = CASES.filter(([name]) => only === null || name === only);
  try {
    const problem = await policyProblem(rig);
    if (problem !== null) {
      process.stdout.write(`built app: refused, nothing was started: ${problem}\n`);
      return 1;
    }
    const outcomes = await inOrder(rig, chosen);
    const { line, code } = summary(outcomes);
    process.stdout.write(`${line}\n`);
    return code;
  } finally {
    try {
      if (rig.policy !== null) await rig.desk.removePolicy(rig.policy);
    } finally {
      await cleanUp(rig);
    }
  }
};

const main = async (exe: string, only: string | null): Promise<number> => {
  const program = existsSync(exe) ? readFileSync(exe) : Buffer.of();
  const identifier = identifierIn(program);
  const folders = ['APPDATA', 'LOCALAPPDATA'].map((name) =>
    path.join(process.env[name] ?? '', identifier ?? ''),
  );
  const [roaming = '', local = ''] = folders;
  const onWindows = process.platform === 'win32';
  const desk = onWindows ? new Desk() : null;
  const why = refusal({
    platform: process.platform,
    hostedRunner: isHostedRunner(process.env),
    identifier,
    existing: folders.filter((folder) => onWindows && existsSync(folder)),
    autostart: (await desk?.autostart(AUTOSTART_NAME)) ?? false,
    configBeside: existsSync(path.resolve(exe, '../config.toml')),
  });
  if (desk === null || why !== null) {
    desk?.close();
    process.stdout.write(`built app: refused, nothing was started: ${why ?? ''}\n`);
    return 1;
  }
  const tools = mkdtempSync(path.join(tmpdir(), 'app-smoke-tools-'));
  for (const [name, text] of Object.entries(standInCli()))
    writeFileSync(path.join(tools, name), text);
  const port = await freePort();
  const nothingYet = { started: [], pid: null, main: null, standIn: null, policy: null };
  return runCases({ exe, desk, port, tools, roaming, local, ...nothingYet }, only);
};

const [exe, flag, only = null, ...rest] = process.argv.slice(2);
const isKnown = flag === undefined || (flag === '--only' && CASES.some(([name]) => name === only));
if (exe === undefined || !isKnown || rest.length > 0) {
  const names = CASES.map(([name]) => name).join(' | ');
  process.stderr.write(`usage: app-smoke.ts <exe> [--only ${names}]\n`);
  process.exitCode = 2;
} else {
  process.exitCode = await main(path.resolve(exe), only);
}
