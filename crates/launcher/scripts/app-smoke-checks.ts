// What app-smoke.ts decides without Windows: whether an account may be used,
// what the stored files hold, what a page, a port or a log says, and the verdict.
// app-smoke.selftest.ts runs all of it on any system.
import path from 'node:path';

export const IDENTIFIER = 'com.aigamecompanion.launcher';
/** The identifier of a build made to be tried on a PC in use. */
export const TEST_IDENTIFIER = `${IDENTIFIER}.cfgtest`;
/** The program's name in the autostart list, the same for every identifier. */
export const AUTOSTART_NAME = 'AI Game Companion';

/** The identifier in a program's bytes, which names its data folders. */
export const identifierIn = (program: Buffer): string | null =>
  [TEST_IDENTIFIER, IDENTIFIER].find((identifier) => program.includes(identifier)) ?? null;

export interface Account {
  readonly platform: string;
  /** A runner GitHub made for this one job: nobody's data is on it. */
  readonly hostedRunner: boolean;
  readonly identifier: string | null;
  /** The program's data folders that exist before the test. */
  readonly existing: readonly string[];
  /** The account starts the program with Windows. */
  readonly autostart: boolean;
  /** A `config.toml`, which may hold a key, lies beside the program. */
  readonly configBeside: boolean;
}

export const isHostedRunner = (env: Readonly<Record<string, string | undefined>>): boolean =>
  env['GITHUB_ACTIONS'] === 'true' && env['RUNNER_ENVIRONMENT'] === 'github-hosted';

/** Why the test must not start anything here; null when it may. */
export const refusal = (account: Account): string | null => {
  if (account.platform !== 'win32') return 'it needs Windows, and the Node of Windows';
  if (account.identifier === null) return `the program does not hold ${IDENTIFIER}`;
  if (account.existing.length > 0)
    return `the program's data folder exists already: ${account.existing.join(', ')}`;
  if (!account.hostedRunner && account.identifier !== TEST_IDENTIFIER)
    return `outside a hosted runner only a build with the identifier ${TEST_IDENTIFIER} runs`;
  if (account.autostart)
    return `"${AUTOSTART_NAME}" starts with Windows on this account, and the program would remove that`;
  if (account.configBeside) return 'a config.toml lies beside the program and may hold a key';
  return null;
};

export const debuggingArgument = (port: number): string => `--remote-debugging-port=${port}`;

/** One value of the policy that gives WebView2 more arguments: a program's file name and them. */
export interface PortPolicy {
  readonly program: string;
  readonly argument: string;
}

/**
 * The policy that opens the debugging port; null on a PC, whose policies stay as they are.
 * On GitHub's runner the environment variable alone did not open the port. Microsoft's
 * "Develop secure WebView2 apps": a host that runs elevated ignores the variable and
 * the policies of the user, and honors those of the machine.
 */
export const portPolicy = (
  env: Readonly<Record<string, string | undefined>>,
  exe: string,
  port: number,
): PortPolicy | null =>
  isHostedRunner(env)
    ? { program: path.win32.basename(exe), argument: debuggingArgument(port) }
    : null;

/** An error by its name, its message and, where it or its cause has one, its code. */
export const errorSaid = (error: unknown): string => {
  if (!(error instanceof Error)) return String(error);
  const codes = [error, error.cause].map((from) =>
    from instanceof Error && 'code' in from ? String(from.code) : '',
  );
  const code = codes.find((each) => each !== '');
  return `${error.name}: ${error.message}${code === undefined ? '' : ` (${code})`}`;
};

/** What the debugging port lists: how many targets of which type. */
export const targetsSaid = (types: readonly string[]): string => {
  const counts = [...new Set(types)].map(
    (type) => `${types.filter((other) => other === type).length} ${type}`,
  );
  return `the port lists ${counts.length === 0 ? 'no target' : counts.join(', ')}`;
};

/** The window labels of the pages the port lists; a page without one is told too. */
export const labelsSaid = (labels: readonly unknown[]): string =>
  `labels: ${labels.length === 0 ? 'none' : labels.map((label) => (typeof label === 'string' ? label : '(no label)')).join(', ')}`;

