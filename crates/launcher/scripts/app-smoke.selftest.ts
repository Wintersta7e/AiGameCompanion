// Self-test of what app-smoke.ts decides without Windows, on made-up accounts,
// pages, logs and files.
//
//   node crates/launcher/scripts/app-smoke.selftest.ts
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import {
  CHAT_KEY,
  IDENTIFIER,
  STAND_IN_ANSWER,
  STORED_NAMES,
  TEST_IDENTIFIER,
  chatFileName,
  errorSaid,
  fileProblem,
  identifierIn,
  isHostedRunner,
  labelsSaid,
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
  targetsSaid,
  type Account,
  type Verdict,
} from './app-smoke-checks.ts';

const RUNNER: Account = {
  platform: 'win32',
  hostedRunner: true,
  identifier: IDENTIFIER,
  existing: [],
  autostart: false,
  configBeside: false,
};
const PC: Account = { ...RUNNER, hostedRunner: false, identifier: TEST_IDENTIFIER };
const refused = (account: Account, why: string): boolean =>
  refusal(account)?.includes(why) === true;

const HOSTED = { GITHUB_ACTIONS: 'true', RUNNER_ENVIRONMENT: 'github-hosted' };
const OWN_RUNNER = { ...HOSTED, RUNNER_ENVIRONMENT: 'self-hosted' };
const EXE = String.raw`C:\Invented\launcher.exe`;
const NO_PORT = new TypeError('fetch failed', {
  cause: Object.assign(new Error('refused'), { code: 'ECONNREFUSED' }),
});

const counts = (...verdicts: readonly Verdict[]): string => {
  const { line, code } = summary(verdicts.map((verdict) => ({ name: 'a', verdict, said: '' })));
  return `${line} exit ${code}`;
};

const LIBRARY = storedLibrary(String.raw`C:\Invented\game.exe`);
const FILE = JSON.stringify(LIBRARY);
const TRAY_OFF = { 'settings.minimize_to_tray': false };
const page = (text: string, ...alerts: readonly string[]): string | null =>
  pageProblem({ text, alerts }, STORED_NAMES);
const ALL_NAMES = STORED_NAMES.join(' ');

const LOG = [
  '2026-01-02T03:04:05.000001Z  INFO scan_games: Steam: 0 games',
  '2026-01-02T03:04:05.000002Z  WARN hotkey registration failed for Ctrl+Shift+G: taken',
  '2026-01-02T03:04:05.000003Z  INFO scan_games: Epic: 0 games',
  '2026-01-02T03:04:05.000004Z  INFO CLI availability -- claude: missing, codex: missing',
].join('\n');
const LOG_ERROR = '2026-01-02T03:04:05.000005Z ERROR the library could not be read';

