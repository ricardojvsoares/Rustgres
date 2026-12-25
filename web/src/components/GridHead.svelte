<script lang="ts">
  import { sortBy, sorted } from "../lib/grid/sort";
  import type { GridState } from "../lib/grid/state.svelte";
  import { isNumeric } from "../lib/grid/text";

  let { grid }: { grid: GridState } = $props();

  const result = $derived(grid.of.result);

  function resize(event: PointerEvent, column: number) {
    event.preventDefault();
    event.stopPropagation();
    const handle = event.currentTarget as HTMLElement;
    const start = event.clientX - grid.columns.widths[column]!;
    handle.setPointerCapture(event.pointerId);
    handle.onpointermove = (e) => grid.columns.resize(column, e.clientX - start);
    handle.onpointerup = () => (handle.onpointermove = handle.onpointerup = null);
  }
</script>

<div class="head" role="row" aria-rowindex={1} style:width="{grid.columns.lefts.at(-1)}px">
  <span class="number" role="columnheader" aria-label="Row number"></span>
  {#each grid.view.columns as i (i)}
    <!-- The grid handles the keys: Alt+Up and Alt+Down sort. -->
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_interactive_supports_focus -->
    <span
      class={["cell", { right: isNumeric(result.columns[i]!.typeName) }]}
      role="columnheader"
      aria-colindex={i + 2}
      aria-sort={sorted(grid.of, i) ? (sorted(grid.of, i)!.descending ? "descending" : "ascending") : undefined}
      onclick={() => sortBy(grid.of, i)}
      style:left="{grid.columns.lefts[i]}px"
      style:width="{grid.columns.widths[i]}px"
      title="{result.columns[i]!.name} ({result.columns[i]!.typeName}).{" "}Click to sort, or press Alt+Up or Alt+Down."
    >
      <span class="name">{result.columns[i]!.name}</span>
      <span class="type">{result.columns[i]!.typeName}</span>
      {#if sorted(grid.of, i)}<span class="arrow" aria-hidden="true">{sorted(grid.of, i)!.descending ? "↓" : "↑"}</span>{/if}
      <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
      <span class="resize" aria-hidden="true" onclick={(event) => event.stopPropagation()} onpointerdown={(event) => resize(event, i)}></span>
    </span>
  {/each}
</div>

<style>
  .head { position: sticky; top: 0; z-index: 2; height: 32px; min-width: 100%; border-bottom: 1px solid var(--border); background: var(--surface); line-height: 32px; }
  .number { position: sticky; left: 0; z-index: 1; display: inline-block; width: 60px; height: 100%; border-right: 1px solid var(--border); background: var(--surface); vertical-align: top; }
  .cell { position: absolute; top: 0; height: 100%; padding: 0 10px; overflow: hidden; border-right: 1px solid var(--border); font-family: var(--sans); text-overflow: ellipsis; white-space: nowrap; cursor: pointer; }
  .cell:hover { background: var(--raised); }
  .right { text-align: right; }
  .name { font-weight: 600; }
  .type { margin-left: 5px; color: var(--muted); font-size: 11px; }
  .arrow { margin-left: 4px; color: var(--accent); font-weight: 600; }
  .resize { position: absolute; top: 0; right: 0; width: 7px; height: 100%; cursor: col-resize; touch-action: none; }
  .resize:hover { background: var(--field); }
</style>
