<script lang="ts">
  import { onMount } from 'svelte';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import {
    PROVIDERS,
    getAvailability,
    getProvider,
    getProviderState,
    refreshAvailability,
    setProvider,
    type Provider,
    type ProviderState,
  } from '../stores/companion.svelte';
  import SageOrb from './SageOrb.svelte';

  let { onOpenSettings }: { onOpenSettings: () => void } = $props();

  const appWindow = getCurrentWindow();

  let provider = $derived(getProvider());

  const providerKeys = Object.keys(PROVIDERS) as Provider[];
  // Which providers can answer; null until known, when no button is disabled.
  let availability = $derived(getAvailability());
  const WHY_OFF: Record<ProviderState, string | undefined> = {
    ready: undefined,
    checking: 'Checking…',
    missing: 'Not set up yet. Open Settings to add it.',
  };

  onMount(() => {
    void refreshAvailability();
  });

  async function minimize() {
    try {
      await appWindow.minimize();
    } catch (e) {
      console.error(e);
    }
  }
  async function toggleMax() {
    try {
      await appWindow.toggleMaximize();
    } catch (e) {
      console.error(e);
    }
  }
  async function close() {
    try {
      await appWindow.close();
    } catch (e) {
      console.error(e);
    }
  }
</script>

<header class="bar" data-tauri-drag-region>
  <div class="brand" data-tauri-drag-region>
    <SageOrb size={26} />
    <span class="name" data-tauri-drag-region>Sage</span>
  </div>

  <div class="controls">
    <!-- provider switch; the thumb slides to the chosen one. Availability is
         kept live by the store, as CLI detection can finish after this bar mounts -->
    <div class="switch" aria-label="AI provider" role="group">
      <span style="transform: translateX({providerKeys.indexOf(provider) * 100}%);" class="thumb"
      ></span>
      {#each providerKeys as key (key)}
        {const active = $derived(key === provider)}
        {const avail = $derived(availability?.[key] ?? true)}
        <button
          class:active
          aria-pressed={active}
          disabled={!avail}
          onclick={() => {
            if (avail) setProvider(key);
          }}
          title={avail ? undefined : WHY_OFF[getProviderState(key)]}
          type="button"
        >
          <span style="background: {PROVIDERS[key].dot};" class="dot"></span>
          {PROVIDERS[key].label}
        </button>
      {/each}
    </div>

    <button
      class="icon gear"
      aria-label="Settings"
      onclick={onOpenSettings}
      title="Settings"
      type="button"
    >
      <svg
        fill="none"
        height="16"
        stroke="currentColor"
        stroke-linecap="round"
        stroke-width="1.8"
        viewBox="0 0 24 24"
        width="16"
      >
        <circle cx="12" cy="12" r="3" />
        <path
          d="M19.4 15a1.65 1.65 0 00.33 1.82l.06.06a2 2 0 010 2.83 2 2 0 01-2.83 0l-.06-.06a1.65 1.65 0 00-1.82-.33 1.65 1.65 0 00-1 1.51V21a2 2 0 01-4 0v-.09A1.65 1.65 0 009 19.4a1.65 1.65 0 00-1.82.33l-.06.06a2 2 0 01-2.83-2.83l.06-.06A1.65 1.65 0 004.68 15a1.65 1.65 0 00-1.51-1H3a2 2 0 010-4h.09A1.65 1.65 0 004.6 9a1.65 1.65 0 00-.33-1.82l-.06-.06a2 2 0 012.83-2.83l.06.06A1.65 1.65 0 009 4.68a1.65 1.65 0 001-1.51V3a2 2 0 014 0v.09a1.65 1.65 0 001 1.51 1.65 1.65 0 001.82-.33l.06-.06a2 2 0 012.83 2.83l-.06.06A1.65 1.65 0 0019.4 9a1.65 1.65 0 001.51 1H21a2 2 0 010 4h-.09a1.65 1.65 0 00-1.51 1z"
        />
      </svg>
    </button>

    <span class="gap"></span>

    <button class="icon" aria-label="Minimize" onclick={minimize} title="Minimize" type="button">
      <svg height="11" viewBox="0 0 12 12" width="11">
        <line
          stroke="currentColor"
          stroke-linecap="round"
          stroke-width="1.4"
          x1="2"
          x2="10"
          y1="6"
          y2="6"
        />
      </svg>
    </button>
    <button class="icon" aria-label="Maximize" onclick={toggleMax} title="Maximize" type="button">
      <svg height="11" viewBox="0 0 12 12" width="11">
        <rect
          fill="none"
          height="7.6"
          rx="1.4"
          stroke="currentColor"
          stroke-width="1.3"
          width="7.6"
          x="2.2"
          y="2.2"
        />
      </svg>
    </button>
    <button class="icon close" aria-label="Close" onclick={close} title="Close" type="button">
      <svg height="11" viewBox="0 0 12 12" width="11">
        <line
          stroke="currentColor"
          stroke-linecap="round"
          stroke-width="1.4"
          x1="2.4"
          x2="9.6"
          y1="2.4"
          y2="9.6"
        /><line
          stroke="currentColor"
          stroke-linecap="round"
          stroke-width="1.4"
          x1="9.6"
          x2="2.4"
          y1="2.4"
          y2="9.6"
        />
      </svg>
    </button>
  </div>
</header>

<style>
  .bar {
    position: relative;
    z-index: 10;
    flex-shrink: 0;
    height: 60px;
    padding: 0 12px 0 28px;
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .brand {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .name {
    font-family: var(--font-display);
    font-size: 20px;
    font-weight: 700;
    color: var(--color-t-hi);
  }
  .controls {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .switch {
    position: relative;
    display: grid;
    grid-template-columns: repeat(3, 96px);
    margin-right: 8px;
    padding: 3px;
    border-radius: 11px;
    background: color-mix(in oklab, var(--color-ink-0) 72%, transparent);
  }
  .thumb {
    position: absolute;
    left: 3px;
    top: 3px;
    bottom: 3px;
    width: 96px;
    border-radius: 8px;
    background: color-mix(in oklab, var(--accent) 26%, var(--color-ink-2));
    transition: transform 0.45s var(--ease-land);
  }
  .switch button {
    position: relative;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 8px;
    height: 34px;
    border-radius: 8px;
    font-size: 14px;
    font-weight: 600;
    color: var(--color-t-mid);
    cursor: pointer;
    transition: color 0.2s ease;
  }
  .switch button:hover:enabled,
  .switch button.active {
    color: var(--color-t-hi);
  }
  .switch button:disabled {
    cursor: not-allowed;
    opacity: 0.45;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
  }
  .icon {
    width: 38px;
    height: 38px;
    display: grid;
    place-items: center;
    border-radius: 9px;
    color: var(--color-t-mid);
    cursor: pointer;
    transition:
      background 0.2s ease,
      color 0.2s ease;
  }
  .icon:hover {
    color: var(--color-t-hi);
    background: rgba(255, 255, 255, 0.12);
  }
  .icon.close:hover {
    color: #fff;
    background: #d63f45;
  }
  .gear svg {
    width: 19px;
    height: 19px;
    transition: transform 0.6s var(--ease-land);
  }
  .gear:hover svg {
    transform: rotate(90deg);
  }
  .gap {
    width: 12px;
  }
</style>
