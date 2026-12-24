// Numbers and titles that move. With reduced motion every one of them shows at once.

const COUNT_MS = 900;
const DECODE_MS = 620;
// Of about one width, so that a title hardly shakes while it resolves.
const NOISE = 'abcdeghknopqrsuvxyz0123456789';

const still = () => matchMedia('(prefers-reduced-motion: reduce)').matches;

/** The number the page shows now: a layout that is rebuilt goes on from it. */
const page = { shown: 0 };

/** An attachment that counts its element from the number last shown up or down to `to`. */
export function countUp(
  to: number,
  text: (n: number) => string,
): (node: HTMLElement) => () => void {
  return (node) => {
    const show = (n: number) => {
      page.shown = n;
      node.textContent = text(n);
    };
    const from = page.shown;
    let frame = 0;
    if (from === to || still()) {
      show(to);
    } else {
      show(from);
      const start = performance.now();
      const step = (now: number) => {
        const done = Math.min(1, Math.max(0, (now - start) / COUNT_MS));
        show(Math.round(from + (to - from) * (1 - (1 - done) ** 4)));
        if (done < 1) frame = requestAnimationFrame(step);
      };
      frame = requestAnimationFrame(step);
    }
    return () => {
      cancelAnimationFrame(frame);
    };
  };
}

/** An attachment that lets `text` resolve out of random letters, left to right. */
export function decode(text: string): (node: HTMLElement) => () => void {
  return (node) => {
    let frame = 0;
    if (still()) {
      node.textContent = text;
    } else {
      // Whole characters: half of a composed one would show as a box.
      const letters = Array.from(new Intl.Segmenter().segment(text), ({ segment }) => segment);
      const start = performance.now();
      const step = (now: number) => {
        const done = Math.max(0, (now - start) / DECODE_MS) * letters.length;
        node.textContent = letters
          .map((letter, i) =>
            letter === ' ' || i < done
              ? letter
              : NOISE.charAt(Math.floor(Math.random() * NOISE.length)),
          )
          .join('');
        if (done < letters.length) frame = requestAnimationFrame(step);
      };
      step(start);
    }
    return () => {
      cancelAnimationFrame(frame);
    };
  };
}
