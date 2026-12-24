<!-- The page while there is no game to show: a first scan, a failed one, or an empty library. -->
<script lang="ts">
  import { sageHotkeyWorks } from '../stores/game-view.svelte';
  import { getError, getIsLoading, scanGames } from '../stores/games.svelte';
  import SageOrb from './SageOrb.svelte';

  let scanning = $derived(getIsLoading());
  let error = $derived(getError());
</script>

{#snippet scan(label: string)}
  <button onclick={() => scanGames()} type="button">{label}</button>
{/snippet}

<div class="blank">
  <div class="middle">
    <SageOrb mood={scanning ? 'busy' : 'idle'} size={104} />
    {#if scanning}
      <div role="status">
        <h1>Looking for your games</h1>
        <p>Sage looks for games from Steam and Epic.</p>
      </div>
    {:else if error}
      <div role="alert">
        <h1>The scan did not work</h1>
        <p>{error}</p>
      </div>
      {@render scan('Try again')}
    {:else}
      <div role="status">
        <h1>No games found yet</h1>
        <p>
          Sage finds your installed Steam and Epic games. Any other game can be linked while it
          runs: open Sage over it{sageHotkeyWorks() ? ' with Ctrl+Shift+G' : ''}.
        </p>
      </div>
      {@render scan('Scan for games')}
    {/if}
  </div>
</div>

<style>
  .blank {
    flex: 1;
    min-width: 0;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    padding: 0 28px 24px;
  }
  /* Auto margins center it and, unlike centering, leave the top reachable when
     a long reason makes it taller than the window. */
  .middle {
    margin: auto;
    padding-top: 24px;
    display: flex;
    flex-direction: column;
    align-items: center;
    text-align: center;
    animation: rise-in 0.6s var(--ease-land);
  }
  h1 {
    margin: 34px 0 8px;
    font-size: 34px;
    font-weight: 750;
    font-stretch: 84%;
    line-height: 1.1;
  }
  p {
    max-width: 440px;
    margin: 0 auto;
    font-size: 15.5px;
    line-height: 1.5;
    color: var(--color-t-mid);
    overflow-wrap: anywhere;
  }
  button {
    height: 50px;
    margin-top: 22px;
    padding: 0 26px;
    border-radius: 12px;
    font: 700 17px var(--font-display);
    color: var(--color-on-accent);
    background: var(--accent);
    cursor: pointer;
    transition: transform 0.3s var(--ease-land);
  }
  button:hover {
    transform: translateY(-2px);
  }
</style>
