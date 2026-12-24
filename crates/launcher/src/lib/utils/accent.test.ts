import assert from 'node:assert/strict';
import { test } from 'node:test';
import { dominantAccent, hashHue, recallAccent, rememberAccent } from './accent.ts';

const CONTROLLER = '\u{1F3AE}';
const TRADEMARK = '\u{2122}';
const ZERO_WIDTH_SPACE = '\u{200B}';
const HANGUL_FILLER = '\u{3164}';
const ELLIPSIS = '\u{2026}';
const MOONLIGHT = '\u{6708}\u{5149}';

type Pixel = readonly [number, number, number];

// A cover's URL holds its pixels as JSON; `null` is an image that fails to load.
class CoverImage extends EventTarget {
  width = 48;
  height = 1;
  pixels: Pixel[] = [];
  set src(url: string) {
    const pixels = JSON.parse(url) as Pixel[] | null;
    queueMicrotask(() => {
      if (!pixels) {
        this.dispatchEvent(new Event('error'));
        return;
      }
      this.pixels = pixels;
      this.dispatchEvent(new Event('load'));
    });
  }
}
Object.assign(globalThis, {
  Image: CoverImage,
  document: {
    createElement: () => {
      let drawn: Pixel[] = [];
      return {
        getContext: () => ({
          drawImage: (image: CoverImage) => {
            drawn = image.pixels;
          },
          getImageData: () => ({ data: drawn.flatMap((pixel) => [...pixel, 255]) }),
        }),
      };
    },
  },
});

const accentOf = (pixels: Pixel[] | null): Promise<string> =>
  dominantAccent(JSON.stringify(pixels));

void test('hashHue: a name always gets the same hue', () => {
  assert.equal(hashHue(''), 'oklch(0.74 0.15 0)');
  assert.equal(hashHue('a'), 'oklch(0.74 0.15 97)');
  assert.equal(hashHue('ab'), 'oklch(0.74 0.15 225)');
  assert.equal(hashHue(CONTROLLER), 'oklch(0.74 0.15 298)');
});

void test('dominantAccent: the hue of the vivid pixels, the most saturated first', async () => {
  const grey: Pixel = [128, 128, 128];
  const rows: [string, Pixel[], number][] = [
    ['red', [[255, 0, 0]], 29],
    ['orange', [[255, 128, 0]], 53],
    ['green', [[0, 255, 0]], 142],
    ['blue', [[0, 0, 255]], 264],
    ['pink', [[255, 0, 128]], 2],
    ['green among grey, black and white', [grey, [0, 0, 0], [0, 255, 0], [255, 255, 255]], 142],
    [
      'blue beside a faint red',
      [
        [0, 0, 255],
        [200, 150, 150],
      ],
      265,
    ],
  ];
  const accents = await Promise.all(rows.map(([, pixels]) => accentOf(pixels)));
  assert.deepEqual(
    accents.map((accent, i) => [rows[i]?.[0], accent]),
    rows.map(([name, , hue]) => [name, `oklch(0.74 0.155 ${String(hue)})`]),
  );
});

void test('dominantAccent: fails when the cover has no vivid pixel or cannot be read', async () => {
  const dark: Pixel = [20, 0, 0];
  await assert.rejects(accentOf([[128, 128, 128], dark]), /no vibrant pixels/u);
  await assert.rejects(accentOf(null), /did not load/u);
});

// The panel is given a game's name cleaned of invisible characters and cut.
const stored = new Map<string, string>();
const storage = {
  getItem: (key: string) => stored.get(key) ?? null,
  setItem: (key: string, value: string) => {
    stored.set(key, value);
  },
};
const refuse = () => {
  throw new Error('storage is off');
};
const useStorage = (value: unknown) => {
  Object.defineProperty(globalThis, 'localStorage', { value, configurable: true });
};

void test('stored color: both windows find it, however the name was cleaned or cut', () => {
  useStorage(storage);
  const long = 'Lantern '.repeat(40);
  const rows: [string, string, string][] = [
    ['symbols and spaces', `Lanternfall${TRADEMARK}:  Vale 2`, `Lanternfall${TRADEMARK}: Vale 2`],
    ['invisible characters', `Moss${ZERO_WIDTH_SPACE}gate${HANGUL_FILLER} Keep`, 'Mossgate Keep'],
    ['300 letters', 'x'.repeat(300), `${'x'.repeat(127)}${ELLIPSIS}`],
    ['a long name of words', long, `${long.slice(0, 127)}${ELLIPSIS}`],
    ['no letter at all', '!!!', '!!!'],
  ];
  for (const [what, launcherName, panelName] of rows) {
    stored.clear();
    rememberAccent(launcherName, 'oklch(0.74 0.155 29)');
    assert.equal(recallAccent(panelName), 'oklch(0.74 0.155 29)', what);
  }
  rememberAccent('x'.repeat(300), 'kept short');
  assert.ok(stored.keys().every((key) => key.length <= 'accent:'.length + 100));

  // Other names, in letters of any script, have their own color.
  rememberAccent(MOONLIGHT, 'one');
  assert.equal(recallAccent(`${MOONLIGHT} 2`), null);
  assert.equal(recallAccent('???'), null);
});

void test('stored color: storage that refuses changes nothing', () => {
  useStorage({ getItem: refuse, setItem: refuse });
  rememberAccent('Lanternfall Vale', 'oklch(0.74 0.155 29)');
  assert.equal(recallAccent('Lanternfall Vale'), null);
});
