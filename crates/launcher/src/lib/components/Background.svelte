<!--
  The selected game's art behind the whole launcher. Changing the game fades
  from one picture to the next; the picture drifts a little against the
  pointer, and moves in while the game starts.
-->
<script lang="ts">
  import { prefersReducedMotion } from 'svelte/motion';
  import { fade } from 'svelte/transition';
  import { getGameStatus, getSelectedGame } from '../stores/games.svelte';
  import { getLayout } from '../stores/layout.svelte';
  import { wideArt } from '../utils/art';

  let game = $derived(getSelectedGame());
  let status = $derived(game ? getGameStatus(game.id) : 'idle');

  // Pictures that did not load: wide art is missing for some games, so the
  // cover is tried next, and without either the scene is only the accent.
  let failed = $state<string[]>([]);
  let art = $derived(
    [wideArt(game?.cover_art_path ?? null), game?.cover_art_path].find(
      (src): src is string => typeof src === 'string' && !failed.includes(src),
    ) ?? null,
  );
  let portrait = $derived(art !== null && art === game?.cover_art_path);

  // Embers: where each starts, how long it takes and how far it sways.
  const EMBERS = Array.from({ length: 16 }, (_, i) => ({
    left: (i * 61.8) % 100,
    delay: -((i * 7.3) % 18),
    time: 13 + ((i * 5) % 9),
    size: 2 + (i % 3),
    sway: (i % 2 === 0 ? 1 : -1) * (20 + ((i * 13) % 40)),
  }));
</script>

<div class="scene" aria-hidden="true">
  <div class="drift" class:entering={status === 'launching'}>
    {#key game?.id}
      <div class="layer" transition:fade={{ duration: prefersReducedMotion.current ? 0 : 600 }}>
        {#if art}
          {#key art}
            <img
              class:portrait
              alt=""
              onerror={() => {
                if (art) failed = [...failed, art];
              }}
              src={art}
            />
          {/key}
        {:else}
          <div class="no-art"></div>
        {/if}
      </div>
    {/key}
  </div>
  <div class="scrim {getLayout()}"></div>
  <div class="embers ambient">
    {#each EMBERS as e (e.left)}
      <i
        style="left: {e.left}%; width: {e.size}px; height: {e.size}px; --sway: {e.sway}px; animation-duration: {e.time}s; animation-delay: {e.delay}s;"
      ></i>
    {/each}
  </div>
</div>

<style>
  .scene {
    position: fixed;
    inset: 0;
    overflow: hidden;
    pointer-events: none;
    background: var(--color-ink-0);
  }
  .drift {
    position: absolute;
    inset: -24px;
    transform: translate(calc(var(--px, 0) * -14px), calc(var(--py, 0) * -9px));
    transition: transform 0.9s var(--ease-land);
  }
  .drift.entering {
    transform: scale(1.09);
    transition: transform 6s var(--ease-land);
  }
  .layer {
    position: absolute;
    inset: 0;
  }
  img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    object-position: 70% 30%;
    animation: settle 1.6s var(--ease-land) both;
  }
  /* A cover stretched over the window would be a blur of its middle; show it
     large at the right, and let the scrim close the edge. */
  img.portrait {
    object-position: 50% 22%;
  }
  .no-art {
    height: 100%;
    background:
      radial-gradient(
        60% 70% at 74% 26%,
        color-mix(in oklab, var(--accent) 52%, transparent),
        transparent
      ),
      radial-gradient(
        50% 60% at 40% 0%,
        color-mix(in oklab, var(--accent) 22%, transparent),
        transparent
      );
  }
  /* Tuned so that the text over it reads on a fully white picture: measure
     again before making it lighter. */
  .scrim {
    position: absolute;
    inset: 0;
  }
  .scrim.refined {
    background:
      linear-gradient(
        90deg,
        color-mix(in oklab, var(--color-ink-0) 93%, transparent) 286px,
        color-mix(in oklab, var(--color-ink-0) 64%, transparent) 420px,
        color-mix(in oklab, var(--color-ink-0) 52%, transparent) 72%,
        transparent
      ),
      linear-gradient(0deg, var(--color-ink-0), transparent 74%),
      linear-gradient(
        180deg,
        color-mix(in oklab, var(--color-ink-0) 78%, transparent) 48px,
        transparent 150px
      );
  }
  .scrim.cinematic {
    background:
      linear-gradient(
        0deg,
        var(--color-ink-0) 12%,
        color-mix(in oklab, var(--color-ink-0) 82%, transparent) 42%,
        transparent 82%
      ),
      linear-gradient(
        90deg,
        color-mix(in oklab, var(--color-ink-0) 76%, transparent),
        color-mix(in oklab, var(--color-ink-0) 52%, transparent) 66%,
        transparent
      ),
      linear-gradient(
        180deg,
        color-mix(in oklab, var(--color-ink-0) 78%, transparent) 48px,
        transparent 150px
      );
  }
  .scrim.cockpit {
    background: radial-gradient(
      60% 75% at 50% 42%,
      color-mix(in oklab, var(--color-ink-0) 81%, transparent),
      color-mix(in oklab, var(--color-ink-0) 90%, transparent)
    );
  }
  .embers i {
    position: absolute;
    bottom: -8px;
    border-radius: 50%;
    background: color-mix(in oklab, var(--accent) 70%, white);
    opacity: 0;
    animation: ember linear infinite;
  }
  @keyframes settle {
    from {
      transform: scale(1.06);
    }
  }
  @keyframes ember {
    0% {
      opacity: 0;
      transform: translate(0, 0);
    }
    12% {
      opacity: 0.55;
    }
    70% {
      opacity: 0.25;
    }
    100% {
      opacity: 0;
      transform: translate(var(--sway), -78vh);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .embers {
      display: none;
    }
    .drift,
    .drift.entering {
      transform: none;
    }
  }
</style>
