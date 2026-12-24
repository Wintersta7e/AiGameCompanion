<!--
  The Cinematic library: a shelf of covers that opens into a grid over the
  page. Arrow keys move the choice, Enter or a double click starts the game.
-->
<script lang="ts">
  import { untrack } from 'svelte';
  import { prefersReducedMotion } from 'svelte/motion';
  import {
    getError,
    getFilteredGames,
    getGames,
    getIsLoading,
    getSearchQuery,
    getSelectedGameId,
    launchGame,
    scanGames,
    setSearchQuery,
    setSelectedGameId,
  } from '../stores/games.svelte';
  import GameListItem from './GameListItem.svelte';

  /** `open` is the grid; the layout around it then puts its page out of reach. */
  let { open = $bindable(false) }: { open: boolean } = $props();

  let total = $derived(getGames().length);
  let games = $derived(getFilteredGames());
  let selectedId = $derived(getSelectedGameId());
  // -1 while the search hides the selected game; it stays selected.
  let at = $derived(games.findIndex((g) => g.id === selectedId));
  let scanning = $derived(getIsLoading());
  let error = $derived(getError());
  let track = $state<HTMLElement>();

  const tiles = () => [...(track?.querySelectorAll<HTMLElement>('button') ?? [])];
  const tileOf = (id: string | null) => tiles().find((tile) => tile.dataset['game'] === id);

  /** Scrolls a cover to the middle; `scrollIntoView` would move the whole page along. */
  function center(tile: HTMLElement | undefined, behavior: ScrollBehavior): void {
    if (!tile || !track) return;
    track.scrollTo({
      left: tile.offsetLeft - (track.clientWidth - tile.offsetWidth) / 2,
      top: tile.offsetTop - (track.clientHeight - tile.offsetHeight) / 2,
      behavior,
    });
  }

  // The chosen cover is in view whenever the shelf or the grid appears. A click
  // scrolls nothing: the second click of a double click would hit a neighbor.
  $effect(() => {
    if (open || track) {
      untrack(() => {
        center(tileOf(selectedId), 'auto');
      });
    }
  });

  /** How many covers the grid shows side by side. */
  function columns(): number {
    const all = tiles();
    return all.filter((tile) => tile.offsetTop === all[0]?.offsetTop).length;
  }

  function choose(e: KeyboardEvent): void {
    const row = open ? columns() : 0;
    const step = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -row, ArrowDown: row }[e.key];
    if (step === undefined || step === 0) return;
    e.preventDefault();
    const game = games[at === -1 ? 0 : at + step];
    if (!game) return;
    setSelectedGameId(game.id);
    const tile = tileOf(game.id);
    tile?.focus({ preventScroll: true });
    center(tile, prefersReducedMotion.current ? 'auto' : 'smooth');
  }

  function onKeydown(e: KeyboardEvent): void {
    // Enter on another cover, reached with Tab, is a click: it chooses that one.
    const onChosen = (e.currentTarget as HTMLElement).dataset['game'] === selectedId;
    if (!onChosen || e.key !== 'Enter') {
      choose(e);
      return;
    }
    e.preventDefault();
    if (!e.repeat) void launchGame(selectedId);
  }

  // A plain mouse wheel moves the shelf sideways; the grid scrolls by itself.
  function onWheel(e: WheelEvent): void {
    if (open || !track || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
    track.scrollLeft += e.deltaY;
  }

  // On the way down to the target: Settings also closes on Escape, and a look
  // afterwards would find it gone and close the grid with the same key.
  function onWindowKeydown(e: KeyboardEvent): void {
    if (e.key === 'Escape' && !document.querySelector('[role="dialog"]')) open = false;
  }
</script>

<svelte:window onkeydowncapture={onWindowKeydown} />

<section class="library" class:open aria-label="Library">
  <div class="head">
    <h2>Library</h2>
    {#if error}
      <p class="failed" role="alert" title={error}>Scan failed. {error}</p>
    {/if}
    <label class="search">
      <svg
        aria-hidden="true"
        fill="none"
        height="16"
        stroke="currentColor"
        stroke-linecap="round"
        stroke-width="2.2"
        viewBox="0 0 24 24"
        width="16"
      >
        <circle cx="11" cy="11" r="7" /><path d="M21 21l-4.5-4.5" />
      </svg>
      <input
        aria-label="Search games"
        oninput={(e) => {
          setSearchQuery(e.currentTarget.value);
        }}
        placeholder="Search {total} {total === 1 ? 'game' : 'games'}"
        type="text"
        value={getSearchQuery()}
      />
    </label>
    <button class="tool" disabled={scanning} onclick={() => scanGames()} type="button">
      <svg
        class="ambient"
        class:turning={scanning}
        aria-hidden="true"
        fill="none"
        height="16"
        stroke="currentColor"
        stroke-linecap="round"
        stroke-linejoin="round"
        stroke-width="2"
        viewBox="0 0 24 24"
        width="16"
      >
        <path d="M21 12a9 9 0 1 1-3-6.7L21 8" /><path d="M21 3v5h-5" />
      </svg>
      {scanning ? 'Scanning…' : 'Rescan'}
    </button>
    <button class="tool" aria-expanded={open} onclick={() => (open = !open)} type="button">
      <svg
        class="chevron"
        aria-hidden="true"
        fill="none"
        height="16"
        stroke="currentColor"
        stroke-linecap="round"
        stroke-linejoin="round"
        stroke-width="2"
        viewBox="0 0 24 24"
        width="16"
      >
        <path d="M6 15l6-6 6 6" />
      </svg>
      {open ? 'Close' : 'Show all'}
    </button>
  </div>

  <div bind:this={track} class="track" onwheel={onWheel}>
    {#if at !== -1 && !open}
      <span style="--at: {at};" class="frame"></span>
    {/if}
    {#each games as game, index (game.id)}
      <GameListItem chosen={index === at} {game} {index} onkeydown={onKeydown} />
    {:else}
      <p class="none">No games match “{getSearchQuery()}”.</p>
    {/each}
  </div>
</section>

<style>
  .library {
    --tile: clamp(88px, 15.4vh, 132px);
    position: relative;
    flex-shrink: 0;
    height: calc(var(--tile) * 1.5 + 122px);
    display: flex;
    flex-direction: column;
  }
  /* A banner in a small window takes its room from the shelf, not from the details. */
  @container cinematic (max-height: 480px) {
    .library {
      --tile: 62px;
    }
  }
  .library.open {
    --tile: 136px;
    --ring: 0 0 0 3px var(--accent), 0 6px 34px -4px var(--accent);
    position: absolute;
    inset: 0;
    height: auto;
    animation: unfold 0.5s var(--ease-land);
  }
  @keyframes unfold {
    from {
      opacity: 0;
      transform: translateY(60px);
    }
  }

  .head {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    height: 52px;
    padding: 0 28px;
  }
  h2 {
    margin-right: auto;
    font-size: 18px;
    font-weight: 700;
  }
  /* Two lines at most: a third would push the covers out of the window. */
  .failed {
    min-width: 0;
    margin: 0 8px 0 10px;
    padding: 2px 12px;
    border-radius: 10px;
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    font-size: 13.5px;
    line-height: 1.35;
    overflow-wrap: anywhere;
    background: color-mix(in oklab, var(--color-err) 24%, var(--color-ink-1));
  }
  .search {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 9px;
    width: 220px;
    height: 38px;
    padding: 0 12px;
    border-radius: 10px;
    color: var(--color-t-lo);
    background: color-mix(in oklab, var(--color-ink-2) 86%, transparent);
    transition:
      width 0.4s var(--ease-land),
      box-shadow 0.2s ease;
  }
  .search:focus-within {
    box-shadow: 0 0 0 2px var(--accent);
  }
  /* Not beside a failed scan: its reason needs the room more. */
  @media (prefers-reduced-motion: no-preference) {
    h2 + .search:focus-within {
      width: 280px;
    }
  }
  .search svg {
    flex-shrink: 0;
  }
  input {
    width: 100%;
    font-size: 14px;
    color: var(--color-t-hi);
    outline: none;
  }
  input::placeholder {
    color: var(--color-t-lo);
  }
  .tool {
    flex-shrink: 0;
    display: inline-flex;
    align-items: center;
    gap: 8px;
    height: 38px;
    padding: 0 12px;
    border-radius: 10px;
    font-size: 14px;
    font-weight: 600;
    color: var(--color-t-mid);
    cursor: pointer;
    transition:
      background 0.2s ease,
      color 0.2s ease;
  }
  .tool:hover:enabled {
    color: var(--color-t-hi);
    background: rgba(255, 255, 255, 0.1);
  }
  .tool:disabled {
    cursor: default;
  }
  .chevron {
    transition: transform 0.4s var(--ease-land);
  }
  .open .chevron {
    transform: rotate(180deg);
  }
  .turning {
    animation: turn 1s linear infinite;
  }
  @keyframes turn {
    to {
      transform: rotate(360deg);
    }
  }

  .track {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    align-items: flex-start;
    gap: 14px;
    padding: 8px 28px 6px;
    overflow: auto hidden;
    scrollbar-width: none;
  }
  .open .track {
    flex-wrap: wrap;
    align-content: flex-start;
    gap: 24px 18px;
    padding-block: 12px 18px;
    overflow: hidden auto;
    scrollbar-width: thin;
  }
  .frame {
    position: absolute;
    z-index: 1;
    left: 28px;
    top: 8px;
    width: var(--tile);
    height: calc(var(--tile) * 1.5);
    border-radius: 8px;
    pointer-events: none;
    box-shadow:
      0 0 0 3px var(--accent),
      0 6px 34px -4px color-mix(in oklab, var(--accent) 65%, transparent);
    transform: translateX(calc(var(--at) * (var(--tile) + 14px)));
    transition: transform 0.45s var(--ease-land);
  }
  .none {
    padding-top: 10px;
    font-size: 15px;
    color: var(--color-t-mid);
    overflow-wrap: anywhere;
  }
</style>
