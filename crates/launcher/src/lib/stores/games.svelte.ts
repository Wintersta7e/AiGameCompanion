import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { SvelteSet } from 'svelte/reactivity';

export interface Game {
  id: string;
  name: string;
  /** 'steam', 'epic', 'gog' or 'manual', or a source a newer version stored. */
  source: string;
  source_id: string | null;
  exe_name: string;
  exe_path: string | null;
  install_dir: string | null;
  cover_art_path: string | null;
  last_played: string | null;
  play_time_minutes: number;
}

let games = $state<Game[]>([]);
let selectedGameId = $state<string | null>(null);
let searchQuery = $state<string>('');
let isLoading = $state<boolean>(true);
let error = $state<string | null>(null);
// Why the log did not open; shown with the game it was asked from.
let logsError = $state<string | null>(null);

export function getGames(): Game[] {
  return games;
}

export function getSelectedGameId(): string | null {
  return selectedGameId;
}

export function getSearchQuery(): string {
  return searchQuery;
}

export function getIsLoading(): boolean {
  return isLoading;
}

export function getError(): string | null {
  return error;
}

export function setSelectedGameId(id: string | null): void {
  if (id !== selectedGameId) logsError = null;
  selectedGameId = id;
}

/** Takes a new library; a selected game that is no longer in it gives way to the first. */
function showLibrary(library: Game[]): void {
  games = library;
  if (library.every((g) => g.id !== selectedGameId)) setSelectedGameId(library[0]?.id ?? null);
}

export function setSearchQuery(query: string): void {
  searchQuery = query;
}

export async function loadGames(): Promise<void> {
  isLoading = true;
  error = null;
  try {
    showLibrary(await invoke<Game[]>('get_games'));
  } catch (err) {
    console.error('Failed to load games:', err);
    error = String(err);
  } finally {
    isLoading = false;
  }
}

export async function scanGames(): Promise<void> {
  isLoading = true;
  error = null;
  try {
    showLibrary(await invoke<Game[]>('scan_games'));
  } catch (err) {
    console.error('Failed to scan games:', err);
    error = String(err);
  } finally {
    isLoading = false;
  }
}

export function getFilteredGames(): Game[] {
  return games.filter(
    (g) => !searchQuery || g.name.toLowerCase().includes(searchQuery.toLowerCase()),
  );
}

export function getSelectedGame(): Game | undefined {
  return games.find((g) => g.id === selectedGameId);
}

let gameStatuses = $state<Record<string, string>>({});
// Launch failures are per game and must not touch `error`, which the sidebar
// reads as "the scan failed" and renders instead of the whole list.
let launchErrors = $state<Record<string, string>>({});
// Launched games of which no program was seen in time. Not a status: the end of
// that launch, told right after, makes the game ready for another one.
let neverAppeared = $state<Record<string, boolean>>({});

void listen<string>('game-linked', (event) => {
  const gameId = event.payload;
  gameStatuses = { ...gameStatuses, [gameId]: 'linked' };
  neverAppeared = { ...neverAppeared, [gameId]: false };
});

void listen<string>('game-never-appeared', (event) => {
  neverAppeared = { ...neverAppeared, [event.payload]: true };
});

// Refetch in the background: no isLoading flip and no `error` write, so a
// refresh never replaces the list the user is looking at with a spinner or a
// "Scan failed" panel.
async function refreshGames(): Promise<void> {
  try {
    showLibrary(await invoke<Game[]>('get_games'));
  } catch (err) {
    console.error('Failed to refresh games:', err);
  }
}

// Reset status when the watched game process exits (or was never found), and
// pick up the play time / last played the backend just recorded.
void listen<string>('game-finished', (event) => {
  const gameId = event.payload;
  gameStatuses = { ...gameStatuses, [gameId]: 'idle' };
  void refreshGames();
});

export function getGameStatus(id: string): string {
  return gameStatuses[id] ?? 'idle';
}

export function getLaunchError(id: string): string | null {
  return launchErrors[id] ?? null;
}

/** Whether the last launch of `id` ended without the game being seen. */
export function hasNeverAppeared(id: string): boolean {
  return neverAppeared[id] === true;
}

/** Whether Launch is refused for `id`: the game is running. A game still
 *  `launching` may never start (a cancelled pre-launch dialog, a stub exe), so
 *  it can be launched again; the backend replaces that launch. */
export function launchBlocked(id: string): boolean {
  return gameStatuses[id] === 'linked';
}

// Games whose `launch_game` call has not returned: a double click must not
// start the game twice.
const launchesInFlight = new SvelteSet<string>();

export async function launchGame(gameId: string): Promise<void> {
  if (launchBlocked(gameId) || launchesInFlight.has(gameId)) {
    return;
  }
  // Optimistic 'launching'; the game-linked / game-finished events drive the
  // rest. Do not overwrite with the invoke result -- an event may already have
  // updated the status while we awaited.
  gameStatuses = { ...gameStatuses, [gameId]: 'launching' };
  launchErrors = { ...launchErrors, [gameId]: '' };
  neverAppeared = { ...neverAppeared, [gameId]: false };
  // It would hide why this launch failed: one box shows either.
  logsError = null;
  launchesInFlight.add(gameId);
  try {
    await invoke<string>('launch_game', { gameId });
  } catch (err) {
    console.error('Failed to launch game:', err);
    gameStatuses = { ...gameStatuses, [gameId]: 'error' };
    launchErrors = { ...launchErrors, [gameId]: String(err) };
  } finally {
    launchesInFlight.delete(gameId);
  }
}

export function getLogsError(): string | null {
  return logsError;
}

/** Opens launcher.log. */
export async function openLogs(): Promise<void> {
  const askedFrom = selectedGameId;
  logsError = null;
  try {
    await invoke('open_game_logs');
  } catch (err) {
    if (selectedGameId === askedFrom) logsError = String(err);
  }
}
