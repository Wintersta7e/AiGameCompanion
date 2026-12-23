import assert from 'node:assert/strict';
import { test } from 'node:test';
import { answerCommands, emitEvent, mountComponent, type Mounted } from '../test-support/mount.ts';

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
const backend: { health: () => unknown; scanOnStartup: boolean; savedProvider: string } = {
  health: () => HEALTHY,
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
      return [storedGame];
    case 'scan_games':
      return [storedGame, { ...storedGame, id: 'g2', name: 'Found Game' }];
    case 'available_providers':
      return {
        gemini: true,
        claude: true,
        openai: true,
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
  assert.equal(scanned.app.target.querySelector('[role="alert"]'), null);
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
