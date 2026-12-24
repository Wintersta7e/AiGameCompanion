/**
 * Per-game accent extraction — the "cover art drives the color" idea.
 *
 * `dominantAccent` downscales the cover image to a tiny canvas, averages the
 * vibrant pixels (weighted by saturation), and normalises the result to a
 * pleasant accent (consistent lightness/chroma). If the image can't be read
 * (cross-origin taint on Steam-CDN art, missing file, etc.) the caller should
 * fall back to `hashHue`.
 *
 * NOTE: Steam CDN images are cross-origin. For getImageData to work without
 * tainting the canvas, either (a) proxy/cache cover art locally in the Tauri
 * backend and serve via convertFileSrc, or (b) accept the hashed-hue fallback.
 */
import { on } from 'svelte/events';

/** The UTF-16 unit at `i`: an astral character counts as its two halves. */
function codeUnit(text: string, i: number): number {
  const point = text.codePointAt(i) ?? 0;
  return point > 0xffff ? 0xd800 + ((point - 0x10000) >> 10) : point;
}

export function hashHue(seed: string): string {
  let h = 0;
  for (let i = 0; i < seed.length; i++) h = (h * 31 + codeUnit(seed, i)) >>> 0;
  const hue = h % 360;
  // oklch keeps lightness/chroma constant across games -> harmonious palette
  return `oklch(0.74 0.15 ${hue})`;
}

function loadImage(src: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.crossOrigin = 'anonymous';
    on(img, 'load', () => {
      resolve(img);
    });
    on(img, 'error', () => {
      reject(new Error('the image did not load'));
    });
    img.src = src;
  });
}

/** One sRGB channel, 0 to 255, as linear light. */
function linear(channel: number): number {
  const v = channel / 255;
  return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
}

/** The OKLCH hue, in degrees, of an sRGB color: the hue `oklch()` below is given. */
function oklchHue(r: number, g: number, b: number): number {
  const [lr, lg, lb] = [linear(r), linear(g), linear(b)];
  const l = Math.cbrt(0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb);
  const m = Math.cbrt(0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb);
  const s = Math.cbrt(0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb);
  const greenRed = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const blueYellow = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
  const hue = (Math.atan2(blueYellow, greenRed) * 180) / Math.PI;
  return (hue + 360) % 360;
}

export async function dominantAccent(src: string): Promise<string> {
  const img = await loadImage(src);
  const w = 48;
  const h = Math.max(1, Math.round((48 * img.height) / Math.max(1, img.width)));
  const canvas = document.createElement('canvas');
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  if (!ctx) throw new Error('no 2d context');
  ctx.drawImage(img, 0, 0, w, h);
  const { data } = ctx.getImageData(0, 0, w, h);

  let r = 0,
    g = 0,
    b = 0,
    n = 0;
  for (let i = 0; i < data.length; i += 4) {
    const R = data[i] ?? 0,
      G = data[i + 1] ?? 0,
      B = data[i + 2] ?? 0;
    const max = Math.max(R, G, B),
      min = Math.min(R, G, B);
    const sat = max === 0 ? 0 : (max - min) / max;
    const lum = (max + min) / 2;
    if (sat <= 0.22 || lum <= 38 || lum >= 232) continue;
    const wt = sat * sat; // favour the most saturated pixels
    r += R * wt;
    g += G * wt;
    b += B * wt;
    n += wt;
  }
  if (n === 0) throw new Error('no vibrant pixels');
  const hue = oklchHue(r / n, g / n, b / n);
  // normalise to a consistent, comfortable accent regardless of source vividness
  return `oklch(0.74 0.155 ${Math.round(hue)})`;
}

/**
 * Where a game's color is kept. The panel gets the name cleaned of invisible
 * characters and cut by the backend, so only the first letters and digits
 * count: they are the same in both windows.
 */
function storageKey(gameName: string): string {
  const letters = gameName.match(/(?!\p{Default_Ignorable_Code_Point})[\p{L}\p{N}]/gu) ?? [];
  return `accent:${letters.slice(0, 100).join('') || gameName}`;
}

/** Keeps a game's color for the panel, which has no cover to read it from. */
export function rememberAccent(gameName: string, accent: string): void {
  try {
    localStorage.setItem(storageKey(gameName), accent);
  } catch {
    /* storage is off: the panel shows a hashed hue */
  }
}

/** The color the launcher last showed for this game, if any. */
export function recallAccent(gameName: string): string | null {
  try {
    return localStorage.getItem(storageKey(gameName));
  } catch {
    return null;
  }
}
