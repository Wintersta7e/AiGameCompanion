import assert from 'node:assert/strict';
import { test } from 'node:test';
import { on } from 'svelte/events';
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

// Shown beside it as in the page: Escape is shared with this window.
const dialog = window.document.createElement('div');
dialog.setAttribute('role', 'dialog');

const opened = { settings: 0 };
const { target } = await mountComponent(new URL('LayoutCinematic.svelte', import.meta.url), {
  onOpenSettings: () => {
    opened.settings += 1;
  },
});

const squeeze = (text: string | null | undefined) => (text ?? '').replaceAll(/\s+/gu, ' ').trim();
const text = () => squeeze(target.textContent);
const button = (label: string) =>
  [...target.querySelectorAll('button')].find((b) => b.textContent.includes(label));
const covers = () => [...target.querySelectorAll<HTMLButtonElement>(':scope .track button')];
const cover = (name: string) => covers().find((b) => b.textContent.includes(name));
const chosen = () => covers().filter((b) => b.getAttribute('aria-current') === 'true');
const chosenNames = () => chosen().map((b) => b.title);
/** The value beside a label of the details sheet. */
const value = (label: string) => {
  const term = [...target.querySelectorAll('dt')].find((dt) => squeeze(dt.textContent) === label);
  return term ? squeeze(term.nextElementSibling?.textContent) : undefined;
};
const says = () => squeeze(target.querySelector('.says')?.textContent);
const alerts = () => [...target.querySelectorAll('[role="alert"]')].map((a) => a.textContent);
const failed = () => alerts().some((a) => /Scan failed.*the folder is locked/su.test(a));
const page = (role: string) =>
  squeeze(target.querySelector(`[role="${CSS.escape(role)}"]`)?.textContent);
// Whether, not what: a failed assertion that prints an element prints its whole page.
const has = (selector: string) => target.querySelector(selector) !== null;
const orb = (mood: string) => has(`:scope .orb.${mood}`);
const focusedName = () => document.activeElement?.getAttribute('title');

const send = async (to: Element | null | undefined, event: unknown) => {
  assert.ok(to, 'no such element');
  to.dispatchEvent(event as Event);
  await settle();
};
const click = (to: Element | null | undefined) =>
  send(to, new window.MouseEvent('click', { bubbles: true }));
const press = async (to: Element | null | undefined, key: string, more = {}) => {
  const event = new window.KeyboardEvent('keydown', {
    key,
    bubbles: true,
    cancelable: true,
    ...more,
  });
  await send(to, event);
  return event.defaultPrevented;
};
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
const setAi = async (ai: typeof AI) => {
  backend.ai = ai;
  await companion.refreshAvailability();
  await settle();
};

/** The event with what the backend sends right behind it: the end of the launch, which reloads the library. */
const neverAppeared = async (id: string) => {
  await emitEvent('game-never-appeared', id);
  await emitEvent('game-finished', id);
};
const NEVER_APPEARED =
  /did not start the game within ten minutes.*No play time was counted.*in the Epic launcher/u;

/** Three games, the first one selected, everything set up and nothing wrong. */
const fresh = async (library = [full, orbit, empty]) => {
  Object.assign(backend, { failedHotkeys: [], launch: () => 'launching' });
  await setAi(AI);
  await view.loadFailedHotkeys();
  games.setSearchQuery('');
  await scan(() => library);
  await Promise.all(library.map(({ id }) => emitEvent('game-finished', id)));
  games.setSelectedGameId('g1');
  launches.length = 0;
  await settle();
};

void test('LayoutCinematic states: a first scan, a failed one and an empty library fill the page', async () => {
  assert.match(page('status'), /Looking for your games.*from Steam and Epic/u);
  await scan(refuse('the folder is locked'));
  assert.match(page('alert'), /The scan did not work.*the folder is locked/u);
  backend.scan = () => [];
  await click(button('Try again'));
  assert.match(page('status'), /No games found yet.*installed Steam and Epic games/u);
  assert.equal(has('.library'), false);
  backend.scan = () => [full];
  await click(button('Scan for games'));
  assert.deepEqual(chosenNames(), ['Lanternfall Vale']);
});

