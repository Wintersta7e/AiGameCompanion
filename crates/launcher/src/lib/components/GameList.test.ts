import assert from 'node:assert/strict';
import { test } from 'node:test';
import { answerCommands, mountComponent, settle, window } from '../test-support/mount.ts';

const game = (id: string, name: string) => ({
  id,
  name,
  source: 'manual',
  source_id: null,
  exe_name: 'invented.exe',
  exe_path: null,
  install_dir: null,
  cover_art_path: null,
  last_played: null,
  play_time_minutes: 90,
});

const backend: { scan: () => unknown } = { scan: () => [] };
answerCommands((cmd) =>
  cmd === 'scan_games' ? backend.scan() : Promise.reject(new Error(`no mock for ${cmd}`)),
);

const store = (await import(
  new URL('../stores/games.svelte.ts', import.meta.url).href
)) as typeof import('../stores/games.svelte.ts');
await store.scanGames();
const list = await mountComponent(new URL('GameList.svelte', import.meta.url), {});

const text = () => list.target.textContent;
const button = (label: string) =>
  [...list.target.querySelectorAll('button')].find((b) => b.textContent.includes(label));
const click = async (target: Element | null | undefined) => {
  assert.ok(target, 'no such button');
  target.dispatchEvent(new window.MouseEvent('click', { bubbles: true }) as unknown as Event);
  await settle();
};
const search = async (query: string) => {
  const input = list.target.querySelector('input');
  assert.ok(input, 'no search field');
  input.value = query;
  input.dispatchEvent(new window.Event('input', { bubbles: true }) as unknown as Event);
  await settle();
};

void test('GameList: an empty library offers a scan, and the found games are listed', async () => {
  assert.match(text(), /No games bound yet/u);
  backend.scan = () => [game('g1', 'Alpha Quest'), game('g2', 'Beta Run')];
  await click(button('Scan for games'));
  assert.ok(button('Alpha Quest') && button('Beta Run'), text());
  assert.match(button('Alpha Quest')?.textContent ?? '', /1h/u);
});

void test('GameList: the search narrows the list whatever the case, and a click selects', async () => {
  await search('bETA');
  assert.equal(button('Alpha Quest'), undefined);
  await click(button('Beta Run'));
  assert.equal(store.getSelectedGameId(), 'g2');

  await search('zzz');
  assert.match(text(), /No games match .zzz./u);
  await search('');
  assert.ok(button('Alpha Quest') && button('Beta Run'), text());
});

void test('GameList: a failed scan says why, and the next good one brings the list back', async () => {
  backend.scan = () => Promise.reject(new Error('the folder is locked'));
  await click(button('Bind a new game'));
  assert.match(text(), /Scan failed.*the folder is locked/su);
  backend.scan = () => [game('g1', 'Alpha Quest')];
  await click(button('Bind a new game'));
  assert.ok(button('Alpha Quest'), text());
  assert.doesNotMatch(text(), /Scan failed/u);
});
