export function formatPlayTime(minutes: number, verbose = false): string {
  if (minutes === 0) return '0h';
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  const mins = minutes % 60;
  return !verbose || mins === 0 ? `${hours}h` : `${hours}h ${mins}m`;
}

export function formatLastPlayed(dateStr: string | null): string {
  if (!dateStr) return 'Never';
  try {
    const date = new Date(dateStr);
    if (Number.isNaN(date.getTime())) return 'Unknown';
    const now = new Date();
    const diffMs = now.getTime() - date.getTime();
    // A clock set back (or a time written elsewhere) puts it ahead: no "ago" fits, so show the date.
    if (diffMs < 0) return date.toLocaleDateString();
    const diffMins = Math.floor(diffMs / 60000);
    if (diffMins < 1) return 'Just now';
    if (diffMins < 60) return `${diffMins} minute${diffMins === 1 ? '' : 's'} ago`;
    const diffHours = Math.floor(diffMins / 60);
    if (diffHours < 24) return `${diffHours} hour${diffHours === 1 ? '' : 's'} ago`;
    const diffDays = Math.floor(diffHours / 24);
    if (diffDays < 30) return `${diffDays} day${diffDays === 1 ? '' : 's'} ago`;
    const diffMonths = Math.floor(diffDays / 30);
    return `${diffMonths} month${diffMonths === 1 ? '' : 's'} ago`;
  } catch {
    return 'Unknown';
  }
}

/** Where a game came from; a source this version does not know shows capitalized. */
export function formatSource(source: string): string {
  if (source === 'gog') return 'GOG';
  if (source === 'manual') return 'Added by you';
  return source.charAt(0).toUpperCase() + source.slice(1);
}

/** A game's initial: the first Unicode letter or number of its name, uppercased; "" when it has none. */
export function formatInitial(name: string): string {
  return /[\p{L}\p{N}]/u.exec(name)?.[0].toUpperCase() ?? '';
}

/** The hotkey status line, from the labels `hotkey_status` reports as failed. */
export function formatHotkeyStatus(failed: string[]): string {
  return failed.length === 0
    ? 'Hotkeys ready'
    : `${failed.join(', ')} unavailable — another app may be using it`;
}