void test('LayoutCinematic details: a game with every value shows each of them', async () => {
  await fresh();
  const title = target.querySelector('h1');
  assert.equal(squeeze(title?.textContent), 'Lanternfall Vale');
  assert.equal(title?.title, 'Lanternfall Vale');
  assert.deepEqual(
    [...target.querySelectorAll('dt')].map((dt) => [dt.textContent, value(dt.textContent)]),
    [
      ['Play time', '43h 12m'],
      ['Last played', '2 hours ago'],
      ['Status', 'Ready'],
      ['Source', 'Steam'],
      ['Program', 'lantern.exe'],
      ['AI provider', 'Gemini'],
      ['Model', 'gemini-3.6-flash'],
    ],
  );
  assert.equal(says(), 'Sage is ready Gemini, gemini-3.6-flash');
  assert.equal(
    squeeze(target.querySelector('.hotkeys')?.textContent),
    'In the game, CtrlShift and G opens Sage, T translates',
  );
  assert.equal(target.querySelector(':scope .track img')?.getAttribute('src'), COVER);
  assert.equal(squeeze(cover('Lanternfall Vale')?.textContent), 'Lanternfall Vale 43h');
  assert.equal(cover('Lanternfall Vale')?.title, 'Lanternfall Vale');
  assert.equal(target.querySelector('input')?.placeholder, 'Search 3 games');

  const before = opened.settings;
  await click(target.querySelector(':scope dd button'));
  assert.equal(opened.settings, before + 1);
});

void test('LayoutCinematic details: a game without values says so and invents nothing', async () => {
  await fresh();
  await click(cover('Papercrown Kingdoms'));
  assert.deepEqual(
    ['Play time', 'Last played', 'Source', 'Program'].map((label) => value(label)),
    ['0h', 'Never', 'Added by you', undefined],
  );
  assert.equal(squeeze(cover('Papercrown Kingdoms')?.textContent), 'P Papercrown Kingdoms 0h');
});

void test('LayoutCinematic states: launching, running and a launch that failed', async () => {
  await fresh();
  await click(button('Launch'));
  assert.equal(value('Status'), `Launching${ELLIPSIS}`);
  assert.match(says(), /^Waiting for the game/u);
  assert.equal(button('Launch again')?.disabled, false);
  assert.ok(orb('busy'));

  await emitEvent('game-linked', 'g1');
  assert.equal(value('Status'), 'Linked and active');
  assert.match(says(), /^Sage is in the game with you/u);
  assert.match(cover('Lanternfall Vale')?.textContent ?? '', /Running/u);
  assert.equal(button('Running')?.disabled, true);
  assert.ok(orb('live'));

  await emitEvent('game-finished', 'g1');
  backend.launch = refuse('the program is not there');
  await click(button('Launch'));
  assert.equal(value('Status'), 'Did not start');
  assert.match(says(), /^The game did not start/u);
  assert.equal(alerts().length, 1);
  assert.match(alerts()[0] ?? '', /the program is not there/u);
  assert.equal(button('Launch')?.disabled, false);
});

