<!-- The Cockpit layout: Sage as a glowing core, the covers on a reel at its left, readouts at its right. -->
<script lang="ts">
  import { tick } from 'svelte';
  import {
    getError,
    getFilteredGames,
    getIsLoading,
    getSearchQuery,
    getSelectedGameId,
    launchGame,
    scanGames,
    setSearchQuery,
    setSelectedGameId,
  } from '../stores/games.svelte';
  import { getAllHotkeys, getGameView, getPlayShare } from '../stores/game-view.svelte';
  import { formatPlayTime } from '../utils/format';
  import { countUp, decode } from '../utils/motion';
  import BlankLibrary from './BlankLibrary.svelte';
  import GameArt from './GameArt.svelte';
  import LaunchButton from './LaunchButton.svelte';
  import LaunchProblem from './LaunchProblem.svelte';
  import LogsButton from './LogsButton.svelte';
  import SageOrb from './SageOrb.svelte';

  let { onOpenSettings }: { onOpenSettings: () => void } = $props();

  // Covers further from the front than this are not in the page. The last one
  // is there but not seen, so that it fades in when the reel turns.
  const REACH = 3;
  // One notch of a wheel arrives as many events.
  const WHEEL_REST_MS = 130;
  const RING = 142;
  const RING_LENGTH = 2 * Math.PI * RING;

  let view = $derived(getGameView());
  // Of their own: the view is new on every change of status, and the title
  // must not scramble, nor the time count, because a game was launched.
  let name = $derived(view?.game.name ?? '');
  let minutes = $derived(view?.minutes ?? 0);
  let play = $derived(getPlayShare());
  let games = $derived(getFilteredGames());
  // -1 while the search hides the selected game; it stays selected.
  let at = $derived(games.findIndex((g) => g.id === getSelectedGameId()));
  let front = $derived(Math.max(0, at));
  let first = $derived(Math.max(0, front - REACH));
  let shown = $derived(games.slice(first, front + REACH + 1));
  let error = $derived(getError());
  let reel = $state<HTMLElement>();
  let turned = -WHEEL_REST_MS;

  /** Where a cover sits that is `d` steps from the front one. */
  function place(d: number): string {
    const y = d * 112 + Math.sign(d) * 34;
    const tilt = Math.max(-2, Math.min(2, d)) * -20;
    return `translateY(calc(-50% + ${y}px)) scale(${d === 0 ? 1 : 0.62}) rotateX(${tilt}deg)`;
  }

  /** Turns the reel; the focus goes along, or it would be lost with a cover that leaves the page. */
  async function turn(by: number, takeFocus: boolean): Promise<void> {
    const next = games[at === -1 ? 0 : at + by];
    if (!next) return;
    const follow = takeFocus || reel?.contains(document.activeElement) === true;
    setSelectedGameId(next.id);
    if (!follow) return;
    await tick();
    reel?.querySelector<HTMLElement>(':scope [aria-current]')?.focus();
  }

  function onWheel(e: WheelEvent): void {
    const now = performance.now();
    if (now - turned < WHEEL_REST_MS || Math.abs(e.deltaY) < 4) return;
    turned = now;
    void turn(Math.sign(e.deltaY), false);
  }

  /** Whether the arrow keys belong to something else: an open dialog, or a field with the focus. */
  function keysTaken(target: EventTarget | null): boolean {
    return (
      document.querySelector('[role="dialog"]') !== null ||
      (target instanceof Element &&
        target.closest('input, select, textarea, [role="radiogroup"]') !== null)
    );
  }

  function onKeydown(e: KeyboardEvent): void {
    const by = { ArrowUp: -1, ArrowDown: 1 }[e.key];
    if (by === undefined || keysTaken(e.target)) return;
    e.preventDefault();
    void turn(by, true);
  }
</script>

<svelte:window onkeydown={onKeydown} />

