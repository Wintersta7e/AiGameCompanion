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
const orbit = { ...full, id: 'g"2]', name: 'Orbit Salvagers Nine', play_time_minutes: 7776 };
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
  ai: typeof AI;
  failedHotkeys: string[];
} = { scan: () => [], launch: () => 'launching', ai: AI, failedHotkeys: [] };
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
      return refuse('the log is gone')();
    case 'available_providers':
      return backend.ai;
    case 'hotkey_status':
      return backend.failedHotkeys;
    case 'get_settings':
      return { scan_on_startup: true, active_provider: 'gemini', gemini_model: '' };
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
const { target } = await mountComponent(new URL('LayoutCockpit.svelte', import.meta.url), {
  onOpenSettings: () => {
    opened.settings += 1;
  },
});

const squeeze = (text: string | null | undefined) => (text ?? '').replaceAll(/\s+/gu, ' ').trim();
const text = () => squeeze(target.textContent);
const at = (selector: string) => squeeze(target.querySelector(selector)?.textContent);
const button = (label: string) =>
  [...target.querySelectorAll('button')].find((b) => b.textContent.includes(label));
const covers = () => [...target.querySelectorAll<HTMLButtonElement>(':scope .reel button')];
/** Elements are compared by name: a failed assert would print the whole DOM behind them. */
const named = (el: Element | null | undefined) =>
  el?.getAttribute('aria-label') ?? squeeze(el?.textContent);
const cover = (name: string) => covers().find((b) => named(b) === name);
const chosen = () =>
  covers()
    .filter((b) => b.getAttribute('aria-current') === 'true')
    .map((b) => named(b));
const value = (label: string) => {
  const term = [...target.querySelectorAll('dt')].find((dt) => squeeze(dt.textContent) === label);
  return term ? squeeze(term.nextElementSibling?.textContent) : undefined;
};
const alerts = () => [...target.querySelectorAll('[role="alert"]')].map((a) => a.textContent);
const ring = () => target.querySelector<SVGElement>(':scope .share')?.getAttribute('style');
const focus = () => window.document.activeElement as unknown as HTMLElement | null;
const focused = () => named(focus());

const send = async (to: Element | null | undefined, event: unknown) => {
  assert.ok(to, 'no such element');
  to.dispatchEvent(event as Event);
  await settle();
};
const click = (to: Element | null | undefined) =>
  send(to, new window.MouseEvent('click', { bubbles: true }));
