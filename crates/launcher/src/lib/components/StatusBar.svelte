<script lang="ts">
  import { onMount } from 'svelte';
  import { getVersion } from '@tauri-apps/api/app';
  import { getFailedHotkeys, loadFailedHotkeys } from '../stores/game-view.svelte';
  import { formatHotkeyStatus } from '../utils/format';

  interface Props {
    gameCount: number;
  }

  let { gameCount }: Props = $props();

  let version = $state('…');
  // Hotkeys that failed to register; null until the backend has answered.
  let failedHotkeys = $derived(getFailedHotkeys());
  let hotkeysFailed = $derived((failedHotkeys?.length ?? 0) > 0);

  onMount(async () => {
    try {
      version = await getVersion();
    } catch {
      version = '2.0.0';
    }
  });
  onMount(loadFailedHotkeys);
</script>

<footer
  class="relative h-[32px] flex items-center justify-between px-[28px] shrink-0 text-[12.5px] text-t-lo"
>
  <div class="flex items-center gap-[18px]">
    {#if failedHotkeys}
      <span class="flex items-center gap-2" class:text-err={hotkeysFailed}>
        <span
          style="background: {hotkeysFailed ? 'var(--color-err)' : 'var(--color-ok)'};"
          class="w-[7px] h-[7px] rounded-full"
        ></span>
        {formatHotkeyStatus(failedHotkeys)}
      </span>
    {/if}
    <span>{gameCount} {gameCount === 1 ? 'game' : 'games'}</span>
  </div>
  <span>Sage v{version}</span>
</footer>
