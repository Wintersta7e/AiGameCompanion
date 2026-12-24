<!--
  Sage itself: the one light in the app that shows what the assistant is doing.
    rest  still, dimly lit (the panel's normal state: nothing moves over a game)
    idle  slowly swirling (launcher only)
    busy  swirling fast inside an orbiting arc (thinking, or looking for a game)
    live  idle, with a ring leaving it now and then (linked to a running game)
-->
<script lang="ts">
  interface Props {
    size: number;
    mood?: 'rest' | 'idle' | 'busy' | 'live';
  }

  let { size, mood = 'idle' }: Props = $props();
</script>

<span style="--size: {size}px;" class="orb ambient {mood}" aria-hidden="true">
  <span class="glow"></span>
  <span class="ball">
    <span class="swirl"></span>
    <span class="swirl counter"></span>
    <span class="shine"></span>
  </span>
  <span class="arc"></span>
</span>

<style>
  .orb {
    position: relative;
    display: inline-block;
    flex-shrink: 0;
    width: var(--size);
    height: var(--size);
    pointer-events: none;
  }
  .orb > * {
    position: absolute;
    inset: 0;
    border-radius: 50%;
  }
  .glow {
    background: var(--accent);
    filter: blur(calc(var(--size) * 0.28));
    opacity: 0.45;
    transition: opacity 0.4s ease;
  }
  .ball {
    overflow: hidden;
    background: radial-gradient(
      circle at 50% 60%,
      color-mix(in oklab, var(--accent) 70%, black) 0%,
      color-mix(in oklab, var(--accent) 28%, black) 78%
    );
    box-shadow:
      inset 0 0 0 1px color-mix(in oklab, var(--accent) 60%, white),
      inset 0 calc(var(--size) * -0.12) calc(var(--size) * 0.24) rgba(0, 0, 0, 0.45);
  }
  .swirl {
    position: absolute;
    inset: -12%;
    border-radius: 50%;
    background: conic-gradient(
      from 0deg,
      transparent 0 12%,
      color-mix(in oklab, var(--accent) 45%, white) 30%,
      transparent 52% 62%,
      var(--accent) 80%,
      transparent
    );
    filter: blur(calc(var(--size) * 0.09));
    animation: turn 9s linear infinite;
  }
  .swirl.counter {
    inset: 14%;
    opacity: 0.8;
    animation-duration: 6s;
    animation-direction: reverse;
  }
  /* The light on the glass follows the pointer; App.svelte sets --px and --py. */
  .shine {
    position: absolute;
    left: 24%;
    top: 14%;
    width: 34%;
    height: 26%;
    border-radius: 50%;
    background: radial-gradient(closest-side, rgba(255, 255, 255, 0.95), transparent);
    transform: translate(calc(var(--px, 0) * 45%), calc(var(--py, 0) * 45%)) rotate(-24deg);
  }
  .arc {
    inset: calc(var(--size) * -0.16) !important;
    border: max(1.5px, calc(var(--size) * 0.04)) solid transparent;
    opacity: 0;
    transition: opacity 0.3s ease;
  }

  .rest .swirl {
    animation-play-state: paused;
  }
  .busy .glow {
    opacity: 0.85;
  }
  .busy .swirl {
    animation-duration: 1.5s;
  }
  .busy .swirl.counter {
    animation-duration: 1.1s;
  }
  .busy .arc {
    opacity: 1;
    border-top-color: color-mix(in oklab, var(--accent) 60%, white);
    border-right-color: color-mix(in oklab, var(--accent) 45%, transparent);
    animation: turn 0.9s linear infinite;
  }
  .live .glow {
    opacity: 0.7;
  }
  .live .arc {
    border-color: var(--accent);
    animation: ping 2.6s var(--ease-land) infinite;
  }

  @keyframes turn {
    to {
      transform: rotate(360deg);
    }
  }
  @keyframes ping {
    0% {
      opacity: 0.9;
      transform: scale(0.8);
    }
    70%,
    100% {
      opacity: 0;
      transform: scale(1.7);
    }
  }
</style>
