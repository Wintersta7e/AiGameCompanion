<!-- The Refined layout: the library at the left, the selected game at the right. -->
<script lang="ts">
  import {
    getError,
    getFilteredGames,
    getGameStatus,
    getGames,
    getIsLoading,
    getSearchQuery,
    getSelectedGameId,
    launchGame,
    scanGames,
    setSearchQuery,
    setSelectedGameId,
  } from '../stores/games.svelte';
  import { getGameView, HOTKEYS } from '../stores/game-view.svelte';
  import { formatPlayTime, formatSource } from '../utils/format';
  import { countUp } from '../utils/motion';
  import BlankLibrary from './BlankLibrary.svelte';
  import GameArt from './GameArt.svelte';
  import LaunchButton from './LaunchButton.svelte';
  import LaunchProblem from './LaunchProblem.svelte';
  import LogsButton from './LogsButton.svelte';
  import SageOrb from './SageOrb.svelte';

  let { onOpenSettings }: { onOpenSettings: () => void } = $props();

  const ROW_HEIGHT = 72;
  // Rows rise in one after the other; past this many the wait would show.
  const MAX_STAGGER = 14;

  let view = $derived(getGameView());
  let minutes = $derived(view?.minutes ?? 0);
  let total = $derived(getGames().length);
  let games = $derived(getFilteredGames());
  // -1 while the search hides the selected game; it stays selected.
  let at = $derived(games.findIndex((g) => g.id === getSelectedGameId()));
  let error = $derived(getError());
  let list = $state<HTMLElement>();

  function move(e: KeyboardEvent): void {
    const step = { ArrowUp: -1, ArrowDown: 1 }[e.key];
    if (step === undefined) return;
    e.preventDefault();
    const next = at === -1 ? 0 : at + step;
    const game = games[next];
    if (!game) return;
    setSelectedGameId(game.id);
    list?.querySelectorAll('button')[next]?.focus();
  }
</script>

