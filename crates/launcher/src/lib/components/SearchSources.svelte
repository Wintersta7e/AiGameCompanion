<script lang="ts">
  import { openLink } from '../utils/links';
  import { searchNoteText, type SearchReport } from '../utils/search';

  let { report }: { report: SearchReport } = $props();

  const note = $derived(searchNoteText(report));
</script>

<!-- Every text here comes from the web or a model: it is shown as text, never as markup. -->
<div class="search-part">
  {#if report.queries.length > 0}
    <p class="head">Searched for:</p>
    <ul>
      {#each report.queries as query, i (i)}
        <li><bdi class="query">{query}</bdi></li>
      {/each}
    </ul>
  {/if}
  {#if report.sources.length > 0}
    <p class="head">Sources</p>
    <ul>
      {#each report.sources as source, i (i)}
        <li>
          <button
            class="source"
            onclick={() => {
              openLink(source.url);
            }}
            title={source.url}
            type="button"
          >
            <bdi class="title">{source.title}</bdi>
            <bdi class="host">{source.host}</bdi>
          </button>
        </li>
      {/each}
    </ul>
  {/if}
  {#if note}
    <p class="note">{note}</p>
  {/if}
</div>

<style>
  .search-part {
    margin-top: 8px;
    font-size: 13px;
    line-height: 1.45;
    color: var(--color-t-mid);
    overflow-wrap: anywhere;
  }
  p,
  ul {
    margin: 0;
    padding: 0;
  }
  ul {
    list-style: none;
  }
  ul ~ .head,
  ul ~ .note {
    margin-top: 8px;
  }
  .head {
    font-weight: 600;
  }
  .query {
    color: var(--color-t-lo);
  }
  .source {
    width: 100%;
    margin-top: 4px;
    padding: 6px 10px;
    border: 0;
    border-radius: 8px;
    font-size: 13px;
    text-align: left;
    overflow-wrap: anywhere;
    color: var(--color-t-hi);
    background: color-mix(in oklab, var(--accent) 13%, var(--color-ink-2));
    cursor: pointer;
    transition: background 0.2s ease;
  }
  .source:hover {
    background: color-mix(in oklab, var(--accent) 30%, var(--color-ink-2));
  }
  .title {
    font-weight: 600;
  }
  .host {
    color: var(--color-t-mid);
  }
</style>
