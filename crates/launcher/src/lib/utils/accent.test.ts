import assert from 'node:assert/strict';
import { test } from 'node:test';
import { dominantAccent, hashHue } from './accent.ts';

const CONTROLLER = '\u{1F3AE}';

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
    ['red', [[255, 0, 0]], 0],
    ['orange', [[255, 128, 0]], 30],
    ['green', [[0, 255, 0]], 120],
    ['blue', [[0, 0, 255]], 240],
    ['pink', [[255, 0, 128]], 330],
    ['green among grey, black and white', [grey, [0, 0, 0], [0, 255, 0], [255, 255, 255]], 120],
    [
      'blue beside a faint red',
      [
        [0, 0, 255],
        [200, 150, 150],
      ],
      241,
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
