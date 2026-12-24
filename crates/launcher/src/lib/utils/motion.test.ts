import assert from 'node:assert/strict';
import { test, type TestContext } from 'node:test';
import { countUp, decode } from './motion.ts';

/** Stands in for the page: motion on or off, and frames the test runs by hand. */
function page(t: TestContext, reduced: boolean) {
  const frames = new Map<number, (now: number) => void>();
  let last = 0;
  const globals = {
    matchMedia: () => ({ matches: reduced }),
    requestAnimationFrame: (step: (now: number) => void) => {
      last += 1;
      frames.set(last, step);
      return last;
    },
    cancelAnimationFrame: (id: number) => {
      frames.delete(id);
    },
  };
  for (const [name, value] of Object.entries(globals)) {
    const before = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { configurable: true, value });
    t.after(() => {
      Reflect.deleteProperty(globalThis, name);
      if (before) Object.defineProperty(globalThis, name, before);
    });
  }
  t.mock.method(performance, 'now', () => 0);
  return {
    frames,
    /** Runs the waiting frames at `ms` after the start. */
    at: (ms: number) => {
      const due = frames.values().toArray();
      frames.clear();
      for (const step of due) step(ms);
    },
  };
}
const element = () => ({ textContent: '' }) as HTMLElement;
const ACUTE = '\u{301}';
/** One letter on the page, two code points in the string. */
const ACCENTED = `e${ACUTE}`;
const text = (n: number) => `${n}m`;

void test('countUp: counts to the number, and the next one goes on from what is shown', (t) => {
  const { at, frames } = page(t, false);
  const first = element();
  const stop = countUp(1000, text)(first);
  assert.equal(first.textContent, '0m');
  at(450);
  assert.equal(first.textContent, '938m');
  stop();
  assert.equal(frames.size, 0, 'a replaced count still runs');

  // Another game, in a rebuilt layout: neither from 0 nor from the 1000 never reached.
  const second = element();
  countUp(100, text)(second);
  assert.equal(second.textContent, '938m');
  at(900);
  assert.equal(second.textContent, '100m');
  assert.equal(frames.size, 0, 'a finished count still runs');

  const same = element();
  countUp(100, text)(same);
  assert.equal(same.textContent, '100m');
  assert.equal(frames.size, 0, 'nothing to count to');
});

void test('countUp: with reduced motion the number shows at once', (t) => {
  const { frames } = page(t, true);
  const node = element();
  countUp(2592, text)(node);
  assert.equal(node.textContent, '2592m');
  assert.equal(frames.size, 0);
});

void test('decode: letters resolve left to right, spaces stay, and a composed one is never halved', (t) => {
  const { at, frames } = page(t, false);
  t.mock.method(Math, 'random', () => 0);
  const node = element();
  const stop = decode(`No${ACCENTED} X`)(node);
  assert.equal(node.textContent, 'aaa a');
  at(310);
  assert.equal(node.textContent, `No${ACCENTED} a`);
  at(620);
  assert.equal(node.textContent, `No${ACCENTED} X`);
  assert.equal(frames.size, 0, 'a resolved title still runs');

  stop();
  decode('Other')(node)();
  assert.equal(frames.size, 0, 'a replaced title still runs');
});

void test('decode: with reduced motion the title shows at once', (t) => {
  const { frames } = page(t, true);
  const node = element();
  decode('Lanternfall Vale')(node);
  assert.equal(node.textContent, 'Lanternfall Vale');
  assert.equal(frames.size, 0);
});
