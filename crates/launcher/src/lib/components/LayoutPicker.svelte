<!-- Settings > Look: the layouts as small drawings. A choice applies at once, without Save. -->
<script lang="ts">
  import { getLayout, LAYOUTS, setLayout, type Layout } from '../stores/layout.svelte';

  // Each drawing is a few blocks: what it stands for, then x, y, width, height.
  type Block = ['title' | 'accent' | 'part', number, number, number, number];
  const DRAWINGS: Record<Layout, Block[]> = {
    refined: [
      ['accent', 7, 12, 32, 12],
      ['part', 7, 28, 32, 10],
      ['part', 7, 43, 32, 10],
      ['part', 7, 58, 32, 10],
      ['title', 47, 17, 42, 7],
      ['accent', 47, 29, 24, 9],
      ['part', 47, 45, 77, 9],
      ['part', 47, 57, 37, 19],
      ['part', 87, 57, 37, 19],
    ],
    cinematic: [
      ['title', 8, 17, 46, 8],
      ['accent', 8, 31, 26, 9],
      ['part', 88, 11, 36, 31],
      ['accent', 8, 51, 17, 25],
      ['part', 29, 54, 15, 22],
      ['part', 49, 54, 15, 22],
      ['part', 69, 54, 15, 22],
      ['part', 89, 54, 15, 22],
      ['part', 109, 54, 15, 22],
    ],
    cockpit: [
      ['part', 12, 11, 13, 13],
      ['accent', 9, 28, 19, 28],
      ['part', 12, 60, 13, 13],
      ['title', 44, 62, 40, 6],
      ['part', 97, 11, 27, 13],
      ['part', 97, 28, 27, 13],
      ['part', 97, 45, 27, 13],
      ['part', 97, 61, 27, 13],
    ],
  };
</script>

<fieldset>
  <legend class="sr-only">Launcher layout</legend>
  {#each LAYOUTS as { key, label, summary } (key)}
    <label>
      <input
        name="launcher-layout"
        checked={getLayout() === key}
        onchange={() => {
          setLayout(key);
        }}
        type="radio"
        value={key}
      />
      <svg aria-hidden="true" viewBox="0 0 132 84">
        {#each DRAWINGS[key] as [stands, x, y, width, height] (`${x} ${y}`)}
          <rect class={stands} {height} rx="3" {width} {x} {y} />
        {/each}
        {#if key === 'cockpit'}
          <circle class="ring" cx="64" cy="34" r="20" />
          <circle class="accent" cx="64" cy="34" r="8" />
        {/if}
      </svg>
      <span>
        <strong>{label}</strong>
        <small>{summary}</small>
      </span>
    </label>
  {/each}
</fieldset>

<style>
  fieldset {
    display: grid;
    gap: 10px;
  }
  label {
    position: relative;
    display: flex;
    align-items: center;
    gap: 18px;
    padding: 10px;
    border-radius: 14px;
    background: rgba(255, 255, 255, 0.04);
    box-shadow: inset 0 0 0 1px var(--color-line-2);
    cursor: pointer;
    transition: background 0.2s ease;
  }
  label:hover {
    background: rgba(255, 255, 255, 0.08);
  }
  label:has(:checked) {
    background: color-mix(in oklab, var(--accent) 15%, var(--color-ink-2));
    box-shadow: inset 0 0 0 2px var(--accent);
  }
  label:has(:focus-visible) {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  /* The whole card is the control; the button itself is only for the keyboard
     and for screen readers. */
  input {
    position: absolute;
    opacity: 0;
  }
  svg {
    flex-shrink: 0;
    width: 154px;
    height: 98px;
    border-radius: 9px;
    background: var(--color-ink-0);
  }
  /* In a low window all three still show without scrolling. */
  @media (max-height: 670px) {
    svg {
      width: 118px;
      height: 75px;
    }
  }
  .title {
    fill: var(--color-t-hi);
  }
  .accent {
    fill: var(--accent);
  }
  .ring {
    fill: none;
    stroke: color-mix(in oklab, var(--accent) 60%, transparent);
    stroke-width: 3px;
  }
  .part {
    fill: color-mix(in oklab, var(--accent) 16%, #3a3f4a);
  }
  strong,
  small {
    display: block;
  }
  strong {
    font: 700 17px var(--font-display);
  }
  small {
    margin-top: 3px;
    font-size: 14px;
    line-height: 1.4;
    color: var(--color-t-mid);
  }
</style>
