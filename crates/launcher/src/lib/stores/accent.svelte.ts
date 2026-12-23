/**
 * Live accent store. Sets the document root's `--accent` from the selected
 * game's cover art, which every component reads. Results are cached per game
 * id; the hashed-hue fallback is applied instantly so there's never an
 * un-themed flash.
 */
import type { Game } from './games.svelte';
import { dominantAccent, hashHue } from '../utils/accent';

// eslint-disable-next-line svelte/prefer-svelte-reactivity -- a plain memo, never read in a template or $derived
const cache = new Map<string, string>();
// Latest game we were asked to theme for; guards async cover-art extraction
// against a stale result landing after the user has switched games.
let currentGameId: string | null = null;

function apply(value: string): void {
  document.documentElement.style.setProperty('--accent', value);
}

async function refineAccent(gameId: string, coverArt: string): Promise<void> {
  try {
    const accent = await dominantAccent(coverArt);
    cache.set(gameId, accent);
    // Only apply if this game is still the current selection.
    if (currentGameId === gameId) apply(accent);
  } catch {
    cache.set(gameId, hashHue(gameId));
  }
}

export function setAccentFromGame(game: Game | undefined): void {
  if (!game) return;
  currentGameId = game.id;

  const cached = cache.get(game.id);
  if (cached) {
    apply(cached);
    return;
  }

  // Instant fallback so the UI is never un-themed…
  apply(hashHue(game.id));

  // …then refine from the cover art if we can read it.
  if (game.cover_art_path) void refineAccent(game.id, game.cover_art_path);
  else cache.set(game.id, hashHue(game.id));
}