const press = (to: Element | null | undefined, key: string) =>
  send(to, new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
const wheel = (deltaY: number) =>
  send(target.querySelector('.reel'), new window.WheelEvent('wheel', { deltaY, bubbles: true }));
const body = () => window.document.body as unknown as Element;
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
const ask = async (change: Partial<typeof backend>) => {
  Object.assign(backend, change);
  await companion.refreshAvailability();
  await view.loadFailedHotkeys();
  await settle();
};

/** The event with what the backend sends right behind it: the end of the launch, which reloads the library. */
const neverAppeared = async (id: string) => {
  await emitEvent('game-never-appeared', id);
  await emitEvent('game-finished', id);
};
const NEVER_APPEARED =
  /did not start the game within ten minutes.*No play time was counted.*in the Epic launcher/u;

/** These games, the first one selected, everything set up and nothing wrong. */
const fresh = async (library: (typeof full)[] = [full, orbit, empty]) => {
  await ask({ ai: AI, failedHotkeys: [], launch: () => 'launching' });
  games.setSearchQuery('');
  await scan(() => library);
  await emitEvent('game-finished', 'g1');
  await emitEvent('game-finished', 'g3');
  games.setSelectedGameId(library[0]?.id ?? null);
  focus()?.blur();
  launches.length = 0;
  await settle();
};
const many = (n: number) =>
  Array.from({ length: n }, (_, i) => ({ ...full, id: `n${i}`, name: `Invented ${i}` }));

void test('LayoutCockpit states: a first scan, an empty library and a failed scan each say so', async () => {
  assert.match(at('[role="status"]'), /Looking for your games.*from Steam and Epic/u);
  await scan(() => []);
  assert.match(at('[role="status"]'), /No games found yet.*installed Steam and Epic games/u);
  backend.scan = refuse('the folder is locked');
  await click(button('Scan for games'));
  assert.match(at('[role="alert"]'), /The scan did not work.*the folder is locked/u);
  backend.scan = () => [full];
  await click(button('Try again'));
  assert.equal(at('h1'), 'Lanternfall Vale');
  assert.deepEqual(alerts(), []);
});

void test('LayoutCockpit details: a game with every value shows each of them', async () => {
  await fresh();
  const title = target.querySelector('h1');
  assert.deepEqual(
    [at('h1'), title?.title, title?.getAttribute('aria-label')],
    ['Lanternfall Vale', 'Lanternfall Vale', 'Lanternfall Vale'],
  );
  assert.equal(at('.state'), 'Ready');
  assert.equal(at('.time'), '43h 12m');
  assert.deepEqual(
    ['Last played', 'Source', 'Program', 'AI provider', 'Model'].map((label) => value(label)),
    ['2 hours ago', 'Steam', 'lantern.exe', 'Gemini', 'gemini-3.6-flash'],
  );
  assert.match(text(), /In the game, Ctrl \+ Shift \+/u);
  assert.deepEqual(
    [...target.querySelectorAll('li')].map((li) => squeeze(li.textContent)),
    ['GOpen Sage', 'AAsk about the screen', 'TTranslate the screen'],
  );
  assert.equal(cover('Lanternfall Vale')?.querySelector('img')?.src, COVER);
  assert.equal(at('.count'), '1 of 3 Rescan');
  assert.ok(button('Launch') && button('Logs'), text());

  await click(button('Gemini'));
  assert.equal(opened.settings, 1);
});

void test('LayoutCockpit details: a game without values says so and invents nothing', async () => {
  await fresh();
  await click(cover('Papercrown Kingdoms'));
  assert.equal(at('.time'), '0h');
  assert.equal(at('.note'), 'Not started yet');
  assert.equal(ring(), undefined);
  assert.deepEqual(
    ['Last played', 'Source', 'Program'].map((label) => value(label)),
    ['Never', 'Added by you', undefined],
  );
  assert.equal(squeeze(cover('Papercrown Kingdoms')?.textContent), 'P');
});

void test('LayoutCockpit details: share and rank come from the library, and the ring shows the share', async () => {
  await fresh();
  assert.equal(at('.note'), '25% of your library, number 2');
  const [drawn = 0, length = 1] = (ring() ?? '').match(/[\d.]+/gu)?.map(Number) ?? [];
  assert.ok(Math.abs(drawn / length - 0.25) < 0.001, ring() ?? 'no ring');
  await click(cover('Orbit Salvagers Nine'));
  assert.equal(at('.note'), '75% of your library, number 1');

  await fresh([{ ...full, play_time_minutes: 5 }, orbit]);
  assert.equal(at('.note'), 'Under 1% of your library, number 2');
});

void test('LayoutCockpit details: a library without play time has an empty ring and no rank', async () => {
  await fresh([{ ...full, play_time_minutes: 0 }, empty]);
  assert.equal(at('.time'), '0h');
  assert.equal(at('.note'), '0% of your library', 'it was started before');
  assert.equal(ring(), undefined);
});

void test('LayoutCockpit states: a first session ends "Not started yet" while it runs', async () => {
  await fresh([empty]);
  assert.equal(at('.note'), 'Not started yet');
  await emitEvent('game-linked', 'g3');
  assert.equal(at('.time'), '0h');
  assert.doesNotMatch(text(), /Not started yet/u);
});

void test('LayoutCockpit states: launching, running and a launch that failed', async () => {
  await fresh();
  const orb = (mood: string) => target.querySelector(`:scope .core .orb.${mood}`) !== null;
  await click(button('Launch'));
  assert.equal(at('.state'), `Launching${ELLIPSIS}`);
  assert.equal(button('Launch again')?.disabled, false);
  assert.ok(orb('busy') && target.querySelector(':scope .core.launching .sweep.ambient'));

  await emitEvent('game-linked', 'g1');
  assert.equal(at('.state'), 'Linked and active');
  assert.equal(button('Running')?.disabled, true);
  assert.ok(orb('live'));

  await emitEvent('game-finished', 'g1');
  backend.launch = refuse('the program is not there');
  await click(button('Launch'));
  assert.equal(at('.state'), 'Did not start');
  assert.equal(alerts().length, 1);
  assert.match(alerts()[0] ?? '', /the program is not there/u);
  assert.equal(button('Launch')?.disabled, false);
});

void test('LayoutCockpit states: a game Epic never started says so until it is launched again', async () => {
  await fresh([epic, orbit]);
  await click(button('Launch'));
  await neverAppeared(epic.id);
  assert.equal(alerts().length, 1);
  assert.match(alerts()[0] ?? '', NEVER_APPEARED);
  assert.equal(button('Launch')?.disabled, false);
  await click(cover('Orbit Salvagers Nine'));
  assert.deepEqual(alerts(), [], 'told with another game');
  await click(cover('Tidewater Station'));
  assert.equal(alerts().length, 1);
  await click(button('Launch'));
  assert.deepEqual(alerts(), []);
});

void test('LayoutCockpit details: an Epic game shows its cover, or its initial, and its source', async () => {
  await fresh([epic, { ...epic, id: 'epic_i2', name: 'Umber Coast', cover_art_path: null }]);
  assert.equal(value('Source'), 'Epic');
  assert.equal(cover('Tidewater Station')?.querySelector('img')?.src, epic.cover_art_path);
  assert.equal(squeeze(cover('Umber Coast')?.textContent), 'U');
});

void test('LayoutCockpit states: a log that does not open is told until another game is chosen', async () => {
  await fresh();
  await click(button('Logs'));
  assert.match(alerts().join(''), /the log is gone/u);
  await click(cover('Orbit Salvagers Nine'));
  assert.deepEqual(alerts(), []);
});

void test('LayoutCockpit states: a missing AI is named, once the CLIs were looked for', async () => {
  await fresh();
  await ask({ ai: { ...AI, gemini: false, clis_checked: false } });
  assert.equal(value('AI provider'), `Gemini, checking${ELLIPSIS}`);
  assert.doesNotMatch(text(), /Not set up|Sage has no AI yet/u);

  await ask({ ai: { ...AI, gemini: false } });
  assert.equal(value('AI provider'), 'Not set up');
  assert.equal(value('Model'), 'None yet');
  assert.match(text(), /Sage has no AI yet/u);
  assert.equal(button('Launch')?.disabled, false, 'a game starts without an AI');
  const before = opened.settings;
  await click(button('Not set up'));
  assert.equal(opened.settings, before + 1);
});

void test('LayoutCockpit states: a taken hotkey is not offered', async () => {
  await fresh();
  await ask({ failedHotkeys: ['Ctrl+Shift+G'] });
  assert.deepEqual(
    [...target.querySelectorAll('li')].map((li) => squeeze(li.textContent)),
    ['GOpen Sage (taken)', 'AAsk about the screen', 'TTranslate the screen'],
  );
  assert.equal(target.querySelectorAll(':scope .keycap.accent').length, 2);
});

void test('LayoutCockpit states: a failed scan keeps the covers and shows whatever the search says', async () => {
  await fresh();
  backend.scan = refuse('the folder is locked');
  await click(button('Rescan'));
  assert.match(alerts().join(''), /Scan failed.*the folder is locked/su);
  assert.equal(covers().length, 3);
  await search('zzz');
  assert.match(text(), /No games match .zzz.*Scan failed.*0 of 0/u);
  assert.equal(at('h1'), 'Lanternfall Vale', 'the search took the game away');
});

void test('LayoutCockpit hidden selection: no cover is marked, and an arrow key takes the first match', async () => {
  await fresh();
  assert.deepEqual(chosen(), ['Lanternfall Vale']);
  await search('o');
  assert.equal(covers().length, 2, 'Orbit and Papercrown hold the letter');
  assert.equal(games.getSelectedGameId(), 'g1');
  assert.deepEqual(chosen(), []);
  assert.equal(at('.count span'), '0 of 2');

  await press(target.querySelector('input'), 'ArrowDown');
  assert.equal(games.getSelectedGameId(), 'g1', 'a key typed in the search turned the reel');
  await press(body(), 'ArrowDown');
  assert.equal(games.getSelectedGameId(), orbit.id);
  assert.deepEqual(chosen(), ['Orbit Salvagers Nine']);
});

void test('LayoutCockpit: a large library has at most seven covers in the page', async () => {
  await fresh(many(200));
  assert.equal(covers().length, 4, 'the front one and three after it');
  games.setSelectedGameId('n100');
  await settle();
  assert.deepEqual(
    covers().map((b) => named(b)),
    [97, 98, 99, 100, 101, 102, 103].map((n) => `Invented ${n}`),
  );
  assert.deepEqual(chosen(), ['Invented 100']);
  assert.deepEqual(
    covers().map((b) => b.inert),
    [true, false, false, false, false, false, true],
    'a cover nobody sees took the focus',
  );
});

void test('LayoutCockpit: the focus follows the choice, a double click starts the game', async () => {
  await fresh(many(9));
  await press(body(), 'ArrowDown');
  assert.equal(focused(), 'Invented 1');
  await press(focus(), 'ArrowDown');
  await press(focus(), 'ArrowDown');
  await press(focus(), 'ArrowDown');
  await press(focus(), 'ArrowDown');
  assert.equal(
    covers()
      .map((b) => named(b))
      .includes('Invented 1'),
    false,
    'it is still in the page',
  );
  assert.equal(focused(), 'Invented 5');
  await press(focus(), 'ArrowUp');
  await press(focus(), 'Home');
  assert.equal(focused(), 'Invented 4');

  await send(cover('Invented 5'), new window.MouseEvent('dblclick', { bubbles: true }));
  assert.deepEqual(launches, ['n5']);
});

void test('LayoutCockpit: the wheel turns one game at a time and leaves the focus of others alone', async (t) => {
  await fresh(many(9));
  const clock = { now: performance.now() + 1000 };
  t.mock.method(performance, 'now', () => clock.now);
  button('Launch')?.focus();
  await wheel(100);
  await wheel(100);
  assert.equal(games.getSelectedGameId(), 'n1', 'one notch turned the reel twice');
  assert.equal(focused(), 'Launch');
  clock.now += 200;
  await wheel(2);
  assert.equal(games.getSelectedGameId(), 'n1', 'a touch turned the reel');
  cover('Invented 1')?.focus();
  await wheel(-100);
  assert.equal(games.getSelectedGameId(), 'n0');
  assert.equal(focused(), 'Invented 0');
  clock.now += 200;
  await wheel(-100);
  assert.equal(games.getSelectedGameId(), 'n0', 'there is nothing before the first');
});

void test('LayoutCockpit: the arrow keys do nothing while Settings is open or a list has the focus', async () => {
  await fresh();
  const list = window.document.createElement('select');
  window.document.body.append(list);
  await press(list as unknown as Element, 'ArrowDown');
  assert.equal(games.getSelectedGameId(), 'g1', 'a list with the focus lost its key');
  list.remove();

  const settings = await mountComponent(new URL('SettingsModal.svelte', import.meta.url), {
    open: true,
  });
  await press(body(), 'ArrowDown');
  assert.equal(games.getSelectedGameId(), 'g1', 'the reel turned behind the open Settings');
  await settings.unmount();
  await press(body(), 'ArrowDown');
  assert.equal(games.getSelectedGameId(), orbit.id);
});

void test('LayoutCockpit: a launch does not scramble the title again', async () => {
  await fresh();
  const written = target.querySelector(':scope h1 span')?.firstChild;
  assert.ok(written, 'no title');
  await click(button('Launch'));
  const now = target.querySelector(':scope h1 span')?.firstChild;
  assert.ok(now === written, 'the title was written again');
});
