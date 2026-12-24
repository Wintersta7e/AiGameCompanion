import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  answerCommands,
  emitEvent,
  mountComponent,
  settle,
  window,
} from '../test-support/mount.ts';

const ELLIPSIS = '\u{2026}';
const COVER = 'http://localhost/lantern.jpg';
const full = {
  id: 'g1',
  name: 'Lanternfall Vale',
  source: 'steam',
  source_id: '1',
  exe_name: 'lantern.exe',
  exe_path: null,
  install_dir: null,
  cover_art_path: COVER as string | null,
  last_played: new Date(Date.now() - 2 * 3_600_000).toISOString() as string | null,
  play_time_minutes: 2592,
};
// An id that would end a selector early.
const orbit = { ...full, id: 'g"2]', name: 'Orbit Salvagers Nine', play_time_minutes: 90 };
const empty = {
  ...full,
  id: 'g3',
  name: 'Papercrown Kingdoms',
  source: 'manual',
  exe_name: '',
  cover_art_path: null,
  last_played: null,
  play_time_minutes: 0,
};
const epic = {
  ...full,
  id: 'epic_i1',
  name: 'Tidewater Station',
  source: 'epic',
  source_id: 'n:i1:a',
  exe_name: 'tidewater.exe',
  cover_art_path: 'http://localhost/tide.jpg' as string | null,
};

const AI = {
  gemini: true,
  claude: false,
  openai: false,
  clis_checked: true,
  gemini_model: 'gemini-3.6-flash',
  claude_model: 'c',
  openai_model: '',
};
const refuse = (why: string) => () => Promise.reject(new Error(why));
const backend: {
  scan: () => unknown;
  launch: () => unknown;
  logs: () => unknown;
  ai: typeof AI;
  failedHotkeys: string[];
} = {
  scan: () => [],
  launch: () => 'launching',
  logs: refuse('the log is gone'),
  ai: AI,
  failedHotkeys: [],
};
const launches: unknown[] = [];
answerCommands((cmd, args) => {
  switch (cmd) {
    case 'get_games':
    case 'scan_games':
      return backend.scan();
    case 'launch_game':
      launches.push(args['gameId']);
      return backend.launch();
    case 'open_game_logs':
      return backend.logs();
    case 'available_providers':
      return backend.ai;
    case 'hotkey_status':
      return backend.failedHotkeys;
    default:
      return Promise.reject(new Error(`no mock for ${cmd}`));
  }
});

const games = (await import(
  new URL('../stores/games.svelte.ts', import.meta.url).href
)) as typeof import('../stores/games.svelte.ts');
const companion = (await import(
  new URL('../stores/companion.svelte.ts', import.meta.url).href
)) as typeof import('../stores/companion.svelte.ts');
const view = (await import(
  new URL('../stores/game-view.svelte.ts', import.meta.url).href
)) as typeof import('../stores/game-view.svelte.ts');

const opened = { settings: 0 };
const { target } = await mountComponent(new URL('LayoutRefined.svelte', import.meta.url), {
  onOpenSettings: () => {
    opened.settings += 1;
  },
});

const squeeze = (text: string | null | undefined) => (text ?? '').replaceAll(/\s+/gu, ' ').trim();
const text = () => squeeze(target.textContent);
const button = (label: string) =>
  [...target.querySelectorAll('button')].find((b) => b.textContent.includes(label));
const rows = () => [...target.querySelectorAll<HTMLButtonElement>(':scope .list button')];
const row = (name: string) => rows().find((b) => b.textContent.includes(name));
/** Elements are compared by name: a failed assert would print the whole DOM behind them. */
const named = (el: Element | null | undefined) => el?.querySelector('.name')?.textContent;
const chosen = () =>
  rows()
    .filter((b) => b.getAttribute('aria-current') === 'true')
    .map((b) => named(b));
/** The value beside a label of the two columns. */
const value = (label: string) => {
  const term = [...target.querySelectorAll('dt')].find((dt) => squeeze(dt.textContent) === label);
  return term ? squeeze(term.nextElementSibling?.textContent) : undefined;
};
const alerts = () => [...target.querySelectorAll('[role="alert"]')].map((a) => a.textContent);
const failed = () => alerts().some((a) => /Scan failed.*the folder is locked/su.test(a));
const beam = () => squeeze(target.querySelector(':scope .beam .label')?.textContent);