/** The stand-in for Claude, run the way the program runs it. */
const askStandIn = (args: readonly string[]): string => {
  const folder = mkdtempSync(path.join(tmpdir(), 'app-smoke-selftest-'));
  try {
    const script = path.join(folder, 'claude.mjs');
    writeFileSync(script, standInCli()['claude.mjs'] ?? '');
    const { status, stdout } = spawnSync(process.execPath, [script, ...args], {
      input: '{"type":"user"}\n',
      encoding: 'utf8',
      timeout: 60_000,
    });
    return status === 0 ? stdout : `exit ${String(status)}`;
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
};

const cases: Readonly<Record<string, boolean>> = {
  'a runner may start a release build': refusal(RUNNER) === null,
  'a PC may start a test build': refusal(PC) === null,
  'a PC may not start a release build': refused({ ...PC, identifier: IDENTIFIER }, TEST_IDENTIFIER),
  'data of a user stops a test build too': refused({ ...PC, existing: ['X'] }, 'exists already: X'),
  'data on a runner stops it': refused({ ...RUNNER, existing: ['X'] }, 'exists already'),
  'an autostart entry stops it': refused({ ...RUNNER, autostart: true }, 'starts with Windows'),
  'a config.toml stops it': refused({ ...RUNNER, configBeside: true }, 'config.toml'),
  'another program is refused': refused({ ...RUNNER, identifier: null }, 'does not hold'),
  'another system is refused': refused({ ...RUNNER, platform: 'linux' }, 'needs Windows'),
  "a runner of one's own is a PC": !isHostedRunner(OWN_RUNNER),
  "GitHub's runner is a runner": isHostedRunner(HOSTED),

  "GitHub's runner gets the policy":
    JSON.stringify(portPolicy(HOSTED, EXE, 4711)) ===
    '{"program":"launcher.exe","argument":"--remote-debugging-port=4711"}',
  'a PC gets no policy': portPolicy({}, EXE, 4711) === null,
  "a runner of one's own gets no policy": portPolicy(OWN_RUNNER, EXE, 4711) === null,
  'half a runner gets no policy':
    portPolicy({ RUNNER_ENVIRONMENT: 'github-hosted' }, EXE, 4711) === null,

  'a refused request is told with its code':
    errorSaid(NO_PORT) === 'TypeError: fetch failed (ECONNREFUSED)',
  'an error without a code is told': errorSaid(new Error('no answer')) === 'Error: no answer',
  'the targets are counted by type':
    targetsSaid(['page', 'worker', 'page']) === 'the port lists 2 page, 1 worker',
  'no target is told': targetsSaid([]) === 'the port lists no target',
  'the labels are told': labelsSaid(['main', null]) === 'labels: main, (no label)',
  'no label is told': labelsSaid([]) === 'labels: none',

  'the identifier is found': identifierIn(Buffer.from(`\0${IDENTIFIER}\0`)) === IDENTIFIER,
  'the longer identifier wins':
    identifierIn(Buffer.from(`${IDENTIFIER} ${TEST_IDENTIFIER}`)) === TEST_IDENTIFIER,
  'no identifier is none': identifierIn(Buffer.from('MZ')) === null,

  'a pass exits 0': counts('ok', 'not run') === 'built app: ok 1 FAIL 0 not run 1 exit 0',
  'a failed case exits 1': counts('ok', 'FAIL') === 'built app: ok 1 FAIL 1 not run 0 exit 1',
  'a run that proved nothing exits 1': counts('not run').endsWith('exit 1'),

  'a page with every game is fine': page(`${ALL_NAMES} 3 games`) === null,
  'a page without a game is not': page('Invented Castle 3 games')?.includes('Harbour') === true,
  'a page without the count is not': page(ALL_NAMES)?.includes('number of games') === true,
  'an error on the page is told': page(`${ALL_NAMES} 3 games`, 'Scan failed.') !== null,
  'an unmarked error on the page is told':
    page('Scan failed: state not managed for field `state` on command')?.includes(
      'state not managed',
    ) === true,
  'no page is told': pageProblem(null, []) !== null,

  'the start work has ended': startWorkEnded(LOG),
  'the start work has not ended': !startWorkEnded(LOG.replace('Epic', 'Other')),
  'a clean log has no errors': logErrors(LOG).length === 0,
  'an error in the log is found': logErrors(`${LOG}\r\n${LOG_ERROR}`).join('') === LOG_ERROR,
  'a panic in the log is found': logErrors("thread 'main' panicked at src/a.rs:1").length === 1,
  'a taken hotkey is found': takenHotkeys(LOG).join('') === 'Ctrl+Shift+G',

  'an equal file lost nothing': fileProblem(LIBRARY, FILE) === null,
  'games in another order are fine':
    fileProblem(
      { games: [{ id: 'a' }, { id: 'b' }] },
      '{"games":[{"id":"b","new":1},{"id":"a"}]}',
    ) === null,
  'an unknown field gone is told':
    fileProblem(LIBRARY, FILE.replace('"a_newer_setting":"kept"', '"x":1')) ===
    'it lost settings.a_newer_setting',
  'play time changed is told':
    fileProblem(LIBRARY, FILE.replace('"play_time_minutes":61', '"play_time_minutes":0')) ===
    'it lost games[0].play_time_minutes',
  'a game gone is told': fileProblem(LIBRARY, '{"games":[]}')?.includes('games[2].id') === true,
  'half a file is told': fileProblem(LIBRARY, FILE.slice(0, -1)) === 'it is not JSON',
  'the changed setting is taken':
    fileProblem(
      LIBRARY,
      FILE.replace('"minimize_to_tray":true', '"minimize_to_tray":false'),
      TRAY_OFF,
    ) === null,
  'the unchanged setting is told':
    fileProblem(LIBRARY, FILE, TRAY_OFF) === 'it did not take settings.minimize_to_tray',

  // The published FNV-1a (64-bit) values.
  'the hash of nothing': chatFileName('') === 'cbf29ce484222325.json',
  'the hash of a letter': chatFileName('a') === 'af63dc4c8601ec8c.json',
  'the hash of a word': chatFileName('foobar') === '85944171f73967e8.json',
  'the saved chat names its key': JSON.stringify(storedChat(new Date(0))).includes(CHAT_KEY),

  // The program drops these zeros when it writes the chat again.
  'the saved time has no zeros at its end':
    JSON.stringify(storedChat(new Date(120))).includes('"1970-01-01T00:00:00.12Z"') &&
    JSON.stringify(storedChat(new Date(0))).includes('"1970-01-01T00:00:00Z"'),

  'the stand-in tells a version': askStandIn(['--version']).startsWith('0.0.0'),
  'the stand-in answers': askStandIn(['-p']).includes(STAND_IN_ANSWER),
};

const failures = Object.entries(cases).filter(([, asExpected]) => !asExpected);
for (const [name] of failures)
  process.stdout.write(`app smoke self-test: not as expected: ${name}\n`);
const total = Object.keys(cases).length;
process.stdout.write(
  `app smoke self-test: cases ${total}, as expected ${total - failures.length}\n`,
);
process.exitCode = failures.length === 0 ? 0 : 1;
