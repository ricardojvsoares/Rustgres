<script lang="ts">
  import { report } from "../lib/app.svelte";
  import { exportResult } from "../lib/export";
  import type { Result } from "../lib/result.svelte";
  import type { Tab } from "../lib/tab.svelte";
  import Icon from "./Icon.svelte";
  import { gridIsHere } from "./LazyGrid.svelte";

  let { tab, result }: { tab: Tab; result: Result } = $props();

  const busy = $derived(tab.running || tab.exporting);
  const empty = $derived(!result.known || !gridIsHere());

  /** Reads the rows again. A query's result keeps its order and filters. */
  const refresh = () => report(tab.table ? tab.table.reload() : tab.refine(result, result.refinement));
</script>

<button class="icon" aria-label="Copy cell" title="Copy the selected cells" disabled={empty} onclick={() => result.grid?.copy()}><Icon name="copy" /></button>
<button class="icon" aria-label="Copy row" title="Copy the selected rows" disabled={empty} onclick={() => result.grid?.copyRow()}><Icon name="rows" /></button>
<button class="icon" aria-label="Refresh results" title="Read the rows again" disabled={busy} onclick={refresh}><Icon name="refresh" /></button>
{#if result.end}
  <button class="quiet" aria-label="Export CSV" title="Export as CSV" disabled={busy} onclick={() => report(exportResult(tab, "csv"))}><Icon name="download" />CSV</button>
  <button class="quiet" aria-label="Export JSON" title="Export as JSON" disabled={busy} onclick={() => report(exportResult(tab, "json"))}><Icon name="download" />JSON</button>
{/if}

<style>
  button { flex: none; min-height: 26px; padding: 0 8px; font-size: 12px; }
  .icon { width: 28px; padding: 0; }
  button :global(svg) { width: 14px; }
</style>
