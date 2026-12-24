// Makes every icon file `src-tauri/tauri.conf.json` names from the two drawings
// beside them.
//
//   node scripts/make-icons.ts
//
// `tauri icon` draws one source at every size. `icon.svg` turns to mud below 48
// pixels, so those sizes come from `icon-small.svg`, and `icon.ico` is put
// together from the layers of both.
import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

const LAUNCHER = path.resolve(import.meta.dirname, '..');
const ICONS = path.join(LAUNCHER, 'src-tauri', 'icons');
const SMALL_BELOW = 48;
const HEADER = 6;
const ENTRY = 16;

const draw = (source: string, out: string): void => {
  const tauri = path.join(LAUNCHER, 'node_modules', '@tauri-apps', 'cli', 'tauri.js');
  const run = spawnSync(process.execPath, [tauri, 'icon', path.join(ICONS, source), '-o', out], {
    cwd: LAUNCHER,
    encoding: 'utf8',
  });
  if (run.status !== 0) throw new Error(`tauri icon failed on ${source}: ${run.stderr}`);
};

interface Layer {
  readonly size: number;
  readonly entry: Buffer;
  readonly image: Buffer;
}

const layersOf = (file: string): Layer[] => {
  const ico = readFileSync(file);
  return Array.from({ length: ico.readUInt16LE(4) }, (_, i) => {
    const entry = Buffer.from(ico.subarray(HEADER + i * ENTRY, HEADER + (i + 1) * ENTRY));
    const start = entry.readUInt32LE(12);
    // The format writes 256 as 0.
    const width = entry.readUInt8(0);
    const size = width === 0 ? 256 : width;
    return { size, entry, image: ico.subarray(start, start + entry.readUInt32LE(8)) };
  });
};

const icoOf = (layers: readonly Layer[]): Buffer => {
  const header = Buffer.alloc(HEADER);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(layers.length, 4);
  let start = HEADER + layers.length * ENTRY;
  for (const { entry, image } of layers) {
    entry.writeUInt32LE(start, 12);
    start += image.length;
  }
  return Buffer.concat([header, ...layers.map((l) => l.entry), ...layers.map((l) => l.image)]);
};

const work = mkdtempSync(path.join(tmpdir(), 'icons-'));
try {
  const [large, small] = [path.join(work, 'large'), path.join(work, 'small')];
  draw('icon.svg', large);
  draw('icon-small.svg', small);

  copyFileSync(path.join(small, '32x32.png'), path.join(ICONS, '32x32.png'));
  for (const name of ['128x128.png', '128x128@2x.png', 'icon.icns']) {
    copyFileSync(path.join(large, name), path.join(ICONS, name));
  }
  const layers = [
    ...layersOf(path.join(small, 'icon.ico')).filter((l) => l.size < SMALL_BELOW),
    ...layersOf(path.join(large, 'icon.ico')).filter((l) => l.size >= SMALL_BELOW),
  ];
  writeFileSync(path.join(ICONS, 'icon.ico'), icoOf(layers));
  process.stdout.write(`icon.ico: ${layers.map((l) => l.size).join(', ')} pixels\n`);
} finally {
  rmSync(work, { recursive: true, force: true });
}