const send = async (to: Element | null | undefined, event: unknown) => {
  assert.ok(to, 'no such element');
  to.dispatchEvent(event as Event);
  await settle();
};
const click = (to: Element | null | undefined) =>
  send(to, new window.MouseEvent('click', { bubbles: true }));
const press = (to: Element | null | undefined, key: string) =>
  send(to, new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
const search = async (query: string) => {
  const input = target.querySelector('input');
  assert.ok(input, 'no search field');
  input.value = query;
  await send(input, new window.Event('input', { bubbles: true }));
};
const scan = async (found: () => unknown) => {
  backend.scan = found;
  await games.scanGames();
  await settle();
};

void test('LayoutRefined states: a first scan says so and holds the place of the list', () => {
  assert.match(squeeze(target.querySelector('[role="status"]')?.textContent), /Looking for your/u);
  assert.match(text(), /looks for games from Steam and Epic/u);
  assert.equal(target.querySelectorAll(':scope .ambient .waiting').length, 5);
});

void test('LayoutRefined: an empty library offers a scan, and the found games are listed', async () => {
  await scan(() => []);
  assert.match(
    squeeze(target.querySelector('[role="status"]')?.textContent),
    /No games found yet/u,
  );
  assert.match(text(), /finds your installed Steam and Epic games/u);
  assert.doesNotMatch(text(), /Ctrl\+Shift\+G/u, 'offered before it is known to work');
  await view.loadFailedHotkeys();
  await settle();
  assert.match(text(), /open Sage over it with Ctrl\+Shift\+G\./u);
  backend.scan = () => [full, orbit];
  await click(button('Scan for games'));
  assert.ok(row('Lanternfall Vale') && row('Orbit Salvagers Nine'), text());
  assert.match(row('Orbit Salvagers Nine')?.textContent ?? '', /Steam, 1h/u);
  assert.match(text(), /Library 2 games/u);
});

void test('LayoutRefined states: a failed first scan gives its reason and another try', async () => {
  await scan(() => []);
  backend.scan = refuse('the folder is locked');
  await click(button('Scan for games'));
  assert.equal(alerts().length, 1);
  assert.match(alerts()[0] ?? '', /The scan did not work.*the folder is locked/su);
  backend.scan = () => [full];
  await click(button('Try again'));
  assert.ok(row('Lanternfall Vale'), text());
  assert.deepEqual(alerts(), []);
});

/** The event with what the backend sends right behind it: the end of the launch, which reloads the library. */
const neverAppeared = async (id: string) => {
  await emitEvent('game-never-appeared', id);
  await emitEvent('game-finished', id);
};
const NEVER_APPEARED =
  /did not start the game within ten minutes.*No play time was counted.*in the Epic launcher/u;

/** Three games, the first one selected, everything set up and nothing wrong. */
const fresh = async () => {
  Object.assign(backend, { ai: AI, failedHotkeys: [], launch: () => 'launching' });
  await companion.refreshAvailability();
  await view.loadFailedHotkeys();
  games.setSearchQuery('');
  await scan(() => [full, orbit, empty]);
  await Promise.all([full, orbit, empty].map(({ id }) => emitEvent('game-finished', id)));
  games.setSelectedGameId('g1');
  launches.length = 0;
  await settle();
};

void test('LayoutRefined details: a game with every value shows each of them', async () => {
  await fresh();
  const title = target.querySelector('h1');
  assert.equal(squeeze(title?.textContent), 'Lanternfall Vale');
  assert.equal(title?.title, 'Lanternfall Vale');
  assert.equal(squeeze(target.querySelector('.pill')?.textContent), 'Ready');
  const values = ['Play time', 'Last played', 'Source', 'Program', 'AI provider', 'Model'];
  assert.deepEqual(
    values.map((label) => value(label)),
    ['43h 12m', '2 hours ago', 'Steam', 'lantern.exe', 'Gemini', 'gemini-3.6-flash'],
  );
  assert.equal(value('Open Sage'), 'Ctrl Shift G');
  assert.equal(value('Translate the screen'), 'Ctrl Shift T');

  const [sage, , game] = target.querySelector('.link')?.children ?? [];
  assert.equal(squeeze(sage?.textContent), 'Sage Gemini');
  assert.equal(squeeze(game?.textContent), 'Lanternfall Vale lantern.exe');
  assert.equal(beam(), 'Ctrl+Shift+G opens Sage');
  const covers = [...target.querySelectorAll('img')].filter((img) => img.src === COVER);
  assert.equal(covers.length, 3, 'two rows and the link station');
  assert.match(squeeze(row('Lanternfall Vale')?.textContent), /Steam, 43h$/u);

  await click(button('Change'));
  assert.equal(opened.settings, 1);
});

void test('LayoutRefined details: a game without values says so and invents nothing', async () => {
  await fresh();
  await click(row('Papercrown Kingdoms'));
  assert.deepEqual(
    ['Play time', 'Last played', 'Source', 'Program'].map((label) => value(label)),
    ['0h', 'Never', 'Added by you', undefined],
  );
  assert.equal(
    squeeze(target.querySelector('.link')?.lastElementChild?.textContent),
    'P Papercrown Kingdoms',
  );
  assert.match(
    squeeze(row('Papercrown Kingdoms')?.textContent),
    /^P Papercrown Kingdoms Added by you, 0h$/u,
  );
});

void test('LayoutRefined states: a cover that does not load gives way to the initial', async () => {
  await fresh();
  await send(target.querySelector(':scope .link img'), new window.Event('error'));
  assert.equal(squeeze(target.querySelector(':scope .link .cover')?.textContent), 'L');
});

void test('LayoutRefined states: launching, running and a launch that failed', async () => {
  await fresh();
  const pill = () => squeeze(target.querySelector('.pill')?.textContent);
  const orb = (mood: string) => target.querySelector(`:scope .link .orb.${mood}`) !== null;
  await click(button('Launch'));
  assert.equal(pill(), `Launching${ELLIPSIS}`);
  assert.equal(beam(), 'Waiting for the game');
  assert.equal(button('Launch again')?.disabled, false);
  assert.ok(orb('busy') && target.querySelector('.beam.launching.ambient'));

  await emitEvent('game-linked', 'g1');
  assert.equal(pill(), 'Linked and active');
  assert.equal(beam(), 'Sage is in the game with you');
  assert.match(row('Lanternfall Vale')?.textContent ?? '', /Running/u);
  assert.ok(orb('live') && target.querySelector('.beam.linked.ambient'));

  await emitEvent('game-finished', 'g1');
  backend.launch = refuse('the program is not there');
  await click(button('Launch'));
  assert.equal(pill(), 'Did not start');
  assert.equal(beam(), 'The game did not start');
  assert.equal(alerts().length, 1);
  assert.match(alerts()[0] ?? '', /the program is not there/u);
  assert.equal(button('Launch')?.disabled, false);
});

void test('LayoutRefined states: a game Epic never started says so until it is launched again', async () => {
  await fresh();
  await scan(() => [epic, orbit]);
  await click(button('Launch'));
  await neverAppeared(epic.id);
  assert.equal(alerts().length, 1);
  assert.match(alerts()[0] ?? '', NEVER_APPEARED);
  assert.equal(button('Launch')?.disabled, false);
  await click(row('Orbit Salvagers Nine'));
  assert.deepEqual(alerts(), [], 'told with another game');
  await click(row('Tidewater Station'));
  assert.equal(alerts().length, 1);
  await click(button('Launch'));
  assert.deepEqual(alerts(), []);
});

void test('LayoutRefined details: an Epic game shows its cover, or its initial, and its source', async () => {
  await fresh();
  await scan(() => [epic, { ...epic, id: 'epic_i2', name: 'Umber Coast', cover_art_path: null }]);
  assert.equal(value('Source'), 'Epic');
  assert.match(squeeze(row('Tidewater Station')?.textContent), /Epic, 43h$/u);
  const shown = [...target.querySelectorAll('img')].map((img) => img.src);
  assert.deepEqual(
    shown,
    [epic.cover_art_path, epic.cover_art_path],
    'its row and the link station',
  );
  await click(row('Umber Coast'));
  assert.equal(squeeze(target.querySelector(':scope .link .cover')?.textContent), 'U');
});

void test('LayoutRefined states: a log that does not open is told until another game is chosen', async () => {
  await fresh();
  await click(button('Logs'));
  assert.equal(alerts().length, 1);
  assert.match(alerts()[0] ?? '', /the log is gone/u);
  await click(row('Orbit Salvagers Nine'));
  assert.deepEqual(alerts(), []);
});

void test('LayoutRefined states: no AI is missing before the CLIs were looked for', async () => {
  await fresh();
  backend.ai = { ...AI, gemini: false, clis_checked: false };
  await companion.refreshAvailability();
  await settle();
  assert.equal(value('AI provider'), `Gemini, checking${ELLIPSIS}`);
  assert.doesNotMatch(text(), /Not set up|No AI yet|Sage has no AI yet/u);

  backend.ai = { ...AI, gemini: false };
  await companion.refreshAvailability();
  await settle();
  assert.equal(value('AI provider'), 'Not set up');
  assert.equal(value('Model'), 'None yet');
  assert.equal(beam(), 'Sage has no AI yet');
  assert.equal(button('Launch')?.disabled, false, 'a game starts without an AI');
  const before = opened.settings;
  await click(button('Set up an AI'));
  assert.equal(opened.settings, before + 1);
});

void test('LayoutRefined states: a taken hotkey is not offered', async () => {
  await fresh();
  backend.failedHotkeys = ['Ctrl+Shift+G'];
  await view.loadFailedHotkeys();
  await settle();
  assert.equal(beam(), 'Sage is ready');
});

void test('LayoutRefined states: a failed scan keeps the list and shows whatever the search says', async () => {
  await fresh();
  backend.scan = refuse('the folder is locked');
  await click(button('Rescan library'));
  assert.ok(failed(), text());
  assert.equal(rows().length, 3);
  await search('zzz');
  assert.ok(failed(), 'the search hid the failure');
  await search('');
  backend.scan = () => [full];
  await click(button('Rescan library'));
  assert.ok(row('Lanternfall Vale'), text());
  assert.doesNotMatch(text(), /Scan failed/u);
});

void test('LayoutRefined: the search narrows the list whatever the case, and a click selects', async () => {
  await fresh();
  await search('oRBIT');
  assert.ok(row('Lanternfall Vale') === undefined, text());
  await click(row('Orbit Salvagers Nine'));
  assert.equal(games.getSelectedGameId(), orbit.id);

  await search('zzz');
  assert.match(text(), /No games match .zzz./u);
  await search('');
  assert.ok(row('Lanternfall Vale') && row('Orbit Salvagers Nine'), text());
});

void test('LayoutRefined hidden selection: a search changes no choice, and an arrow key takes the first match', async () => {
  await fresh();
  assert.deepEqual(chosen(), ['Lanternfall Vale']);
  await search('o');
  assert.deepEqual(rows().length, 2, 'Orbit and Papercrown hold the letter');
  assert.equal(games.getSelectedGameId(), 'g1');
  assert.equal(squeeze(target.querySelector('h1')?.textContent), 'Lanternfall Vale');
  assert.deepEqual(chosen(), []);
  assert.ok(target.querySelector('.glide') === null, 'the mark of the choice is still there');

  await press(rows()[1], 'ArrowDown');
  assert.equal(games.getSelectedGameId(), orbit.id);
  assert.deepEqual(chosen(), ['Orbit Salvagers Nine']);
});

void test('LayoutRefined: arrow keys move the choice and the focus, a double click starts the game', async () => {
  await fresh();
  const focused = () => named(window.document.activeElement as unknown as Element | null);
  await press(rows()[0], 'ArrowDown');
  assert.equal(games.getSelectedGameId(), orbit.id);
  assert.equal(focused(), 'Orbit Salvagers Nine');
  await press(rows()[1], 'ArrowUp');
  await press(rows()[0], 'ArrowUp');
  await press(rows()[0], 'Home');
  assert.equal(games.getSelectedGameId(), 'g1');
  assert.equal(focused(), 'Lanternfall Vale');

  await send(rows()[1], new window.MouseEvent('dblclick', { bubbles: true }));
  assert.deepEqual(launches, [orbit.id]);
});
