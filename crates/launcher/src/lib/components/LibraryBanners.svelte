<!-- Problems of the library file, above any layout. App.svelte asks for them. -->
<script lang="ts">
  interface Props {
    /** The library could not be read: nothing is saved in this run. */
    error: string | null;
    /** Part of it was repaired, or a save failed. */
    notice: string | null;
    onDismiss: () => void;
  }

  let { error, notice, onDismiss }: Props = $props();
</script>

{#if error}
  <div style="--tone: var(--color-err);" role="alert">
    <p>
      Your game library could not be read, so nothing will be saved this session. Restart the
      launcher to try again.<small>{error}</small>
    </p>
  </div>
{/if}
{#if notice}
  <div style="--tone: var(--color-warn);" role="status">
    <p>{notice}</p>
    <button onclick={onDismiss} type="button">Dismiss</button>
  </div>
{/if}

<style>
  div {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 16px;
    margin: 0 28px 8px;
    padding: 9px 16px;
    border-radius: 12px;
    font-size: 14px;
    line-height: 1.4;
    background: color-mix(in oklab, var(--tone) 20%, var(--color-ink-1));
  }
  p {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  small {
    display: block;
    font: 12.5px var(--font-mono);
    color: var(--color-t-mid);
  }
  button {
    height: 32px;
    padding: 0 12px;
    border-radius: 8px;
    font-size: 14px;
    font-weight: 600;
    cursor: pointer;
  }
  button:hover {
    background: rgba(255, 255, 255, 0.12);
  }
</style>