{#if view}
  <div class="deck">
    <div class="library" onwheel={onWheel}>
      <input
        aria-label="Search games"
        oninput={(e) => {
          setSearchQuery(e.currentTarget.value);
        }}
        placeholder="Search library"
        type="text"
        value={getSearchQuery()}
      />
      <div bind:this={reel} class="reel">
        {#each shown as game, i (game.id)}
          {const d = $derived(first + i - front)}
          {const steps = $derived(Math.abs(d))}
          <button
            style="transform: {place(d)}; opacity: {steps < REACH
              ? 1 - steps * 0.36
              : 0}; z-index: {10 - steps};"
            class:chosen={first + i === at}
            aria-current={first + i === at ? 'true' : undefined}
            aria-label={game.name}
            inert={steps === REACH}
            onclick={() => {
              setSelectedGameId(game.id);
            }}
            ondblclick={() => {
              void launchGame(game.id);
            }}
            title={game.name}
            type="button"
          >
            <GameArt {game} />
          </button>
        {:else}
          <p class="none">No games match “{getSearchQuery()}”.</p>
        {/each}
      </div>
      {#if error}
        <p class="failed" role="alert">Scan failed. {error}</p>
      {/if}
      <div class="count">
        <span>{at + 1} of {games.length}</span>
        <button disabled={getIsLoading()} onclick={() => scanGames()} type="button">
          {getIsLoading() ? 'Scanning…' : 'Rescan'}
        </button>
      </div>
    </div>

    <div class="core {view.status}">
      <div class="reactor">
        <svg aria-hidden="true" viewBox="-190 -190 380 380">
          <circle class="ticks ambient" r="172" />
          <g class="arcs ambient">
            <path d="M-118 -118A167 167 0 0 1 60 -156" />
            <path d="M118 118A167 167 0 0 1 -60 156" />
          </g>
          <circle class="rail" r={RING} />
          <!-- A little time still shows as a sliver; none leaves the ring empty. -->
          {#if play.share > 0}
            <circle
              style="stroke-dasharray: {RING_LENGTH * Math.max(play.share, 0.004)} {RING_LENGTH};"
              class="share"
              r={RING}
              transform="rotate(-90)"
            />
          {/if}
          <path class="sweep ambient" d="M0 0L0 -128A128 128 0 0 1 90 -90Z" />
        </svg>
        <SageOrb mood={view.mood} size={118} />
      </div>
      <p style="color: {view.tone};" class="state">{view.statusLabel}</p>
      <h1
        class:huge={name.length > 28}
        class:long={name.length > 18}
        aria-label={name}
        title={name}
      >
        <span {@attach decode(name)}></span>
      </h1>
      <div class="actions"><LaunchButton /><LogsButton /></div>
      <LaunchProblem />
    </div>

    <div class="readouts">
      {#key view.game.id}
        <section>
          <h2>Play time</h2>
          <p class="time" {@attach countUp(minutes, (n) => formatPlayTime(n, true))}></p>
          <p class="note">{play.note}</p>
        </section>
        <section>
          <dl>
            <div>
              <dt>Last played</dt>
              <dd>{view.lastPlayed}</dd>
            </div>
            <div>
              <dt>Source</dt>
              <dd title={view.source}>{view.source}</dd>
            </div>
            {#if view.game.exe_name}
              <div>
                <dt>Program</dt>
                <dd title={view.game.exe_name}>{view.game.exe_name}</dd>
              </div>
            {/if}
          </dl>
        </section>
        <section>
          <dl>
            <div>
              <dt>AI provider</dt>
              <dd class="change">
                <button onclick={onOpenSettings} title="Change in Settings" type="button">
                  {view.provider}
                </button>
              </dd>
            </div>
            <div>
              <dt>Model</dt>
              <dd title={view.model}>{view.model}</dd>
            </div>
          </dl>
          {#if view.ai === 'missing' && view.status === 'idle'}
            <p class="note">{view.line}</p>
          {/if}
        </section>
        <section>
          <h2>In the game, Ctrl + Shift +</h2>
          <ul>
            {#each getAllHotkeys() as { key, label, taken } (key)}
              <li class:taken><kbd class="keycap" class:accent={!taken}>{key}</kbd>{label}</li>
            {/each}
          </ul>
        </section>
      {/key}
    </div>
  </div>
{:else}
  <BlankLibrary />
{/if}

<style>
  .deck {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: grid;
    grid-template-columns: 220px minmax(0, 1fr) 292px;
    grid-template-rows: minmax(0, 1fr);
    gap: 12px;
    padding: 0 28px 6px;
  }

  /* The library */
  .library {
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  input {
    flex-shrink: 0;
    height: 38px;
    padding: 0 12px;
    font-size: 14px;
    background: color-mix(in oklab, var(--color-ink-2) 86%, transparent);
    border-bottom: 2px solid color-mix(in oklab, var(--accent) 55%, transparent);
  }
  input::placeholder {
    color: var(--color-t-lo);
  }
  /* Clipped, not hidden: a hidden overflow would still scroll to a cover that
     takes the focus. */
  .reel {
    position: relative;
    flex: 1;
    min-height: 0;
    perspective: 900px;
    overflow: clip;
    mask-image: linear-gradient(transparent, #000 16%, #000 84%, transparent);
  }
  .reel button {
    position: absolute;
    left: 30px;
    top: 50%;
    width: 150px;
    height: 225px;
    border-radius: 6px;
    font-size: 62px;
    cursor: pointer;
    transition:
      transform 0.55s var(--ease-land),
      opacity 0.4s ease;
  }
  /* Outside the chosen cover's own frame, which has the same color. */
  .reel button:focus-visible {
    outline-offset: 6px;
  }
  .reel button > :global(*) {
    border-radius: 6px;
    filter: brightness(0.7);
    transition: filter 0.3s ease;
  }
  .reel button.chosen > :global(*) {
    filter: none;
    box-shadow:
      0 0 0 3px var(--accent),
      0 0 44px -6px var(--accent);
  }
  .none {
    padding-top: 64px;
    font-size: 14px;
    line-height: 1.4;
    color: var(--color-t-mid);
    overflow-wrap: anywhere;
  }
  .failed {
    flex-shrink: 0;
    max-height: 96px;
    overflow-y: auto;
    margin-bottom: 8px;
    padding: 8px 10px;
    font-size: 13.5px;
    line-height: 1.4;
    overflow-wrap: anywhere;
    background: color-mix(in oklab, var(--color-err) 24%, var(--color-ink-1));
  }
  .count {
    flex-shrink: 0;
    display: flex;
    justify-content: space-between;
    font-size: 14px;
    color: var(--color-t-mid);
  }
  .count button {
    font-weight: 600;
    cursor: pointer;
  }
  .count button:hover:enabled {
    color: var(--color-t-hi);
  }
  .count button:disabled {
    cursor: default;
  }

  /* The core gives way first in a short window; below its least size the
     column scrolls. "safe" keeps the top reachable then. */
  .core,
  .readouts {
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    justify-content: safe center;
    overflow: hidden auto;
    scrollbar-width: none;
  }
  .core {
    align-items: center;
    padding-bottom: 4px;
    text-align: center;
  }
  .core > :global(*) {
    flex-shrink: 0;
  }
  .core > .reactor {
    position: relative;
    flex: 0 1 380px;
    min-height: 170px;
    aspect-ratio: 1;
    display: grid;
    place-items: center;
  }
  svg {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    fill: none;
    stroke-width: 11;
  }
  .ticks {
    stroke: color-mix(in oklab, var(--accent) 62%, transparent);
    stroke-width: 9;
    stroke-dasharray: 1.6 9.2;
    animation: turn 90s linear infinite;
  }
  .arcs {
    stroke: var(--accent);
    stroke-width: 2.5;
    animation: turn 24s linear infinite reverse;
  }
  .rail {
    stroke: color-mix(in oklab, var(--accent) 20%, transparent);
  }
  .share {
    stroke: var(--accent);
    transition: stroke-dasharray 1.1s var(--ease-land);
  }
  .sweep {
    fill: color-mix(in oklab, var(--accent) 24%, transparent);
    opacity: 0;
    transition: opacity 0.4s ease;
  }
  .launching .sweep {
    opacity: 1;
    animation: turn 1.5s linear infinite;
  }
  .launching .ticks {
    animation-duration: 12s;
  }
  .launching .arcs {
    animation-duration: 3s;
  }
  @keyframes turn {
    to {
      transform: rotate(360deg);
    }
  }
  .state {
    margin-top: 4px;
    font-size: 15px;
    font-weight: 600;
  }
  /* The padding keeps the tails of the second line out of the clamp's cut. */
  h1 {
    max-width: 100%;
    margin-bottom: -3px;
    padding-bottom: 3px;
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    font-size: clamp(32px, 6.4vh, 56px);
    font-weight: 800;
    font-stretch: 80%;
    line-height: 1.05;
    text-wrap: balance;
    overflow-wrap: anywhere;
  }
  h1.long {
    font-size: clamp(28px, 5.4vh, 46px);
  }
  h1.huge {
    font-size: clamp(22px, 3.9vh, 34px);
  }
  .actions {
    display: flex;
    gap: 10px;
    margin-top: 12px;
  }
  .actions > :global(.launch) {
    border-radius: 0;
    clip-path: polygon(
      16px 0,
      100% 0,
      100% calc(100% - 16px),
      calc(100% - 16px) 100%,
      0 100%,
      0 16px
    );
  }
  /* The cut would take the focus ring with it. */
  .actions > :global(.launch:focus-visible) {
    clip-path: none;
  }

  /* The readouts */
  .readouts {
    gap: 9px;
  }
  section {
    position: relative;
    flex-shrink: 0;
    padding: 9px 16px;
    background: color-mix(in oklab, var(--color-ink-1) 84%, transparent);
    clip-path: polygon(
      0 0,
      calc(100% - 14px) 0,
      100% 14px,
      100% 100%,
      14px 100%,
      0 calc(100% - 14px)
    );
    animation: plug-in 0.55s var(--ease-land) backwards;
  }
  section::before {
    content: '';
    position: absolute;
    inset: 0 auto auto 0;
    width: 56px;
    height: 2px;
    background: var(--accent);
  }
  section:nth-child(2) {
    animation-delay: 70ms;
  }
  section:nth-child(3) {
    animation-delay: 140ms;
  }
  section:nth-child(4) {
    animation-delay: 210ms;
  }
  @keyframes plug-in {
    from {
      opacity: 0;
      transform: translateX(48px);
    }
  }
  h2 {
    font: 600 14px var(--font-body);
    color: var(--color-t-mid);
  }
  .time {
    font: 700 34px/1.1 var(--font-display);
    font-variant-numeric: tabular-nums;
    color: var(--color-accent-text);
  }
  .note {
    font-size: 13.5px;
    color: var(--color-t-mid);
  }
  dl > div {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    height: 28px;
    font-size: 14px;
    white-space: nowrap;
  }
  dt {
    flex-shrink: 0;
    color: var(--color-t-mid);
  }
  dd {
    min-width: 0;
    overflow: hidden;
    font-weight: 600;
    text-overflow: ellipsis;
  }
  /* Not cut, or the link's focus ring would be. */
  .change {
    overflow: visible;
  }
  .change button {
    text-decoration: underline;
    text-underline-offset: 3px;
    cursor: pointer;
  }
  li {
    display: flex;
    align-items: center;
    gap: 12px;
    height: 32px;
    font-size: 14px;
  }
  li.taken {
    color: var(--color-t-lo);
  }

  @media (max-width: 1000px) {
    .deck {
      grid-template-columns: 180px minmax(0, 1fr) 262px;
      gap: 8px;
      padding-inline: 18px;
    }
    .reel button {
      left: 15px;
    }
  }
  @media (max-height: 650px) {
    /* Clear of the orb's glow, which on a bright picture leaves the word too little contrast. */
    .state {
      margin-top: 6px;
    }
    .actions {
      margin-top: 4px;
    }
    section {
      padding-block: 5px;
    }
    .time {
      font-size: 26px;
    }
    dl > div {
      height: 25px;
    }
    li {
      height: 29px;
    }
  }
</style>
