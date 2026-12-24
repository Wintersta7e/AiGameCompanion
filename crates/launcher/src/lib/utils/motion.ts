// Numbers that move. With reduced motion every one of them shows at once.

const COUNT_MS = 900;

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
    if (from === to || matchMedia('(prefers-reduced-motion: reduce)').matches) {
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
