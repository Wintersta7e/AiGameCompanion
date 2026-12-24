/**
 * The selected game and Sage as every layout shows them: one set of words,
 * colors and numbers, so that no layout tells a state differently.
 */
import { invoke } from '@tauri-apps/api/core';
import { formatLastPlayed, formatSource } from '../utils/format';
import {
  getModelName,
  getProvider,
  getProviderMeta,
  getProviderState,
  type ProviderMeta,
  type ProviderState,
} from './companion.svelte';
import {
  getGames,
  getGameStatus,
  getLaunchError,
  getLogsError,
  getSelectedGame,
  hasNeverAppeared,
  launchBlocked,
  type Game,
} from './games.svelte';

const ELLIPSIS = '\u{2026}';

/** The hotkeys a layout lists; each is pressed with Ctrl+Shift. */
export const HOTKEYS = [
  { key: 'G', label: 'Open Sage' },
  { key: 'T', label: 'Translate the screen' },
] as const;

// Hotkeys that failed to register; null until the backend has answered.
let failedHotkeys = $state<string[] | null>(null);

export function getFailedHotkeys(): string[] | null {
  return failedHotkeys;
}

/** Asks which hotkeys failed to register. The status bar does, for the whole page. */
export async function loadFailedHotkeys(): Promise<void> {
  try {
    failedHotkeys = await invoke<string[]>('hotkey_status');
  } catch (err) {
    console.error('Failed to read the hotkey status:', err);
  }
}

/** Whether Ctrl+Shift+G is known to open Sage; only then may the page say so. */
export function sageHotkeyWorks(): boolean {
  return failedHotkeys?.includes('Ctrl+Shift+G') === false;
}

interface StatusWords {
  /** The status in a word or two, and its color. */
  label: string;
  tone: string;
  /** What Sage is doing; null where that depends on the AI provider. */
  line: string | null;
  launch: string;
  mood: 'idle' | 'busy' | 'live';
}

const READY: StatusWords = {
  label: 'Ready',
  tone: 'var(--color-accent-text)',
  line: null,
  launch: 'Launch',
  mood: 'idle',
};
const STATUSES: Partial<Record<string, StatusWords>> = {
  launching: {
    label: `Launching${ELLIPSIS}`,
    tone: 'var(--color-warn)',
    line: 'Waiting for the game',
    // Launch stays usable: the game may never start.
    launch: 'Launch again',
    mood: 'busy',
  },
  linked: {
    label: 'Linked and active',
    tone: 'var(--color-ok)',
    line: 'Sage is in the game with you',
    launch: 'Running',
    mood: 'live',
  },
  error: {
    label: 'Did not start',
    tone: 'var(--color-err)',
    line: 'The game did not start',
    launch: 'Launch',
    mood: 'idle',
  },
};

// Only a game started through Epic is watched for this.
const NEVER_APPEARED =
  'Epic did not start the game within ten minutes, or it runs from another folder. ' +
  'No play time was counted. Try to start it in the Epic launcher.';

interface AiWords {
  /** The provider, and the model it answers with. */
  provider: string;
  model: string;
  /** Both in one line, or what to do while there is neither. */
  engine: string;
  /** What Sage says while no game is starting or running. */
  line: string;
}

function aiWords(state: ProviderState, { label }: ProviderMeta, model: string): AiWords {
  switch (state) {
    case 'ready':
      return { provider: label, model, engine: `${label}, ${model}`, line: 'Sage is ready' };
    case 'checking':
      return {
        provider: `${label}, checking${ELLIPSIS}`,
        model: `Checking${ELLIPSIS}`,
        engine: `${label}, checking${ELLIPSIS}`,
        line: 'Sage is looking for its AI',
      };
    case 'missing':
      return {
        provider: 'Not set up',
        model: 'None yet',
        engine: 'Set up an AI',
        line: 'Sage has no AI yet',
      };
  }
}

interface GameView {
  game: Game;
  status: string;
  statusLabel: string;
  tone: string;
  mood: StatusWords['mood'];
  launchLabel: string;
  launchBlocked: boolean;
  /** Why the launch failed, came to nothing, or the log did not open, if one did. */
  problem: string;
  /** What Sage is doing now. */
  line: string;
  /** The same for the beam: while the game can be launched, how to open Sage. */
  beam: string;
  ai: ProviderState;
  provider: string;
  /** The provider's color; null when there is none to show. */
  providerDot: string | null;
  model: string;
  /** Provider and model in one line; what to do while the AI is missing. */
  engine: string;
  minutes: number;
  lastPlayed: string;
  source: string;
}

function launchProblem(id: string): string {
  return hasNeverAppeared(id) ? NEVER_APPEARED : (getLaunchError(id) ?? '');
}

function read(): GameView | null {
  const game = getSelectedGame();
  if (!game) return null;
  const status = getGameStatus(game.id);
  const words = STATUSES[status] ?? READY;
  const ai = getProviderState(getProvider());
  const meta = getProviderMeta();
  const { provider, model, engine, line } = aiWords(ai, meta, getModelName(getProvider()));
  const invites = words.line === null && ai !== 'missing' && sageHotkeyWorks();
  return {
    game,
    status,
    statusLabel: words.label,
    tone: words.tone,
    mood: words.mood,
    launchLabel: words.launch,
    launchBlocked: launchBlocked(game.id),
    problem: getLogsError() ?? launchProblem(game.id),
    line: words.line ?? line,
    beam: invites ? 'Ctrl+Shift+G opens Sage' : (words.line ?? line),
    ai,
    provider,
    providerDot: ai === 'missing' ? null : meta.dot,
    model,
    engine,
    minutes: game.play_time_minutes,
    lastPlayed: formatLastPlayed(game.last_played),
    source: formatSource(game.source),
  };
}

const view = $derived.by(read);

/** The selected game's view; null only while the library is empty. */
export function getGameView(): GameView | null {
  return view;
}

/** Every hotkey, for a layout with room for all three; a taken one says so. */
export function getAllHotkeys(): { key: string; label: string; taken: boolean }[] {
  const [open, translate] = HOTKEYS;
  return [open, { key: 'A', label: 'Ask about the screen' }, translate].map(({ key, label }) => {
    const taken = failedHotkeys?.includes(`Ctrl+Shift+${key}`) === true;
    return { key, label: taken ? `${label} (taken)` : label, taken };
  });
}

interface PlayShare {
  /** The selected game's part of all play time, 0 to 1. */
  share: number;
  /** The same in words, with its rank. */
  note: string;
}

function readShare(): PlayShare {
  if (!view) return { share: 0, note: '' };
  const { game, minutes, status } = view;
  if (minutes === 0) {
    // The library learns of a first session when it ends; the status knows now.
    const started = game.last_played !== null || status === 'linked';
    return { share: 0, note: started ? '0% of your library' : 'Not started yet' };
  }
  const all = getGames().map((g) => g.play_time_minutes);
  const share = minutes / all.reduce((sum, n) => sum + n, 0);
  const percent = share < 0.01 ? 'Under 1%' : `${Math.round(share * 100)}%`;
  const rank = all.filter((n) => n > minutes).length + 1;
  return { share, note: `${percent} of your library, number ${rank}` };
}

const playShare = $derived.by(readShare);

/** How much of the library's play time the selected game has. */
export function getPlayShare(): PlayShare {
  return playShare;
}
