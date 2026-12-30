<script lang="ts">
  import { report } from "../lib/app.svelte";
  import { resting } from "../lib/focus.svelte";
  import { pageAt } from "../lib/grid/pager";
  import { preferences } from "../lib/preferences.svelte";
  import type { Result } from "../lib/result.svelte";
  import Icon from "./Icon.svelte";
  import { gridIsHere } from "./LazyGrid.svelte";

  let { result }: { result: Result } = $props();

  const size = $derived(preferences.pageSize);
  const at = $derived(pageAt({ top: result.top, shown: result.shown, size, known: result.known, total: result.total }));
  const number = (value: number) => value.toLocaleString("en");
  const all = $derived(result.total ?? result.known);
  const unknown = $derived(result.total === undefined && result.end !== "all");
  /** Rows after these exist, or may. */
  const more = $derived(at.pages !== undefined ? at.page < at.pages : at.to < result.known || (result.canPage && !result.expired));
  const canGoToEnd = $derived(result.total === undefined && result.canPage && !result.expired);
</script>

<nav aria-label="Pages">
  <span class="muted numeric">
    {number(at.from)}–{number(at.to)} of {number(all)}{unknown ? "+" : ""} {all === 1 && !unknown ? "row" : "rows"}
  </span>
  <span class="space"></span>
  {#if canGoToEnd}
    <button class="quiet" disabled={!gridIsHere()} onclick={() => report(result.grid?.goToEnd() ?? Promise.resolve())}>Go to end</button>
  {/if}
  <button class="icon" aria-label="Previous page" title="Previous page" {...resting(at.page <= 1, () => result.grid?.goTo((at.page - 2) * size))}>
    <span class="back"><Icon name="chevron" /></span>
  </button>
  <span class="numeric">Page {number(at.page)}{at.pages === undefined ? "" : ` of ${number(at.pages)}`}</span>
  <button class="icon" aria-label="Next page" title="Next page" disabled={!gridIsHere()} {...resting(!more, () => result.grid?.goTo(at.page * size))}>
    <Icon name="chevron" />
  </button>
</nav>

<style>
  nav { display: flex; align-items: center; gap: 4px; min-width: 0; height: 34px; padding: 0 8px 0 12px; border-top: 1px solid var(--border); background: var(--surface); font-size: 12px; white-space: nowrap; }
  .space { flex: 1; }
  button { min-height: 26px; font-size: 12px; }
  .icon { width: 26px; }
  .icon :global(svg) { width: 12px; }
  .back { display: grid; transform: rotate(180deg); }
</style>