void test('LayoutCinematic states: a game Epic never started says so until it is launched again', async () => {
  await fresh();
  await scan(() => [epic, orbit]);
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

void test('LayoutCinematic details: an Epic game shows its cover, or its initial, and its source', async () => {
  await fresh();
  await scan(() => [epic, { ...epic, id: 'epic_i2', name: 'Umber Coast', cover_art_path: null }]);
  assert.equal(value('Source'), 'Epic');
  assert.equal(cover('Tidewater Station')?.querySelector('img')?.src, epic.cover_art_path);
  assert.equal(squeeze(cover('Umber Coast')?.textContent), 'U Umber Coast 43h');
});

void test('LayoutCinematic states: a log that does not open is told until another game is chosen', async () => {
  await fresh();
  await click(button('Logs'));
  assert.match(alerts().join(''), /the log is gone/u);
  await click(cover('Orbit Salvagers Nine'));
  assert.deepEqual(alerts(), []);
});

void test('LayoutCinematic states: an AI is first looked for, then missing, and Settings is one click away', async () => {
  await fresh();
  await setAi({ ...AI, gemini: false, clis_checked: false });
  assert.equal(says(), `Sage is looking for its AI Gemini, checking${ELLIPSIS}`);
  assert.equal(value('Model'), `Checking${ELLIPSIS}`);

  await setAi({ ...AI, gemini: false });
  assert.equal(says(), 'Sage has no AI yet Set up an AI');
  assert.deepEqual([value('AI provider'), value('Model')], ['Not set up', 'None yet']);
  assert.equal(button('Launch')?.disabled, false, 'a game starts without an AI');
  const before = opened.settings;
  await click(button('Set up an AI'));
  assert.equal(opened.settings, before + 1);
});

void test('LayoutCinematic states: the hotkey line gives way to the news that one is taken', async () => {
  await fresh();
  assert.ok(has('.hotkeys'));
  backend.failedHotkeys = ['Ctrl+Shift+T'];
  await view.loadFailedHotkeys();
  await settle();
  assert.equal(has('.hotkeys'), false);
});

void test('LayoutCinematic states: a failed scan keeps the covers and shows whatever the search says', async () => {
  await fresh();
  backend.scan = refuse('the folder is locked');
  await click(button('Rescan'));
  assert.ok(failed(), text());
  assert.equal(covers().length, 3);
  await search('zzz');
  assert.ok(failed(), 'the search hid the failure');
  backend.scan = () => [full];
  await click(button('Rescan'));
  assert.equal(failed(), false);
});

void test('LayoutCinematic hidden selection: a search changes no choice, and an arrow key takes the first match', async () => {
  await fresh();
  await search('zzz');
  assert.match(text(), /No games match .zzz.\./u);
  await search('O');
  assert.equal(covers().length, 2, 'Orbit and Papercrown hold the letter');
  assert.equal(squeeze(target.querySelector('h1')?.textContent), 'Lanternfall Vale');
  assert.deepEqual(chosenNames(), []);
  assert.equal(has('.frame'), false);

  await press(covers()[1], 'ArrowRight');
  assert.equal(games.getSelectedGameId(), orbit.id);
  assert.deepEqual(chosenNames(), ['Orbit Salvagers Nine']);
  assert.ok(has('.frame'));
});

void test('LayoutCinematic: on the shelf left and right move the choice, and the wheel moves the shelf', async () => {
  await fresh();
  await press(covers()[0], 'ArrowRight');
  assert.equal(games.getSelectedGameId(), orbit.id);
  assert.equal(focusedName(), 'Orbit Salvagers Nine');
  assert.equal(await press(covers()[1], 'ArrowDown'), false, 'there is no row below');
  await press(covers()[1], 'ArrowLeft');
  await press(covers()[0], 'ArrowLeft');
  assert.equal(games.getSelectedGameId(), 'g1');

  const track = target.querySelector('.track');
  assert.ok(track);
  const wheel = (deltaX: number, deltaY: number) =>
    send(track, new window.WheelEvent('wheel', { deltaX, deltaY }));
  await wheel(0, 120);
  assert.equal(track.scrollLeft, 120);
  await wheel(80, 10);
  assert.equal(track.scrollLeft, 120, 'a sideways wheel already scrolls it');
  track.scrollLeft = 0;
});

void test('LayoutCinematic: Enter starts the chosen game once, and only chooses another one', async () => {
  await fresh();
  // Not prevented, the key goes on to be a click, which chooses.
  assert.equal(await press(cover('Orbit Salvagers Nine'), 'Enter'), false);
  assert.deepEqual(launches, []);
  assert.equal(await press(cover('Lanternfall Vale'), 'Enter'), true);
  assert.equal(await press(cover('Lanternfall Vale'), 'Enter', { repeat: true }), true);
  assert.deepEqual(launches, ['g1']);
  await send(cover('Orbit Salvagers Nine'), new window.MouseEvent('dblclick', { bubbles: true }));
  assert.deepEqual(launches, ['g1', orbit.id]);
});

void test('LayoutCinematic grid: it covers the page, moves in four directions and closes on Escape', async () => {
  const more = ['g4', 'g5'].map((id) => ({ ...full, id, name: `Game ${id}` }));
  await fresh([full, orbit, empty, ...more]);
  const stage = () => target.querySelector('.stage')?.hasAttribute('inert');
  const toggle = () => target.querySelector('[aria-expanded]');
  assert.equal(stage(), false);
  await click(button('Show all'));
  assert.equal(stage(), true);
  assert.equal(toggle()?.getAttribute('aria-expanded'), 'true');
  assert.equal(squeeze(toggle()?.textContent), 'Close');

  // Two rows of three, which the test's page cannot lay out by itself.
  for (const [i, tile] of covers().entries()) {
    Object.defineProperty(tile, 'offsetTop', { value: i < 3 ? 0 : 200 });
  }
  const walk = ['ArrowDown', 'ArrowRight', 'ArrowUp', 'ArrowLeft', 'ArrowUp'];
  const visited: (string | null)[] = [];
  const step = async (key: string | undefined): Promise<void> => {
    if (key === undefined) return;
    await press(chosen()[0], key);
    visited.push(games.getSelectedGameId());
    await step(walk[visited.length]);
  };
  await step(walk[0]);
  assert.deepEqual(visited, ['g4', 'g5', orbit.id, 'g1', 'g1']);
  await press(chosen()[0], 'Enter');
  assert.deepEqual(launches, ['g1']);

  // The window over it closes on the same key, before the key has left the page.
  window.document.body.append(dialog);
  const close = () => {
    dialog.remove();
  };
  on(document.body, 'keydown', close, { once: true });
  await press(chosen()[0], 'Escape');
  assert.equal(stage(), true, 'the key was for the window over it');
  await press(chosen()[0], 'Escape');
  assert.equal(stage(), false);
  assert.equal(focusedName(), 'Lanternfall Vale');

  await click(button('Show all'));
  await press(target.querySelector('input'), 'Escape');
  assert.equal(stage(), false, 'its own search field kept the key');
});
