<!-- The Cinematic layout: the game's art fills the window, the library is a shelf of covers below. -->
<script lang="ts">
  import { getFailedHotkeys, getGameView } from '../stores/game-view.svelte';
  import { formatPlayTime } from '../utils/format';
  import { countUp } from '../utils/motion';
  import BlankLibrary from './BlankLibrary.svelte';
  import GameList from './GameList.svelte';
  import LaunchButton from './LaunchButton.svelte';
  import LaunchProblem from './LaunchProblem.svelte';
  import LogsButton from './LogsButton.svelte';
  import SageOrb from './SageOrb.svelte';

  let { onOpenSettings }: { onOpenSettings: () => void } = $props();

  let view = $derived(getGameView());
  let minutes = $derived(view?.minutes ?? 0);
  // The shelf, opened into a grid over the page.
  let browsing = $state(false);
</script>

{#if view}
  {#if browsing}
    <div class="veil"></div>
  {/if}
  <div class="area">
    <div class="stage" class:covered={browsing} inert={browsing}>
      <div class="row">
        <div class="game">
          {#key view.game.id}
            <h1
              class:huge={view.game.name.length > 40}
              class:long={view.game.name.length > 18}
              title={view.game.name}
            >
              {view.game.name}
            </h1>
          {/key}
          <div class="sage">
            <SageOrb mood={view.mood} size={42} />
            <div class="says">
              <strong>{view.line}</strong>
              {#if view.ai === 'missing'}
                <button onclick={onOpenSettings} title="Open Settings" type="button">
                  {view.engine}
                </button>
              {:else}
                <span class="cut" title={view.engine}>{view.engine}</span>
              {/if}
            </div>
          </div>
          <div class="actions"><LaunchButton /><LogsButton /></div>
          <LaunchProblem />
        </div>
        {#key view.game.id}
          <dl>
            <div class="first">
              <dt>Play time</dt>
              <dd {@attach countUp(minutes, (n) => formatPlayTime(n, true))}></dd>
            </div>
            <div>
              <dt>Last played</dt>
              <dd>{view.lastPlayed}</dd>
            </div>
            <div>
              <dt>Status</dt>
              <dd style="color: {view.tone};">{view.statusLabel}</dd>
            </div>
            <div>
              <dt>Source</dt>
              <dd class="cut" title={view.source}>{view.source}</dd>
            </div>
            {#if view.game.exe_name}
              <div>
                <dt>Program</dt>
                <dd class="cut" title={view.game.exe_name}>{view.game.exe_name}</dd>
              </div>
            {/if}
            <div>
              <dt>AI provider</dt>
              <dd>
                <button onclick={onOpenSettings} title="Open Settings" type="button">
                  {view.provider}
                </button>
              </dd>
            </div>
            <div>
              <dt>Model</dt>
              <dd class="cut" title={view.model}>{view.model}</dd>
            </div>
          </dl>
        {/key}
      </div>
    </div>
    <GameList bind:open={browsing} />
  </div>
  <!-- The status bar needs this place to say which hotkey is taken. -->
  {#if getFailedHotkeys()?.length === 0}
    <p class="hotkeys">
      In the game, <kbd class="keycap">Ctrl</kbd><kbd class="keycap">Shift</kbd> and
      <kbd class="keycap accent">G</kbd> opens Sage, <kbd class="keycap accent">T</kbd> translates
    </p>
  {/if}
{:else}
  <BlankLibrary />
{/if}

<style>
  .area {
    container: cinematic / size;
    position: relative;
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  /* Behind the title bar, a banner and the status bar, which stay in use. */
  .veil {
    position: fixed;
    z-index: -1;
    inset: 0;
    background: color-mix(in oklab, var(--color-ink-0) 92%, transparent);
    animation: veil 0.4s ease;
  }
  @keyframes veil {
    from {
      opacity: 0;
    }
  }

  /* Reversed, a stage too low for its content starts at the end of it, where
     the buttons and their error are, and its top can still be scrolled to. It
     reaches under the shelf so that its edge does not cut the button's glow. */
  .stage {
    flex: 1;
    min-height: 0;
    margin-bottom: -28px;
    padding: 0 28px 40px;
    overflow: hidden auto;
    scrollbar-width: thin;
    display: flex;
    flex-direction: column-reverse;
  }
  .stage.covered {
    opacity: 0;
  }
  .row {
    flex-shrink: 0;
    display: flex;
    align-items: flex-end;
    justify-content: space-between;
    gap: 28px;
  }
  .game {
    flex: 1;
    min-width: 0;
  }
  /* The font is far taller than the line: cut off, or the stage would scroll
     for the empty part. The padding leaves room for accents and descenders. */
  h1 {
    margin-block: -0.1em;
    padding-block: 0.1em;
    overflow: hidden;
    font-size: clamp(42px, 9vh, 80px);
    font-weight: 800;
    font-stretch: 80%;
    line-height: 0.98;
    letter-spacing: -0.012em;
    text-wrap: balance;
    overflow-wrap: anywhere;
    animation: arrive 0.7s var(--ease-land);
  }
  h1.long {
    font-size: clamp(34px, 7.4vh, 62px);
  }
  h1.huge {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    font-size: clamp(27px, 5vh, 46px);
    line-height: 1.04;
  }
  @keyframes arrive {
    from {
      opacity: 0;
      transform: translateX(-26px);
    }
  }
  .sage {
    display: flex;
    align-items: center;
    gap: 15px;
    margin: 16px 0 18px;
  }
  .says {
    min-width: 0;
    font-size: 14px;
    line-height: 24px;
    color: var(--color-t-mid);
  }
  .says strong {
    display: block;
    font-size: 16px;
    font-weight: 700;
    color: var(--color-t-hi);
  }
  .cut {
    display: block;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .says button,
  dd button {
    font-weight: 600;
    color: var(--color-t-hi);
    text-decoration: underline;
    text-underline-offset: 3px;
    cursor: pointer;
  }
  .actions {
    display: flex;
    gap: 10px;
  }

  dl {
    flex-shrink: 0;
    min-width: 316px;
    max-width: 336px;
    padding: 8px 18px;
    border-radius: 16px;
    background: color-mix(in oklab, var(--color-ink-1) 86%, transparent);
    animation: slide 0.6s var(--ease-land);
  }
  @keyframes slide {
    from {
      opacity: 0;
      transform: translateX(34px);
    }
  }
  dl div {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 14px;
    height: 29px;
    font-size: 14px;
    white-space: nowrap;
  }
  dt {
    flex-shrink: 0;
    color: var(--color-t-mid);
  }
  dd {
    min-width: 0;
    font-weight: 600;
  }
  dl .first {
    height: 44px;
  }
  .first dd {
    font: 700 26px var(--font-display);
    font-variant-numeric: tabular-nums;
    color: var(--color-accent-text);
  }

  /* The smallest window: room for the reason a launch failed. */
  @container cinematic (max-height: 520px) {
    .sage {
      margin: 10px 0 14px;
    }
  }
  @container cinematic (max-height: 560px) {
    /* A long path wraps to three lines: everything over it moves up closer, or
       the title would be pushed out at the top. */
    .game:has(> :global([role='alert'])) {
      h1 {
        font-size: 46px;
      }
      h1.long {
        font-size: 40px;
      }
      h1.huge {
        font-size: 26px;
      }
      .sage {
        margin: 2px 0 7px;
      }
      .says {
        line-height: 20px;
      }
      .actions > :global(button) {
        height: 44px;
      }
      > :global([role='alert']) {
        margin-top: 6px;
        padding-block: 6px;
        font-size: 13.5px;
        line-height: 1.3;
      }
    }
  }
  @container cinematic (max-height: 480px) {
    .stage {
      padding-bottom: 36px;
    }
    .sage {
      margin: 8px 0 12px;
    }
    dl {
      padding-block: 6px;
    }
    dl div {
      height: 26px;
    }
    dl .first {
      height: 38px;
    }
  }
  /* Below the least size, on a small screen: a banner and a long reason leave the title one line. */
  @container cinematic (max-height: 420px) {
    .game:has(> :global([role='alert'])) {
      h1.huge {
        -webkit-line-clamp: 1;
        line-clamp: 1;
      }
      .sage {
        margin: 0 0 5px;
      }
      .actions > :global(button) {
        height: 40px;
      }
      > :global([role='alert']) {
        margin-top: 5px;
        padding-block: 4px;
      }
    }
    dl {
      padding-block: 4px;
    }
    dl div {
      height: 23px;
    }
    dl .first {
      height: 32px;
    }
  }

  /* In the middle of the status bar, below this layout. */
  .hotkeys {
    position: fixed;
    left: 50%;
    bottom: 4px;
    transform: translateX(-50%);
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 13.5px;
    color: var(--color-t-mid);
    white-space: nowrap;
    pointer-events: none;
  }
  .hotkeys .keycap {
    min-width: 23px;
    height: 23px;
    font-size: 12.5px;
  }
</style>
