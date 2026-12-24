<script lang="ts">
  import { openLogs } from '../stores/games.svelte';
</script>

<button onclick={openLogs} title="Open launcher.log" type="button">Logs</button>

<style>
  button {
    height: 54px;
    padding: 0 20px;
    border-radius: 12px;
    font-size: 15px;
    font-weight: 600;
    color: var(--color-t-hi);
    background: color-mix(in oklab, var(--color-ink-3) 88%, transparent);
    cursor: pointer;
    transition: background 0.2s ease;
  }
  button:hover {
    background: rgba(255, 255, 255, 0.18);
  }
</style>
