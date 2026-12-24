<!-- Starts the selected game. Only a running game disables it: one still launching may never start. -->
<script lang="ts">
  import { getGameView } from '../stores/game-view.svelte';
  import { launchGame } from '../stores/games.svelte';

  let view = $derived(getGameView());
</script>

{#if view}
  <button
    class="launch ambient"
    class:launching={view.status === 'launching'}
    disabled={view.launchBlocked}
    onclick={() => {
      void launchGame(view.game.id);
    }}
    type="button"
  >
    {#if view.launchBlocked}
      <span class="running"></span>
    {:else}
      <svg aria-hidden="true" fill="currentColor" height="19" viewBox="0 0 24 24" width="19">
        <path d="M7 4.5v15a1 1 0 0 0 1.5.86l12.5-7.5a1 1 0 0 0 0-1.72L8.5 3.64A1 1 0 0 0 7 4.5z" />
      </svg>
    {/if}
    {view.launchLabel}
  </button>
{/if}

<style>
  .launch {
    position: relative;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 11px;
    min-width: 178px;
    height: 54px;
    padding: 0 26px 0 22px;
    border-radius: 12px;
    font: 700 19px var(--font-display);
    color: var(--color-on-accent);
    background: var(--accent);
    box-shadow: 0 10px 34px -12px var(--accent);
    overflow: hidden;
    cursor: pointer;
    transition:
      transform 0.3s var(--ease-land),
      box-shadow 0.3s ease;
  }
  .launch:hover:enabled {
    transform: translateY(-2px);
    box-shadow: 0 16px 44px -8px var(--accent);
  }
  .launch:active:enabled {
    transform: scale(0.97);
    transition-duration: 0.08s;
  }
  .launch:disabled {
    color: var(--color-t-hi);
    background: color-mix(in oklab, var(--accent) 26%, var(--color-ink-2));
    box-shadow: none;
    cursor: default;
  }
  .running {
    width: 11px;
    height: 11px;
    border-radius: 50%;
    background: var(--color-ok);
  }
  /* The band of light: once per hover, again and again while the game starts. */
  .launch::before {
    content: '';
    position: absolute;
    inset: 0;
    background: linear-gradient(
      105deg,
      transparent 32%,
      rgba(255, 255, 255, 0.55) 50%,
      transparent 68%
    );
    transform: translateX(-110%);
  }
  .launch:hover:enabled::before {
    transform: translateX(110%);
    transition: transform 0.7s ease;
  }
  .launch.launching::before {
    animation: band 1.1s linear infinite;
  }
  @keyframes band {
    to {
      transform: translateX(110%);
    }
  }
</style>
