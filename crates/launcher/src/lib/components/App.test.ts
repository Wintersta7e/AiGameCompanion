import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  answerCommands,
  emitEvent,
  mountComponent,
  settle,
  window,
  type Mounted,
} from '../test-support/mount.ts';
import { hashHue } from '../utils/accent.ts';

const storedGame = {
  id: 'g1',
  name: 'Stored Game',
  source: 'manual',
  source_id: null,
  exe_name: 'invented.exe',
  exe_path: null,
  install_dir: null,
  cover_art_path: null,
  last_played: null,
  play_time_minutes: 90,
};

const HEALTHY = { read_only: null, notice: null };
const backend: {
  health: () => unknown;
  library: unknown[];
  scanOnStartup: boolean;
  savedProvider: string;
} = {
  health: () => HEALTHY,
  library: [storedGame],
  scanOnStartup: true,
  savedProvider: '',
};
const calls: string[] = [];
answerCommands((cmd) => {
  calls.push(cmd);
  switch (cmd) {
    case 'state_health':
      return backend.health();
    case 'get_settings':
      return { scan_on_startup: backend.scanOnStartup, active_provider: backend.savedProvider };
    case 'get_games':
      return backend.library;
    case 'scan_games':
      return [storedGame, { ...storedGame, id: 'g2', name: 'Found Game' }];
    case 'available_providers':
      return {
        gemini: true,
        claude: true,
        openai: true,
        clis_checked: true,
        gemini_model: 'm',
        claude_model: '',
        openai_model: '',
      };
    case 'hotkey_status':
      return [];
    case 'plugin:app|version':
      return '9.8.7';
    default:
      return Promise.reject(new Error(`no mock for ${cmd}`));
  }
});

/** Starts the launcher and gives the library commands its start sent. */
const start = async (): Promise<{ app: Mounted; library: string[] }> => {
  calls.length = 0;
  const app = await mountComponent(new URL('../../App.svelte', import.meta.url), {});
  return { app, library: calls.filter((cmd) => cmd === 'get_games' || cmd === 'scan_games') };
};
const pressed = (app: Mounted) =>
  [...app.target.querySelectorAll('button[aria-pressed="true"]')].map((b) => b.textContent.trim());

void test('App: a library that could not be read is shown, never scanned over', async () => {
  backend.health = () => ({ read_only: 'the library file is locked', notice: null });
  const { app, library } = await start();
  assert.deepEqual(library, ['get_games'], 'a scan replaces the games that could not be read');
  const alert = app.target.querySelector('[role="alert"]')?.textContent ?? '';
  assert.match(alert, /nothing will be saved.*the library file is locked/su);
  await app.unmount();
});

void test('App: with no answer about the library the stored games load and no scan starts', async () => {
  backend.health = () => Promise.reject(new Error('state_health did not answer'));
  const { app, library } = await start();
  assert.deepEqual(library, ['get_games'], 'a scan ran over a library that may be read-only');
  assert.match(app.target.textContent, /Stored Game/u);
  await app.unmount();
});

void test('App: a healthy library is scanned at start only when the setting asks for it', async () => {
  backend.health = () => HEALTHY;
  const scanned = await start();
  assert.deepEqual(scanned.library, ['scan_games']);
  assert.match(scanned.app.target.textContent, /Found Game/u);
  assert.ok(scanned.app.target.querySelector('[role="alert"]') === null, 'a warning shows');
  await scanned.app.unmount();

  backend.scanOnStartup = false;
  const loaded = await start();
  assert.deepEqual(loaded.library, ['get_games']);
  await loaded.app.unmount();
});

void test('App: the saved provider shows from the start and follows a choice made elsewhere', async () => {
  backend.savedProvider = 'claude';
  const { app } = await start();
  assert.deepEqual(pressed(app), ['Claude']);
  backend.savedProvider = 'openai';
  await emitEvent('providers-changed', null);
  assert.deepEqual(pressed(app), ['OpenAI']);
  await app.unmount();
});

void test('App banners: an unreadable library and a repaired one are both told, the second until dismissed', async () => {
  backend.health = () => ({ read_only: 'the file is locked', notice: 'A copy was kept.' });
  const { app } = await start();
  const alert = app.target.querySelector('[role="alert"]');
  assert.match(alert?.textContent ?? '', /could not be read.*the file is locked/su);
  const notice = () =>
    [...app.target.querySelectorAll('[role="status"]')].find((e) =>
      e.textContent.includes('Dismiss'),
    );
  assert.match(notice()?.textContent ?? '', /A copy was kept\./u);

  await emitEvent('state-save-failed', 'The play time was not saved.');
  assert.match(notice()?.textContent ?? '', /The play time was not saved\./u);
  notice()
    ?.querySelector('button')
    ?.dispatchEvent(new window.MouseEvent('click', { bubbles: true }) as unknown as Event);
  await settle();
  assert.ok(notice() === undefined, 'the notice is still there');
  assert.ok(app.target.querySelector('[role="alert"]'), 'the unreadable library went with it');
  await app.unmount();
});

void test('App: the health of the library is asked for once, before the scan', async () => {
  backend.health = () => HEALTHY;
  backend.scanOnStartup = true;
  const { app } = await start();
  assert.deepEqual(
    calls.filter((cmd) => cmd === 'state_health' || cmd === 'scan_games'),
    ['state_health', 'scan_games'],
  );
  assert.equal(calls.filter((cmd) => cmd === 'hotkey_status').length, 1);
  await app.unmount();
});

void test('App: the selected game colors the window, and motion rests without the focus', async () => {
  const root = window.document.documentElement;
  const { app } = await start();
  assert.equal(root.style.getPropertyValue('--accent'), hashHue('g1'));
  assert.equal(root.hasAttribute('data-resting'), false);

  const focus = { held: false };
  Object.assign(window.document, { hasFocus: () => focus.held });
  window.dispatchEvent(new window.Event('blur'));
  assert.equal(root.hasAttribute('data-resting'), true);
  focus.held = true;
  window.dispatchEvent(new window.Event('focus'));
  assert.equal(root.hasAttribute('data-resting'), false);

  const move = { clientX: window.innerWidth, clientY: 0 };
  window.dispatchEvent(new window.PointerEvent('pointermove', move));
  assert.equal(root.style.getPropertyValue('--px'), '1.000');
  assert.equal(root.style.getPropertyValue('--py'), '-1.000');
  await app.unmount();
  await settle();
  window.dispatchEvent(new window.PointerEvent('pointermove', { clientX: 0, clientY: 0 }));
  assert.equal(root.style.getPropertyValue('--px'), '1.000', 'a closed page still follows');
});

void test('App: behind an Epic game stands its cover, and without one only its color', async () => {
  const epic = { ...storedGame, id: 'epic_i1', source: 'epic' };
  const cover = 'http://localhost/tall.jpg?w=600&h=800&resize=1';
  const behind = async (cover_art_path: string | null) => {
    Object.assign(backend, { scanOnStartup: false, library: [{ ...epic, cover_art_path }] });
    const { app } = await start();
    const art = [...app.target.querySelectorAll<HTMLImageElement>(':scope .scene img')];
    const seen = {
      art: art.map((img) => [img.src, img.classList.contains('portrait')]),
      plain: app.target.querySelectorAll(':scope .scene .no-art').length,
    };
    await app.unmount();
    return seen;
  };
  assert.deepEqual(await behind(cover), { art: [[cover, true]], plain: 0 });
  assert.deepEqual(await behind(null), { art: [], plain: 1 });
});