export type Verdict = 'ok' | 'FAIL' | 'not run';
export interface Outcome {
  readonly name: string;
  readonly verdict: Verdict;
  readonly said: string;
}

export const caseLine = ({ name, verdict, said }: Outcome): string =>
  `${verdict}: ${name}: ${said}`;

/** The last line of a run, and its exit status: a run without an `ok` proved nothing. */
export const summary = (
  outcomes: readonly Outcome[],
): { readonly line: string; readonly code: number } => {
  const count = (verdict: Verdict): number =>
    outcomes.filter((outcome) => outcome.verdict === verdict).length;
  const [ok, failed, notRun] = [count('ok'), count('FAIL'), count('not run')];
  return {
    line: `built app: ok ${ok} FAIL ${failed} not run ${notRun}`,
    code: ok === 0 || failed > 0 ? 1 : 0,
  };
};

/** The errors in the program's log. */
export const logErrors = (log: string): string[] =>
  log.split(/\r?\n/u).filter((line) => /^\S+ +ERROR |panicked at/u.test(line));

/** Whether the first scan and the look for the command line tools have ended. */
export const startWorkEnded = (log: string): boolean =>
  ['scan_games: Steam: ', 'scan_games: Epic: ', 'CLI availability'].every((end) =>
    log.includes(end),
  );

/** The hotkeys another program holds, as the log names them. */
export const takenHotkeys = (log: string): string[] =>
  log
    .matchAll(/hotkey registration failed for ([^:]+):/gu)
    .map((match) => match[1] ?? '')
    .toArray();

/** The main page as read: all its text, and the text of each error on it. */
export interface MainPage {
  readonly text: string;
  readonly alerts: readonly string[];
}

/** What is wrong with the main page; null when it is up and shows every name. */
export const pageProblem = (page: MainPage | null, names: readonly string[]): string | null => {
  if (page === null) return 'the main page could not be read';
  if (page.alerts.length > 0) return `it shows an error: ${page.alerts.join(' | ')}`;
  // 2.2.2 and older say this without marking it as an error.
  const refused = /.{0,40}not managed.{0,60}/u.exec(page.text)?.[0];
  if (refused !== undefined) return `it shows an error: ${refused.trim()}`;
  const missing = names.filter((name) => !page.text.includes(name));
  if (missing.length > 0) return `it does not show ${missing.join(', ')}`;
  return /\d+ games?/u.test(page.text) ? null : 'it does not show the number of games';
};

type Json = string | number | boolean | null | readonly Json[] | JsonObject;
interface JsonObject {
  readonly [key: string]: Json;
}
const isObject = (value: Json | undefined): value is JsonObject =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

/** The entry of `list` that stands for `entry`: the one with its id, else the one at its place. */
const counterpart = (list: readonly Json[], entry: Json, at: number): Json | undefined =>
  isObject(entry) && entry['id'] !== undefined
    ? list.find((other) => isObject(other) && other['id'] === entry['id'])
    : list[at];

/** The places at which `after` lacks or changed what `before` held. More in `after` is fine. */
const lost = (before: Json, after: Json | undefined, place = ''): string[] => {
  if (Array.isArray(before)) {
    const list = Array.isArray(after) ? (after as readonly Json[]) : [];
    return (before as readonly Json[]).flatMap((entry, at) =>
      lost(entry, counterpart(list, entry, at), `${place}[${at}]`),
    );
  }
  if (isObject(before)) {
    return Object.entries(before).flatMap(([key, value]) =>
      lost(value, isObject(after) ? after[key] : undefined, place === '' ? key : `${place}.${key}`),
    );
  }
  return before === after ? [] : [place];
};

/** What a stored file lost, other than at `changed`; null when nothing. */
export const fileProblem = (
  before: Json,
  text: string,
  changed: Readonly<Record<string, Json>> = {},
): string | null => {
  let after: Json;
  try {
    after = JSON.parse(text) as Json;
  } catch {
    return 'it is not JSON';
  }
  const gone = lost(before, after).filter((place) => !Object.hasOwn(changed, place));
  if (gone.length > 0) return `it lost ${gone.join(', ')}`;
  const wrong = Object.entries(changed).filter(([place, value]) => {
    const [section, key] = place.split('.', 2);
    const held = section !== undefined && isObject(after) ? after[section] : undefined;
    return key === undefined || !isObject(held) || held[key] !== value;
  });
  return wrong.length > 0 ? `it did not take ${wrong.map(([place]) => place).join(', ')}` : null;
};

