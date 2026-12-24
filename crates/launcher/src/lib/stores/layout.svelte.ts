/**
 * Which layout the launcher shows. Only a matter of taste on this PC, so it is
 * kept in this window's localStorage and the backend never hears of it.
 */

export const LAYOUTS = [
  {
    key: 'refined',
    label: 'Refined',
    summary: 'Game list on the left, every detail on one page',
  },
  {
    key: 'cinematic',
    label: 'Cinematic',
    summary: 'Full-window art with your covers on a shelf',
  },
  {
    key: 'cockpit',
    label: 'Cockpit',
    summary: 'Sage as a glowing core with readouts around it',
  },
] as const;

export type Layout = (typeof LAYOUTS)[number]['key'];

const STORED_AS = 'launcher-layout';

function stored(): Layout {
  try {
    const saved = localStorage.getItem(STORED_AS);
    return LAYOUTS.find(({ key }) => key === saved)?.key ?? 'refined';
  } catch {
    return 'refined';
  }
}

let layout = $state<Layout>(stored());

export function getLayout(): Layout {
  return layout;
}

export function setLayout(next: Layout): void {
  layout = next;
  try {
    localStorage.setItem(STORED_AS, next);
  } catch {
    /* it still holds until the launcher quits */
  }
}
