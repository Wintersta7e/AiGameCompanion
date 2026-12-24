import assert from 'node:assert/strict';
import { test } from 'node:test';
import { answerCommands, mountComponent, settle, window } from '../test-support/mount.ts';

const game = {
  id: 'g1',
  name: 'Lanternfall Vale',
  source: 'steam',
  source_id: '1',
  exe_name: 'lantern.exe',
  exe_path: null,
  install_dir: null,
  cover_art_path: null,
  last_played: null,
  play_time_minutes: 90,
};
const answers = new Map<string, unknown>(
  Object.entries({
    state_health: { read_only: null, notice: null },
    get_settings: { scan_on_startup: false, active_provider: '', gemini_model: '' },
    get_games: [game, { ...game, id: 'g2', name: 'Orbit Salvagers Nine' }],
    hotkey_status: [],
    'plugin:app|version': '9.8.7',
    available_providers: {
      gemini: true,
      claude: false,
      openai: false,
      clis_checked: true,
      gemini_model: 'm',
      claude_model: '',
      openai_model: '',
    },
  }),
);
answerCommands((cmd) =>
  answers.has(cmd) ? answers.get(cmd) : Promise.reject(new Error(`no mock for ${cmd}`)),
);

const STORED_AS = 'launcher-layout';
const storage = window.localStorage;
const storeUrl = new URL('../stores/layout.svelte.ts', import.meta.url);
/** The choice as a page that starts now reads it. */
const restarted = async (): Promise<string> => {
  storeUrl.searchParams.set('start', String(Math.random()));
  const store = (await import(storeUrl.href)) as typeof import('../stores/layout.svelte.ts');
  return store.getLayout();
};

const { target } = await mountComponent(new URL('../../App.svelte', import.meta.url), {});
/** The layouts whose page is there: more than one would be a page left behind. */
const shown = () =>
  Object.entries({ refined: '.cols', cinematic: '.track', cockpit: '.reactor' })
    .filter(([, mark]) => target.querySelector(`:scope main ${mark}`) !== null)
    .map(([layout]) => layout)
    .join(' and ');
const scrim = () => target.querySelector('.scrim')?.classList[1];
const title = () => {
  const h1 = target.querySelector('h1');
  return h1?.getAttribute('aria-label') ?? h1?.textContent.trim();
};
const searched = () => target.querySelector<HTMLInputElement>('[aria-label="Search games"]')?.value;
const radios = () => [...target.querySelectorAll<HTMLInputElement>('input[type="radio"]')];
const checked = () =>
  radios()
    .filter((r) => r.checked)
    .map((r) => r.value);
const click = async (to: Element | null | undefined) => {
  assert.ok(to, 'no such element');
  to.dispatchEvent(new window.MouseEvent('click', { bubbles: true }) as unknown as Event);
  await settle();
};
const search = async (query: string) => {
  const field = target.querySelector<HTMLInputElement>('[aria-label="Search games"]');
  assert.ok(field, 'no search field');
  field.value = query;
  field.dispatchEvent(new window.Event('input', { bubbles: true }) as unknown as Event);
  await settle();
};
const button = (label: string) =>
  [...target.querySelectorAll('button')].find((b) => b.textContent.trim() === label);
const arrowUp = async () => {
  window.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowUp' }));
  await settle();
};
const take = (layout: string) => click(radios().find((r) => r.value === layout));

void test('LayoutPicker choice: it applies at once and keeps the game, the search and Settings', async () => {
  assert.equal(shown(), 'refined');
  await click([...target.querySelectorAll('button')].find((b) => b.textContent.includes('Orbit')));
  await search('orb');
  await click(target.querySelector('[aria-label="Settings"]'));
  await click(button('Look'));
  assert.deepEqual(checked(), ['refined']);

  await take('cinematic');
  assert.equal(shown(), 'cinematic');
  assert.equal(scrim(), 'cinematic', 'the scrim is tuned for each layout');
  assert.deepEqual(checked(), ['cinematic']);
  assert.ok(target.querySelector('[role="dialog"]') !== null, 'Settings closed');
  assert.equal(title(), 'Orbit Salvagers Nine');
  assert.equal(searched(), 'orb');

  await take('cockpit');
  assert.equal(shown(), 'cockpit');
  assert.equal(scrim(), 'cockpit');
  assert.deepEqual(checked(), ['cockpit']);
  assert.ok(target.querySelector('[role="dialog"]') !== null, 'Settings closed');
  assert.equal(title(), 'Orbit Salvagers Nine');
  assert.equal(searched(), 'orb');
});

void test('LayoutPicker choice: the layouts are one group of radio buttons with a name each', () => {
  assert.equal(target.querySelector(':scope fieldset legend')?.textContent, 'Launcher layout');
  assert.deepEqual(
    radios().map((r) => r.closest('label')?.querySelector('strong')?.textContent),
    ['Refined', 'Cinematic', 'Cockpit'],
  );
  assert.deepEqual(
    radios().map((r) => r.closest('label')?.querySelectorAll(':scope svg circle').length),
    [0, 0, 2],
    'only the core is drawn round',
  );
  assert.equal(new Set(radios().map((r) => r.name)).size, 1, 'arrow keys move within one name');
});

void test('LayoutPicker choice: it survives a restart, and an unknown one is Refined', async () => {
  await take('cinematic');
  assert.equal(await restarted(), 'cinematic');
  await take('cockpit');
  assert.equal(await restarted(), 'cockpit');
  storage.setItem(STORED_AS, 'hologram');
  assert.equal(await restarted(), 'refined');
  storage.removeItem(STORED_AS);
  assert.equal(await restarted(), 'refined');
});

void test('LayoutPicker choice: a layout that was left no longer listens', async () => {
  await take('cockpit');
  await click(button('Cancel'));
  await search('');
  await click(target.querySelector(':scope .reel [aria-label="Orbit Salvagers Nine"]'));
  await arrowUp();
  assert.equal(title(), 'Lanternfall Vale', 'the reel turns with the arrow keys');

  await click(target.querySelector(':scope .reel [aria-label="Orbit Salvagers Nine"]'));
  await click(target.querySelector('[aria-label="Settings"]'));
  await click(button('Look'));
  await take('refined');
  await click(button('Cancel'));
  assert.equal(shown(), 'refined');
  await arrowUp();
  assert.equal(title(), 'Orbit Salvagers Nine', 'the reel that is gone still turned');

  await click(target.querySelector('[aria-label="Settings"]'));
  await click(button('Look'));
});

void test('LayoutPicker choice: with refused storage it holds for this run', async () => {
  await take('refined');
  const refused = {
    getItem: () => {
      throw new Error('storage is off');
    },
    setItem: () => {
      throw new Error('storage is off');
    },
  };
  Object.defineProperty(globalThis, 'localStorage', { value: refused, configurable: true });
  try {
    assert.equal(await restarted(), 'refined');
    await take('cinematic');
    assert.equal(shown(), 'cinematic');
  } finally {
    Object.defineProperty(globalThis, 'localStorage', { value: storage, configurable: true });
  }
});
