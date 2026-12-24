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
    case 'scan_games':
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

void test('games store: a game that never appeared is known until it is launched again or runs', async () => {
  backend.library = () => [game('g1'), game('g2')];
  backend.launchReply = Promise.resolve('launching');
  const never = async () => {
    await emitEvent('game-never-appeared', 'g1');
    await emitEvent('game-finished', 'g1');
    return store.hasNeverAppeared('g1');
  };
  assert.equal(store.hasNeverAppeared('g1'), false);
  assert.equal(await never(), true, 'the end of the launch took it away');
  assert.equal(store.getGameStatus('g1'), 'idle');
  assert.equal(store.hasNeverAppeared('g2'), false);
  await store.launchGame('g1');
  assert.equal(store.hasNeverAppeared('g1'), false);
  assert.equal(await never(), true);
  await emitEvent('game-linked', 'g1');
  assert.equal(store.hasNeverAppeared('g1'), false);
  await emitEvent('game-finished', 'g1');
});

const finish = () => emitEvent('game-finished', 'g4');
const failing = () => Promise.reject(new Error('the disk is asleep'));

void test('games store: a lost selection moves to the first game, and to none in an empty library', async () => {
  const select = async (library: () => unknown, action: () => Promise<void>) => {
    backend.library = library;
    await action();
    return store.getSelectedGameId();
  };
  store.setSelectedGameId('g2');
  assert.equal(await select(() => [game('g1'), game('g2')], store.scanGames), 'g2');
  assert.equal(await select(() => [game('g3'), game('g1')], store.scanGames), 'g3', 'a scan');
  assert.equal(await select(() => [game('g4')], store.loadGames), 'g4', 'a load');
  assert.equal(await select(() => [game('g5'), game('g4')], finish), 'g4');
  assert.equal(await select(() => [game('g5')], finish), 'g5', 'the refresh when a game ends');

  assert.equal(await select(failing, store.scanGames), 'g5', 'a failed scan lost no game');
  assert.equal(await select(() => [], store.scanGames), null);
  assert.equal(await select(() => [game('g6')], store.scanGames), 'g6');
});

void test('games store: a log that did not open is told with the game it was asked from', async () => {
  backend.library = () => [game('g1'), game('g2')];
  await store.loadGames();
  store.setSelectedGameId('g1');
  await store.openLogs();
  assert.match(store.getLogsError() ?? '', /no mock for open_game_logs/u);
  store.setSelectedGameId('g1');
  assert.ok(store.getLogsError(), 'the same game was chosen again');
  store.setSelectedGameId('g2');
  assert.equal(store.getLogsError(), null);

  const late = store.openLogs();
  store.setSelectedGameId('g1');
  await late;
  assert.equal(store.getLogsError(), null, 'it was asked from another game');

  // A launch that fails must not be hidden behind an older problem.
  await store.openLogs();
  await store.launchGame('g1');
  assert.equal(store.getLogsError(), null);
});
