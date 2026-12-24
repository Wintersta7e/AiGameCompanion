<!-- A game's cover, or its initial on its own hue when there is none or it does not load. -->
<script lang="ts">
  import type { Game } from '../stores/games.svelte';
  import { hashHue } from '../utils/accent';
  import { formatInitial } from '../utils/format';

  let { game }: { game: Game } = $props();

  // Remembering which picture failed, not that one did, means another game's
  // cover is always tried and the same broken one never again.
  let failed = $state<string | null>(null);
  let cover = $derived(game.cover_art_path === failed ? null : game.cover_art_path);
</script>

{#if cover}
  <img alt="" loading="lazy" onerror={() => (failed = cover)} src={cover} />
{:else}
  <b style="--own: {hashHue(game.id)};" aria-hidden="true">{formatInitial(game.name)}</b>
{/if}

<style>
  img,
  b {
    display: block;
    width: 100%;
    height: 100%;
  }
  img {
    object-fit: cover;
    object-position: 50% 45%;
  }
  b {
    display: grid;
    place-items: center;
    font-family: var(--font-display);
    color: rgba(255, 255, 255, 0.88);
    background: linear-gradient(
      160deg,
      color-mix(in oklab, var(--own) 62%, #14161a),
      color-mix(in oklab, var(--own) 14%, #0c0d10)
    );
  }
</style>
