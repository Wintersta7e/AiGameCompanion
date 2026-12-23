import assert from 'node:assert/strict';
import { test } from 'node:test';
import { settle, window } from '../test-support/mount.ts';
import { dominantAccent, hashHue } from '../utils/accent.ts';
import type { Game } from './games.svelte.ts';

type Pixel = readonly [number, number, number];

// Every cover asked for, in order; it loads, or fails, when the test says so.
class Cover extends window.EventTarget {
  width = 1;
  height = 1;
  src = '';
  pixel: Pixel = [0, 0, 0];
  constructor() {
    super();
    covers.push(this);
  }
  async load(pixel: Pixel): Promise<void> {
    this.pixel = pixel;
    this.dispatchEvent(new window.Event('load'));
    await settle();
  }
  async fail(): Promise<void> {
    this.dispatchEvent(new window.Event('error'));
    await settle();
  }
}
const covers: Cover[] = [];
Object.assign(globalThis, { Image: Cover });
Object.assign(window.HTMLCanvasElement.prototype, {
  getContext: () => {
    let drawn: Pixel = [0, 0, 0];
    return {
      drawImage: (cover: Cover) => {
        drawn = cover.pixel;
      },
      getImageData: () => ({ data: [...drawn, 255] }),
    };
  },
});

const store = (await import(
  new URL('accent.svelte.ts', import.meta.url).href
)) as typeof import('./accent.svelte.ts');

const game = (id: string, cover: string | null): Game => ({
  id,
  name: `Invented ${id}`,
  source: 'manual',
  source_id: null,
  exe_name: 'invented.exe',
  exe_path: null,
  install_dir: null,
  cover_art_path: cover,
  last_played: null,
  play_time_minutes: 0,
});
const accent = () => document.documentElement.style.getPropertyValue('--accent');
const latestCover = (src: string): Cover => {
  const cover = covers.at(-1);
  assert.equal(cover?.src, src, 'the cover was not asked for');
  return cover;
};
const accentOf = async (pixel: Pixel): Promise<string> => {
  const reading = dominantAccent('a cover read by the test');
  await latestCover('a cover read by the test').load(pixel);
  return reading;
};

const RED: Pixel = [255, 0, 0];
const BLUE: Pixel = [0, 0, 255];

void test('accent store: a game starts with the color of its name and takes its cover color', async () => {
  const red = await accentOf(RED);
  store.setAccentFromGame(game('g1', 'red.jpg'));
  assert.equal(accent(), hashHue('g1'));
  await latestCover('red.jpg').load(RED);
  assert.equal(accent(), red);
});

void test('accent store: a cover that arrives late does not color another game', async () => {
  const blue = await accentOf(BLUE);
  store.setAccentFromGame(game('g2', 'blue.jpg'));
  const late = latestCover('blue.jpg');
  store.setAccentFromGame(game('g3', null));
  await late.load(BLUE);
  assert.equal(accent(), hashHue('g3'), 'the cover of the game left behind colored this one');

  // Its color is kept for when that game is selected again.
  store.setAccentFromGame(game('g2', 'blue.jpg'));
  assert.equal(accent(), blue);
});

void test('accent store: a cover that cannot be read leaves the color of the name', async () => {
  store.setAccentFromGame(game('g4', 'gone.jpg'));
  await latestCover('gone.jpg').fail();
  assert.equal(accent(), hashHue('g4'));

  // It is not asked for again each time the game is selected.
  const asked = covers.length;
  store.setAccentFromGame(game('g3', null));
  store.setAccentFromGame(game('g4', 'gone.jpg'));
  assert.equal(accent(), hashHue('g4'));
  assert.equal(covers.length, asked);
});