export const STAND_IN = 'Invented Stand-in';
const STAND_IN_ID = 'manual-invented-stand-in';

const game = (id: string, name: string, exe: string, minutes: number): Json => ({
  id,
  name,
  source: 'manual',
  source_id: null,
  exe_name: exe.split('\\').at(-1) ?? '',
  exe_path: exe,
  install_dir: null,
  cover_art_path: null,
  last_played: '2026-01-02T03:04:05Z',
  play_time_minutes: minutes,
  a_newer_field: { kept: [1, 2] },
});

/** A library as 2.2.2 wrote it, plus fields that no build knows. `exe` is the stand-in's program. */
export const storedLibrary = (exe: string): Json => ({
  games: [
    game('manual-invented-castle', 'Invented Castle', String.raw`C:\Invented\castle.exe`, 61),
    game('manual-invented-harbour', 'Invented Harbour', String.raw`C:\Invented\harbour.exe`, 0),
    game(STAND_IN_ID, STAND_IN, exe, 125),
  ],
  settings: {
    // Not the default, so a page that shows it has loaded the stored settings.
    scan_on_startup: false,
    minimize_to_tray: true,
    launch_on_startup: false,
    active_provider: 'claude',
    gemini_model: '',
    hints_first: true,
    save_chats: true,
    a_newer_setting: 'kept',
  },
  game_prefs: { [`library:${STAND_IN_ID}`]: { translate_region: null, a_newer_preference: 7 } },
  overlay_placement: null,
  a_newer_section: { kept: true },
});
export const STORED_NAMES: readonly string[] = ['Invented Castle', 'Invented Harbour', STAND_IN];

export const CHAT_KEY = `library:${STAND_IN_ID}`;
export const SAVED_QUESTION = 'Which door did I leave open?';
export const SAVED_ANSWER = 'The invented one, on the left.';

/** The moment as the program writes it: a fraction of a second without zeros at its end. */
const written = (moment: Date): string => moment.toISOString().replace(/\.?0+Z$/u, 'Z');

/** A chat as 2.2.2 wrote it, plus fields that no build knows. */
export const storedChat = (savedAt: Date): Json => ({
  key: CHAT_KEY,
  entries: [
    {
      kind: 'exchange',
      savedAt: written(savedAt),
      question: SAVED_QUESTION,
      answer: SAVED_ANSWER,
      provider: 'claude',
      model: 'invented-model',
      screenshot: false,
      a_newer_field: 'kept',
    },
  ],
  a_newer_section: 'kept',
});

/** The file name of a chat: FNV-1a (64-bit) of its key. */
export const chatFileName = (key: string): string => {
  let hash = 0xcb_f2_9c_e4_84_22_23_25n;
  for (const byte of Buffer.from(key))
    hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x1_00_00_00_01_b3n);
  return `${hash.toString(16).padStart(16, '0')}.json`;
};

export const STAND_IN_ANSWER = 'An invented answer, number 4711.';

/** A folder that stands in for an installed Claude: file name to text. No request leaves the PC. */
export const standInCli = (): Readonly<Record<string, string>> => ({
  'claude.cmd': [
    '@ECHO off',
    'SET "_prog=node"',
    String.raw`"%_prog%"  "%dp0%\claude.mjs" %*`,
    '',
  ].join('\r\n'),
  'claude.mjs': String.raw`
const frames = [
  { type: 'system', subtype: 'init', permissionMode: 'dontAsk', tools: [], mcp_servers: [] },
  { type: 'stream_event', event: { delta: { type: 'text_delta', text: ${JSON.stringify(STAND_IN_ANSWER)} } } },
  { type: 'result', subtype: 'success', is_error: false, result: '' },
];
const say = (text) => process.stdout.write(text, () => process.exit(0));
if (process.argv.includes('--version')) say('0.0.0 (stand-in)\n');
else process.stdin.once('data', () => say(frames.map((frame) => JSON.stringify(frame) + '\n').join('')));
`,
});
