import assert from 'node:assert/strict';
import { test } from 'node:test';
import { answerCommands, emitEvent } from '../test-support/mount.ts';

const game = (id: string, minutes = 0) => ({
  id,
  name: `Invented ${id}`,
  source: 'manual',
  source_id: null,
  exe_name: 'invented.exe',
  exe_path: null,
  install_dir: null,
  cover_art_path: null,
  last_played: null,
  play_time_minutes: minutes,
});

const launches: string[] = [];
const backend: { library: () => unknown; launchReply: Promise<string> } = {
  library: () => [game('g1'), game('g2')],
  launchReply: Promise.resolve('launching'),
};
answerCommands((cmd, args) => {
  switch (cmd) {
    case 'get_games':
      return backend.library();
    case 'launch_game':
      launches.push(String(args['gameId']));
      return backend.launchReply;
    default:
      return Promise.reject(new Error(`no mock for ${cmd}`));
  }
});

const store = (await import(
  new URL('games.svelte.ts', import.meta.url).href
)) as typeof import('./games.svelte.ts');
await store.loadGames();

void test('games store: a double click starts a game once', async () => {
  const reply = Promise.withResolvers<string>();
  backend.launchReply = reply.promise;
  const first = store.launchGame('g1');
  await store.launchGame('g1');
  assert.deepEqual(launches, ['g1']);
  reply.resolve('launching');
  await first;
});

void test('games store: a failed launch is told for its game and leaves the library', async () => {
  backend.launchReply = Promise.reject(new Error('the file is gone'));
  await store.launchGame('g2');
  assert.equal(store.getGameStatus('g2'), 'error');
  assert.match(store.getLaunchError('g2') ?? '', /the file is gone/u);
  assert.equal(store.getLaunchError('g1'), '');
  assert.equal(store.getError(), null, 'the sidebar would show a failed scan');
  assert.equal(store.getGames().length, 2);
});

void test('games store: a finished game reads its new play time', async () => {
  await emitEvent('game-linked', 'g1');
  assert.equal(store.getGameStatus('g1'), 'linked');
  backend.library = () => [game('g1', 30), game('g2')];
  await emitEvent('game-finished', 'g1');
  assert.equal(store.getGameStatus('g1'), 'idle');
  assert.equal(store.getGames()[0]?.play_time_minutes, 30);

  // A refresh that fails keeps the list on screen.
  backend.library = () => Promise.reject(new Error('busy'));
  await emitEvent('game-finished', 'g1');
  assert.equal(store.getGames().length, 2);
  assert.equal(store.getError(), null);
});
