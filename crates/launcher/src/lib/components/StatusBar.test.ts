import assert from 'node:assert/strict';
import { test } from 'node:test';
import { answerCommands, mountComponent } from '../test-support/mount.ts';

const backend: { hotkeys: () => unknown } = { hotkeys: () => ['Ctrl+Shift+G', 'Ctrl+Shift+T'] };
answerCommands((cmd) => {
  switch (cmd) {
    case 'hotkey_status':
      return backend.hotkeys();
    default:
      return Promise.reject(new Error(`no mock for ${cmd}`));
  }
});
const store = (await import(
  new URL('../stores/game-view.svelte.ts', import.meta.url).href
)) as typeof import('../stores/game-view.svelte.ts');
const url = new URL('StatusBar.svelte', import.meta.url);

void test('StatusBar: with no answer about the hotkeys it claims nothing, nor does the page', async () => {
  const answer = backend.hotkeys;
  backend.hotkeys = () => Promise.reject(new Error('not yet'));
  const bar = await mountComponent(url, { gameCount: 3 });
  assert.doesNotMatch(bar.target.textContent, /hotkey|unavailable/iu);
  assert.equal(store.sageHotkeyWorks(), false);
  await bar.unmount();
  backend.hotkeys = answer;
});

void test('StatusBar: a taken hotkey is named in red, and the page stops offering it', async () => {
  const bar = await mountComponent(url, { gameCount: 3 });
  const red = bar.target.querySelector('.text-err')?.textContent ?? '';
  assert.match(red, /Ctrl\+Shift\+G, Ctrl\+Shift\+T unavailable/u);
  assert.equal(store.sageHotkeyWorks(), false);
  await bar.unmount();

  // Only the one that opens Sage counts for the page.
  backend.hotkeys = () => ['Ctrl+Shift+T'];
  const other = await mountComponent(url, { gameCount: 3 });
  assert.ok(other.target.querySelector('.text-err'));
  assert.equal(store.sageHotkeyWorks(), true);
  await other.unmount();
});
