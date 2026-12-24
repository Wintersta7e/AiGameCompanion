import assert from 'node:assert/strict';
import { test } from 'node:test';
import { wideArt } from './art.ts';

void test('wideArt: a Steam cover has wide art beside it, any other image has none', () => {
  const base = 'https://cdn.cloudflare.steamstatic.com/steam/apps/1';
  assert.equal(wideArt(`${base}/library_600x900_2x.jpg`), `${base}/library_hero.jpg`);
  assert.equal(wideArt(`${base}/library_600x900.jpg`), `${base}/library_hero.jpg`);
  assert.equal(wideArt('data:image/png;base64,AAAA'), null);
  assert.equal(wideArt(null), null);
});
