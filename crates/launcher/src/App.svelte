<script lang="ts">
  import { onMount } from 'svelte';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import TopBar from './lib/components/TopBar.svelte';
  import StatusBar from './lib/components/StatusBar.svelte';
  import LayoutCinematic from './lib/components/LayoutCinematic.svelte';
  import LayoutCockpit from './lib/components/LayoutCockpit.svelte';
  import LayoutRefined from './lib/components/LayoutRefined.svelte';
  import Background from './lib/components/Background.svelte';
  import SettingsModal from './lib/components/SettingsModal.svelte';
  import LibraryBanners from './lib/components/LibraryBanners.svelte';
  import Overlay from './lib/components/Overlay.svelte';
  import { setAccentFromGame } from './lib/stores/accent.svelte';
  import { scanGames, getGames, getSelectedGame, loadGames } from './lib/stores/games.svelte';
  import { followProviderChanges, loadProvider } from './lib/stores/companion.svelte';
  import { getLayout } from './lib/stores/layout.svelte';
  import type { LauncherSettings } from './lib/settings';

  // The overlay companion loads the same SPA in a second window; branch on label.
  const isOverlay = getCurrentWindow().label === 'overlay';

  // Set when the library file could not be read: the launcher then runs
  // read-only for the whole session.
  let stateError = $state<string | null>(null);
  // Set when part or all of the library file could not be read but a copy of
  // it was kept; says where. The backend hands it out once per run. Also set
  // when a later save failed after its retries (play time, a scan, a launch),
  // as nothing else would tell the user.
  let stateNotice = $state<string | null>(null);

  onMount(async () => {
    if (isOverlay) return;
    void listen<string>('state-save-failed', (event) => {
      stateNotice = event.payload;
    });
    followProviderChanges();
    void loadProvider();
    // Ask before scanning: a scan in read-only mode would replace the stored
    // library in memory with a list that has no playtime and cannot be saved.
    try {
      const health = await invoke<{ read_only: string | null; notice: string | null }>(
        'state_health',
      );
      stateError = health.read_only;
      stateNotice = health.notice;
    } catch {
      // No answer: the library may be read-only, so it is only shown.
      void loadGames();
      return;
    }
    if (stateError) {
      void loadGames();
      return;
    }
    try {
      const settings = await invoke<LauncherSettings>('get_settings');
      if (settings.scan_on_startup) void scanGames();
      else void loadGames();
    } catch {
      void scanGames();
    }
  });

  // The launcher's motion follows the pointer and rests while another window
  // (a game) has the focus. The panel is its own window and has neither.
  function rest() {
    if (isOverlay) return;
    document.documentElement.toggleAttribute('data-resting', !document.hasFocus());
  }
  function follow(e: PointerEvent) {
    if (isOverlay) return;
    const { style } = document.documentElement;
    style.setProperty('--px', ((e.clientX / innerWidth) * 2 - 1).toFixed(3));
    style.setProperty('--py', ((e.clientY / innerHeight) * 2 - 1).toFixed(3));
  }
  onMount(rest);

  // The window takes the color of the selected game; the panel sets its own.
  $effect(() => {
    if (!isOverlay) setAccentFromGame(getSelectedGame());
  });

  const LAYOUT_PAGES = {
    refined: LayoutRefined,
    cinematic: LayoutCinematic,
    cockpit: LayoutCockpit,
  };
  let layout = $derived(getLayout());
  let Page = $derived(LAYOUT_PAGES[layout]);

  let games = $derived(getGames());
  let settingsOpen = $state(false);
</script>

<svelte:window onblur={rest} onfocus={rest} onpointermove={follow} />

{#if isOverlay}
  <Overlay />
{:else}
  <Background />
  <div class="relative z-10 flex flex-col h-screen">
    <TopBar onOpenSettings={() => (settingsOpen = true)} />
    <LibraryBanners
      error={stateError}
      notice={stateNotice}
      onDismiss={() => (stateNotice = null)}
    />
    <main class="flex flex-1 min-h-0 overflow-hidden">
      {#key layout}
        <div class="page flex flex-1 min-w-0 min-h-0">
          <Page onOpenSettings={() => (settingsOpen = true)} />
        </div>
      {/key}
    </main>
    <StatusBar gameCount={games.length} />
    <SettingsModal bind:open={settingsOpen} />
  </div>
{/if}

<style>
  .page {
    animation: appear 0.5s var(--ease-land);
  }
  @keyframes appear {
    from {
      opacity: 0;
    }
  }
</style>
