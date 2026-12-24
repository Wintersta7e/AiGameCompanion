/**
 * Live accent store. Sets the document root's `--accent`, which every component
 * reads, from the selected game's cover art. The color last shown for a game is
 * stored under its name: it shows at once the next time, and the panel, which
 * has no cover, shows the same one.
 */
import type { Game } from './games.svelte';
import { dominantAccent, hashHue, recallAccent, rememberAccent } from '../utils/accent';

// The color read from each game's cover in this run; null for a cover that
// could not be read, which is not asked for again.
// eslint-disable-next-line svelte/prefer-svelte-reactivity -- a plain memo, never read in a template or $derived
const covers = new Map<string, string | null>();
// Latest game we were asked to theme for; guards async cover-art extraction
// against a stale result landing after the user has switched games.
let currentGameId: string | null = null;

function apply(value: string): void {
  document.documentElement.style.setProperty('--accent', value);
}

/** The stored color; a hashed hue is stored only for a game that has none. */
function storedAccent(game: Game): string {
  const stored = recallAccent(game.name);
  if (stored) return stored;
  const hashed = hashHue(game.id);
  rememberAccent(game.name, hashed);
  return hashed;
}

async function refineAccent(game: Game, coverArt: string): Promise<void> {
  try {
    const accent = await dominantAccent(coverArt);
    covers.set(game.id, accent);
    rememberAccent(game.name, accent);
    // Only apply if this game is still the current selection.
    if (currentGameId === game.id) apply(accent);
  } catch {
    covers.set(game.id, null);
  }
}

export function setAccentFromGame(game: Game | undefined): void {
  if (!game) return;
  currentGameId = game.id;

  const read = covers.get(game.id);
  // Something to show at once, so the UI is never un-themed...
  apply(read ?? storedAccent(game));
  // ...then the cover's own color, if we can read it.
  if (read === undefined && game.cover_art_path) void refineAccent(game, game.cover_art_path);
}
