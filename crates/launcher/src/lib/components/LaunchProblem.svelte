<!-- Why the launch failed, came to nothing, or the log did not open, under the buttons that caused it. -->
<script lang="ts">
  import { getGameView } from '../stores/game-view.svelte';

  let problem = $derived(getGameView()?.problem);
</script>

{#if problem}
  <p role="alert">{problem}</p>
{/if}

<style>
  p {
    max-width: min(460px, 100%);
    margin-top: 12px;
    padding: 9px 14px;
    border-radius: 10px;
    font-size: 14px;
    line-height: 1.4;
    text-align: left;
    overflow-wrap: anywhere;
    background: color-mix(in oklab, var(--color-err) 24%, var(--color-ink-1));
    animation: rise-in 0.4s var(--ease-land);
  }
</style>
