<!-- One cover of the Cinematic shelf. -->
<script lang="ts">
  import { getGameStatus, launchGame, setSelectedGameId, type Game } from '../stores/games.svelte';
  import { formatPlayTime } from '../utils/format';
  import GameArt from './GameArt.svelte';

  interface Props {
    game: Game;
    index: number;
    chosen: boolean;
    onkeydown: (e: KeyboardEvent) => void;
  }

  let { game, index, chosen, onkeydown }: Props = $props();

  // Covers rise in one after the other; past this many the wait would show.
  const MAX_STAGGER = 14;

  let running = $derived(getGameStatus(game.id) === 'linked');
</script>

<button
  style="animation-delay: {Math.min(index, MAX_STAGGER) * 35}ms;"
  class="tile"
  class:chosen
  aria-current={chosen ? 'true' : undefined}
  data-game={game.id}
  onclick={() => {
    setSelectedGameId(game.id);
  }}
  ondblclick={() => {
    void launchGame(game.id);
  }}
  {onkeydown}
  title={game.name}
  type="button"
>
  <span class="cover"><GameArt {game} /></span>
  <span class="name">{game.name}</span>
  <span class="time" class:running>
    {running ? 'Running' : formatPlayTime(game.play_time_minutes)}
  </span>
</button>

<style>
  .tile {
    flex: 0 0 var(--tile);
    width: var(--tile);
    text-align: left;
    cursor: pointer;
    outline: none;
    animation: rise-in 0.5s var(--ease-land) backwards;
  }
  .cover {
    position: relative;
    display: block;
    height: calc(var(--tile) * 1.5);
    border-radius: 8px;
    overflow: hidden;
    font-size: 40px;
    transform: scale(0.93);
    transform-origin: 0 100%;
    opacity: 0.72;
    transition:
      transform 0.4s var(--ease-land),
      opacity 0.3s ease;
  }
  .tile:hover .cover {
    transform: scale(0.97);
    opacity: 1;
  }
  /* The shelf glides a frame to the chosen cover; the grid sets --ring instead. */
  .tile.chosen .cover {
    transform: none;
    opacity: 1;
    box-shadow: var(--ring, none);
  }
  /* A band of light crosses the cover once as it is chosen. */
  .cover::after {
    content: '';
    position: absolute;
    inset: 0;
    background: linear-gradient(
      105deg,
      transparent 35%,
      rgba(255, 255, 255, 0.38) 50%,
      transparent 65%
    );
    transform: translateX(-110%);
  }
  .tile.chosen .cover::after {
    transform: translateX(110%);
    transition: transform 0.8s ease 0.08s;
  }
  /* Outside the frame, so that the chosen cover shows its focus too. */
  .tile:focus-visible .cover {
    outline: 2px solid var(--accent);
    outline-offset: 5px;
  }
  .name,
  .time {
    display: block;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .name {
    margin-top: 10px;
    font-size: 14px;
    font-weight: 600;
    line-height: 1.25;
    color: var(--color-t-mid);
    transition: color 0.2s ease;
  }
  .tile:hover .name,
  .tile.chosen .name {
    color: var(--color-t-hi);
  }
  .time {
    font-size: 12.5px;
    color: var(--color-t-lo);
  }
  .time.running {
    color: var(--color-ok);
  }
</style>
