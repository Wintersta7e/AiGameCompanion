import assert from 'node:assert/strict';
import { test } from 'node:test';
import { answerCommands, mountComponent, settle, window } from '../test-support/mount.ts';

const available = { gemini: false, claude: true, openai: false };
const backend: { clisChecked: boolean; savedProvider: string; failedHotkeys: string[] } = {
  clisChecked: false,
  savedProvider: '',
  failedHotkeys: [],
};
const picks: unknown[] = [];
answerCommands((cmd, args) => {
  switch (cmd) {
    case 'available_providers':
      return {
        ...available,
        clis_checked: backend.clisChecked,
        gemini_model: 'm',
        claude_model: 'c',
        openai_model: '',
      };
    case 'get_settings':
      return { active_provider: backend.savedProvider };
    case 'hotkey_status':
      return backend.failedHotkeys;
    case 'set_active_provider':
      picks.push(args['provider']);
      return Promise.reject(new Error('the library is read-only'));
    case 'plugin:app|version':
      return '9.8.7';
    default:
      return Promise.reject(new Error(`no mock for ${cmd}`));
  }
});

const store = (await import(
  new URL('../stores/companion.svelte.ts', import.meta.url).href
)) as typeof import('../stores/companion.svelte.ts');
const opened = { settings: 0 };
const bar = await mountComponent(new URL('TopBar.svelte', import.meta.url), {
  onOpenSettings: () => {
    opened.settings += 1;
  },
});
await store.loadProvider();
await settle();

const button = (label: string) =>
  [...bar.target.querySelectorAll('button')].find((b) => b.textContent.trim() === label);
const pressed = () =>
  [...bar.target.querySelectorAll('button[aria-pressed="true"]')].map((b) => b.textContent.trim());
const click = async (target: Element | null | undefined) => {
  assert.ok(target, 'no such button');
  target.dispatchEvent(new window.MouseEvent('click', { bubbles: true }) as unknown as Event);
  await settle();
};

void test('TopBar: with nothing chosen the first provider that can answer shows, unsaved', () => {
  assert.deepEqual(pressed(), ['Claude']);
  assert.deepEqual(picks, []);
  assert.equal(button('Gemini')?.disabled, true);
  assert.equal(button('Claude')?.disabled, false);
});

void test('TopBar: a provider is called missing only once the CLIs were looked for', async () => {
  assert.equal(button('OpenAI')?.disabled, true);
  assert.match(button('OpenAI')?.title ?? '', /^Checking/u);
  backend.clisChecked = true;
  await store.refreshAvailability();
  await settle();
  assert.match(button('OpenAI')?.title ?? '', /Not set up yet/u);
  assert.equal(button('Claude')?.title, '', 'a provider that can answer has nothing to explain');
});

void test('TopBar: a saved provider that cannot answer stays the choice', async () => {
  backend.savedProvider = 'openai';
  await store.loadProvider();
  await settle();
  assert.deepEqual(pressed(), ['OpenAI'], 'the choice moved to another provider');
});

void test('TopBar: a pick that could not be saved still holds', async () => {
  await click(button('Claude'));
  assert.deepEqual(picks, ['claude']);
  await store.loadProvider();
  await settle();
  assert.deepEqual(pressed(), ['Claude'], 'the stored provider replaced the pick');
});

void test('TopBar: the gear opens Settings', async () => {
  await click(bar.target.querySelector('[aria-label="Settings"]'));
  assert.equal(opened.settings, 1);
});

void test('StatusBar: names the failed hotkeys, the version and the number of games', async () => {
  const url = new URL('StatusBar.svelte', import.meta.url);
  const ready = await mountComponent(url, { gameCount: 1 });
  assert.match(ready.target.textContent, /Hotkeys ready\s+1 game\s+Sage v9\.8\.7/u);
  await ready.unmount();

  backend.failedHotkeys = ['Ctrl+Shift+T'];
  const failed = await mountComponent(url, { gameCount: 2 });
  assert.match(failed.target.textContent, /Ctrl\+Shift\+T unavailable.*2 games/su);
  await failed.unmount();
});