<div class="cols">
  <aside>
    <div class="top">
      <h2>Library</h2>
      <span>{total} {total === 1 ? 'game' : 'games'}</span>
    </div>
    <input
      aria-label="Search games"
      oninput={(e) => {
        setSearchQuery(e.currentTarget.value);
      }}
      placeholder="Search"
      type="text"
      value={getSearchQuery()}
    />
    <!-- Without a game the page says it, large. -->
    {#if error && total > 0}
      <p class="failed" role="alert">Scan failed. {error}</p>
    {/if}
    <div bind:this={list} class="list">
      {#if at !== -1}
        <span style="transform: translateY({at * ROW_HEIGHT}px);" class="glide"></span>
      {/if}
      {#each games as game, i (game.id)}
        {const running = $derived(getGameStatus(game.id) === 'linked')}
        <button
          style="animation-delay: {Math.min(i, MAX_STAGGER) * 35}ms;"
          class="row"
          class:chosen={i === at}
          aria-current={i === at ? 'true' : undefined}
          onclick={() => {
            setSelectedGameId(game.id);
          }}
          ondblclick={() => {
            void launchGame(game.id);
          }}
          onkeydown={move}
          type="button"
        >
          <span class="cover"><GameArt {game} /></span>
          <span class="text">
            <span class="name" title={game.name}>{game.name}</span>
            <span class="sub" class:running>
              {running
                ? 'Running'
                : `${formatSource(game.source)}, ${formatPlayTime(game.play_time_minutes)}`}
            </span>
          </span>
        </button>
      {:else}
        {#if total > 0}
          <p class="none">No games match “{getSearchQuery()}”.</p>
        {:else if getIsLoading()}
          <div class="ambient" aria-hidden="true">
            {#each [0, 1, 2, 3, 4] as i (i)}
              <span style="animation-delay: {i * 120}ms;" class="waiting"></span>
            {/each}
          </div>
        {/if}
      {/each}
    </div>
    {#if total > 0}
      <button class="scan" disabled={getIsLoading()} onclick={() => scanGames()} type="button">
        {getIsLoading() ? 'Scanning…' : 'Rescan library'}
      </button>
    {/if}
  </aside>

  {#if view}
    <div class="page">
      <div class="hero">
        <span style="--tone: {view.tone};" class="pill">{view.statusLabel}</span>
        {#key view.game.id}
          <h1
            class:huge={view.game.name.length > 44}
            class:long={view.game.name.length > 22}
            title={view.game.name}
          >
            {view.game.name}
          </h1>
        {/key}
        <div class="actions"><LaunchButton /><LogsButton /></div>
        <LaunchProblem />
      </div>

      <div class="link">
        <div class="node">
          <SageOrb mood={view.mood} size={46} />
          <div class="text">
            <strong>Sage</strong>
            <span class="sub">
              {#if view.providerDot}
                <span style="background: {view.providerDot};" class="dot"></span>
              {/if}
              {view.ai === 'missing' ? 'No AI yet' : view.provider}
            </span>
          </div>
        </div>
        <div class="beam ambient {view.status}">
          <i></i><i></i><i></i>
          <span class="label" title={view.beam}>{view.beam}</span>
        </div>
        <div class="node">
          <span class="cover"><GameArt game={view.game} /></span>
          <div class="text">
            <strong title={view.game.name}>{view.game.name}</strong>
            {#if view.game.exe_name}
              <span class="sub" title={view.game.exe_name}>
                <span class="cut">{view.game.exe_name}</span>
              </span>
            {/if}
          </div>
        </div>
      </div>

      <div class="info">
        <section>
          <h2>Game</h2>
          <dl>
            <div>
              <dt>Play time</dt>
              <dd class="time" {@attach countUp(minutes, (n) => formatPlayTime(n, true))}></dd>
            </div>
            <div>
              <dt>Last played</dt>
              <dd>{view.lastPlayed}</dd>
            </div>
            <div>
              <dt>Source</dt>
              <dd><span class="cut" title={view.source}>{view.source}</span></dd>
            </div>
            {#if view.game.exe_name}
              <div>
                <dt>Program</dt>
                <dd><span class="cut" title={view.game.exe_name}>{view.game.exe_name}</span></dd>
              </div>
            {/if}
          </dl>
        </section>
        <section>
          <h2>
            Companion
            <button onclick={onOpenSettings} title="Open Settings" type="button">
              {view.ai === 'missing' ? 'Set up an AI' : 'Change'}
            </button>
          </h2>
          <dl>
            <div>
              <dt>AI provider</dt>
              <dd>
                {#if view.providerDot}
                  <span style="background: {view.providerDot};" class="dot"></span>
                {/if}
                {view.provider}
              </dd>
            </div>
            <div>
              <dt>Model</dt>
              <dd><span class="cut" title={view.model}>{view.model}</span></dd>
            </div>
            {#each HOTKEYS as { key, label } (key)}
              <div>
                <dt>{label}</dt>
                <dd>
                  <kbd class="keycap">Ctrl</kbd>
                  <kbd class="keycap">Shift</kbd>
                  <kbd class="keycap accent">{key}</kbd>
                </dd>
              </div>
            {/each}
          </dl>
        </section>
      </div>
    </div>
  {:else}
    <BlankLibrary />
  {/if}
</div>

<style>
  .cols {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: grid;
    grid-template-columns: 286px minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr);
  }

  /* The library */
  aside {
    min-height: 0;
    display: flex;
    flex-direction: column;
    padding: 4px 14px 10px 18px;
  }
  .top {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    padding: 0 10px 10px;
    font-size: 13.5px;
    color: var(--color-t-lo);
  }
  .top h2 {
    font-size: 19px;
    font-weight: 700;
    color: var(--color-t-hi);
  }
  input {
    flex-shrink: 0;
    height: 40px;
    margin: 0 4px 10px;
    padding: 0 14px;
    border-radius: 10px;
    font-size: 14.5px;
    background: color-mix(in oklab, var(--color-ink-3) 78%, transparent);
  }
  input::placeholder {
    color: var(--color-t-lo);
  }
  .failed,
  .none {
    margin: 0 4px 10px;
    font-size: 14px;
    line-height: 1.4;
    overflow-wrap: anywhere;
  }
  .failed {
    flex-shrink: 0;
    max-height: 96px;
    overflow-y: auto;
    padding: 8px 12px;
    border-radius: 10px;
    background: color-mix(in oklab, var(--color-err) 24%, var(--color-ink-1));
  }
  .none {
    padding: 14px 10px;
    color: var(--color-t-mid);
  }
  .list {
    position: relative;
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    scrollbar-width: none;
  }
  .glide {
    position: absolute;
    inset: 0 0 auto;
    height: 72px;
    border-radius: 13px;
    background: linear-gradient(
      90deg,
      color-mix(in oklab, var(--accent) 38%, var(--color-ink-2)),
      color-mix(in oklab, var(--accent) 12%, var(--color-ink-2))
    );
    transition: transform 0.45s var(--ease-land);
  }
  .row {
    position: relative;
    display: flex;
    align-items: center;
    gap: 13px;
    width: 100%;
    height: 72px;
    padding: 0 10px;
    border-radius: 13px;
    text-align: left;
    cursor: pointer;
    animation: rise-in 0.5s var(--ease-land) backwards;
  }
  .row:focus-visible {
    outline-offset: -2px;
  }
  .cover {
    flex-shrink: 0;
    display: block;
    overflow: hidden;
  }
  .row .cover {
    width: 40px;
    height: 58px;
    border-radius: 6px;
    font-size: 19px;
    transition: transform 0.4s var(--ease-land);
  }
  .row:hover .cover {
    transform: scale(1.06);
  }
  .row.chosen .cover {
    transform: scale(1.1) rotate(-2deg);
  }
  .text {
    min-width: 0;
  }
  .name,
  strong {
    display: block;
    overflow: hidden;
    font-size: 15px;
    font-weight: 600;
    line-height: 1.25;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .name {
    color: var(--color-t-mid);
    transition: color 0.2s ease;
  }
  .row.chosen .name,
  .row:hover .name {
    color: var(--color-t-hi);
  }
  .row .sub {
    display: block;
    margin-top: 2px;
    font-size: 13px;
    font-weight: 500;
    color: var(--color-t-lo);
  }
  .row.chosen .sub {
    color: var(--color-t-mid);
  }
  .row .sub.running {
    color: var(--color-ok);
  }
  .waiting {
    display: block;
    height: 60px;
    margin: 6px 4px;
    border-radius: 13px;
    background: var(--color-ink-2);
    animation: wait 1.4s linear infinite alternate;
  }
  @keyframes wait {
    from {
      opacity: 0.35;
    }
  }
  .scan {
    flex-shrink: 0;
    height: 40px;
    margin-top: 8px;
    border-radius: 10px;
    font-size: 14px;
    font-weight: 600;
    color: var(--color-t-mid);
    cursor: pointer;
  }
  .scan:hover:enabled {
    color: var(--color-t-hi);
    background: rgba(255, 255, 255, 0.1);
  }
  .scan:disabled {
    cursor: default;
  }

  /* The game */
  .page {
    container: page / size;
    min-width: 0;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    padding: 0 28px 12px 18px;
  }
  /* The auto margin puts the content at the bottom and, unlike aligning it
     there, leaves its top reachable when it is taller than the window. */
  .hero {
    flex-shrink: 0;
    margin-top: auto;
    padding: 8px 0 20px;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
  }
  .pill {
    padding: 4px 12px;
    border-radius: 99px;
    font-size: 13.5px;
    font-weight: 600;
    color: var(--tone);
    background: color-mix(in oklab, var(--tone) 20%, var(--color-ink-0));
  }
  h1 {
    max-width: 100%;
    margin: 10px 0 18px;
    font-size: clamp(40px, 8vh, 72px);
    font-weight: 800;
    font-stretch: 80%;
    line-height: 1;
    letter-spacing: -0.012em;
    overflow-wrap: anywhere;
    animation: arrive 0.6s var(--ease-land);
  }
  h1.long {
    font-size: clamp(32px, 6vh, 54px);
  }
  /* The padding keeps the shadow, which carries the text over a bright
     picture, out of the clamp's cut. */
  h1.huge {
    max-width: 640px;
    margin-inline: -16px;
    padding: 0 16px 2px;
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    font-size: clamp(26px, 4.8vh, 42px);
    text-shadow:
      0 0 5px var(--color-ink-0),
      0 0 14px var(--color-ink-0),
      0 0 34px var(--color-ink-0);
  }
  @keyframes arrive {
    from {
      opacity: 0;
      transform: translateX(-26px);
    }
  }
  .actions {
    display: flex;
    gap: 10px;
  }

  .link {
    flex-shrink: 0;
    display: grid;
    grid-template-columns: auto minmax(80px, 1fr) auto;
    align-items: center;
    gap: 22px;
    padding: 14px 20px;
    border-radius: 16px 16px 0 0;
    background: color-mix(in oklab, var(--color-ink-2) 88%, transparent);
  }
  .node {
    display: flex;
    align-items: center;
    gap: 15px;
    min-width: 0;
    max-width: 210px;
  }
  .node .cover {
    width: 46px;
    height: 46px;
    border-radius: 11px;
    font-size: 21px;
  }
  .node .sub {
    display: flex;
    align-items: center;
    gap: 7px;
    font-size: 13.5px;
    color: var(--color-t-mid);
    white-space: nowrap;
  }
  .dot {
    flex-shrink: 0;
    width: 8px;
    height: 8px;
    border-radius: 50%;
  }
  .cut {
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .beam {
    container-type: inline-size;
    position: relative;
    height: 46px;
    display: grid;
    place-items: center;
  }
  .beam::before {
    content: '';
    position: absolute;
    inset: calc(50% - 1px) 0 auto;
    height: 2px;
    background: color-mix(in oklab, var(--accent) 34%, transparent);
  }
  .beam i {
    position: absolute;
    left: 0;
    top: calc(50% - 2px);
    width: 46px;
    height: 5px;
    border-radius: 3px;
    background: linear-gradient(90deg, transparent, var(--accent));
    opacity: 0;
  }
  .beam.linked i {
    animation: pulse 1.8s linear infinite;
  }
  .beam.launching i {
    animation: pulse 0.9s linear infinite;
  }
  .beam.linked i:nth-child(2) {
    animation-delay: 0.6s;
  }
  .beam.linked i:nth-child(3) {
    animation-delay: 1.2s;
  }
  .beam.launching i:nth-child(2) {
    animation-delay: 0.3s;
  }
  .beam.launching i:nth-child(3) {
    animation-delay: 0.6s;
  }
  @keyframes pulse {
    0% {
      opacity: 0;
      transform: translateX(0);
    }
    12%,
    85% {
      opacity: 1;
    }
    100% {
      opacity: 0;
      transform: translateX(calc(100cqw - 46px));
    }
  }
  .label {
    position: relative;
    max-width: 100%;
    padding: 5px 13px;
    border-radius: 99px;
    overflow: hidden;
    font-size: 13.5px;
    font-weight: 600;
    white-space: nowrap;
    text-overflow: ellipsis;
    background: var(--color-ink-3);
  }

  .info {
    flex-shrink: 0;
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 2px;
    margin-top: 2px;
  }
  section {
    padding: 14px 20px 10px;
    background: color-mix(in oklab, var(--color-ink-2) 88%, transparent);
  }
  section:first-child {
    border-radius: 0 0 0 16px;
  }
  section:last-child {
    border-radius: 0 0 16px 0;
  }
  section h2 {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    margin-bottom: 4px;
    font-size: 16px;
    font-weight: 700;
  }
  section h2 button {
    font: 600 13.5px var(--font-body);
    color: var(--color-accent-text);
    cursor: pointer;
  }
  section h2 button:hover {
    text-decoration: underline;
  }
  dl > div {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 14px;
    height: 36px;
  }
  dt,
  dd {
    font-size: 14.5px;
    white-space: nowrap;
  }
  dt {
    flex-shrink: 0;
    color: var(--color-t-mid);
  }
  dd {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    font-weight: 600;
  }
  dd.time {
    font: 700 21px var(--font-display);
    font-variant-numeric: tabular-nums;
    color: var(--color-accent-text);
  }

  /* A short window, or one with a banner: tighter rows before anything scrolls. */
  @container page (max-height: 520px) {
    .hero {
      padding: 0 0 14px;
    }
    h1 {
      margin-block: 6px 12px;
    }
    .link {
      padding-block: 10px;
    }
    dl > div {
      height: 31px;
    }
  }
  @media (max-width: 1000px) {
    h1.huge {
      max-width: 480px;
    }
    section {
      padding-inline: 14px;
    }
    dt,
    dd {
      font-size: 13.5px;
    }
    dd {
      gap: 4px;
    }
  }
</style>
