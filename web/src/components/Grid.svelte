<script lang="ts">
  import { onMount } from "svelte";
  import type { Cell } from "../lib/api";
  import { report } from "../lib/app.svelte";
  import { pressKey } from "../lib/grid/keys";
  import { cellMenu } from "../lib/grid/menu";
  import { trackHeight } from "../lib/grid/scroll";
  import { sortBy, sorted } from "../lib/grid/sort";
  import { GridState } from "../lib/grid/state.svelte";
  import { isNumeric } from "../lib/grid/text";
  import type { Result } from "../lib/result.svelte";
  import type { Tab } from "../lib/tab.svelte";
  import type { Table } from "../lib/table.svelte";
  import CellEditor from "./CellEditor.svelte";
  import CellView from "./CellView.svelte";

  interface Props {
    tab: Tab;
    result: Result;
    /** Set when the rows come from a table tab, which can sort and may edit them. */
    table?: Table;
  }
  let { tab, result, table }: Props = $props();

  const of = {
    get tab() { return tab; },
    get result() { return result; },
    get table() { return table; },
  };
  const uid = $props.id();
  const grid = new GridState(of, uid);
  const { cells, columns, view, selection, editing } = grid;

  onMount(() => {
    view.box.addEventListener("wheel", (event) => view.wheel(event), { passive: false });
    result.grid = grid.tools;
    if (result.place) void view.scrollTo(view.first);
    return () => {
      result.grid = undefined;
      result.place = { first: view.first, cursor: { ...selection.cursor } };
    };
  });

  /** Follows the version, because rows arrive after they are first drawn. */
  const rowState = (row: number) => (void result.version, table?.state(result, row));

  function rightClick(event: MouseEvent, row: number, column: number) {
    if (row >= cells.total) return;
    event.preventDefault();
    view.box.focus();
    if (!selection.has(row, column)) selection.move(row, column, false);
    cellMenu(grid, { x: event.clientX, y: event.clientY });
  }

  function pressRow(event: PointerEvent, row: number) {
    if (event.button !== 0 || row >= cells.total) return;
    view.box.focus();
    selection.selectRow(row, event.shiftKey);
  }

  function press(event: PointerEvent, row: number, column: number) {
    if (event.button !== 0) return;
    // Leaving the editor keeps its value, so do that before the cursor moves.
    view.box.focus();
    selection.move(row, column, event.shiftKey);
  }

  function resize(event: PointerEvent, column: number) {
    event.preventDefault();
    event.stopPropagation();
    const handle = event.currentTarget as HTMLElement;
    const start = event.clientX - columns.widths[column]!;
    handle.setPointerCapture(event.pointerId);
    handle.onpointermove = (e) => columns.resize(column, e.clientX - start);
    handle.onpointerup = () => (handle.onpointermove = handle.onpointerup = null);
  }

  function closeValue() {
    grid.viewed = null;
    view.box.focus();
  }
</script>

<div class="wrap">
  {#if result.expired}
    <div class="banner" role="status">
      <span>This result is closed, so no more rows can be loaded.</span>
      <button onclick={() => report(table ? table.reload() : tab.run(result.sql))}>Run again</button>
    </div>
  {/if}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div
    bind:this={view.box}
    bind:clientHeight={view.height}
    bind:clientWidth={view.width}
    class="grid"
    style:--row="{view.rowHeight}px"
    role="grid"
    tabindex="0"
    aria-label="Rows"
    aria-rowcount={result.total === undefined ? -1 : result.total + 1}
    aria-colcount={result.columns.length + 1}
    aria-multiselectable="true"
    aria-activedescendant={cells.total && result.columns.length ? grid.idOf(selection.cursor.row, selection.cursor.column) : undefined}
    onscroll={() => view.scrolled()}
    onkeydown={(event) => pressKey(grid, event)}
  >
    <div class="head" role="row" aria-rowindex={1} style:width="{columns.lefts.at(-1)}px">
      <span class="number" role="columnheader" aria-label="Row number"></span>
      {#each view.columns as i (i)}
        <!-- The grid handles the keys: Alt+Up and Alt+Down sort. -->
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_interactive_supports_focus -->
        <span
          class={["cell", { right: isNumeric(result.columns[i]!.typeName) }]}
          role="columnheader"
          aria-colindex={i + 2}
          aria-sort={sorted(of, i) ? (sorted(of, i)!.descending ? "descending" : "ascending") : undefined}
          onclick={() => sortBy(of, i)}
          style:left="{columns.lefts[i]}px"
          style:width="{columns.widths[i]}px"
          title="{result.columns[i]!.name} ({result.columns[i]!.typeName}).{" "}Click to sort, or press Alt+Up or Alt+Down."
        >
          <span class="name">{result.columns[i]!.name}</span>
          <span class="type">{result.columns[i]!.typeName}</span>
          {#if sorted(of, i)}<span class="arrow" aria-hidden="true">{sorted(of, i)!.descending ? "↓" : "↑"}</span>{/if}
          <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
          <span class="resize" aria-hidden="true" onclick={(event) => event.stopPropagation()} onpointerdown={(event) => resize(event, i)}></span>
        </span>
      {/each}
    </div>
    <div class="track" style:height="{trackHeight(cells.tracked, view.rowHeight)}px" style:width="{columns.lefts.at(-1)}px">
      {#each view.rows as r (r)}
        {@render line(r)}
      {/each}
      {#if editing.open}
        {#key editing.open}
          <CellEditor
            {...editing.open}
            left={columns.lefts[selection.cursor.column]!}
            top={view.top + (selection.cursor.row - view.first) * view.rowHeight}
            height={view.rowHeight}
            width={columns.widths[selection.cursor.column]!}
            done={(value, to) => editing.done(value, to)}
          />
        {/key}
      {/if}
    </div>
    {#if !cells.total && result.end && !cells.lead}
      <p class="none muted">{table ? "No rows to show." : "The query returned no rows."}</p>
    {/if}
  </div>
</div>

{#snippet line(r: number)}
  <!-- The version makes rows appear when their page arrives. -->
  {const state = $derived(rowState(r))}
  <div
    class={["row", state, { odd: r % 2, failed: table?.isFailed(result, r) }]}
    role="row"
    aria-rowindex={r + 2}
    style:top="{view.top + (r - view.first) * view.rowHeight}px"
    style:width="{columns.lefts.at(-1)}px"
  >
    <!-- Shift with the arrow keys selects as well. -->
    <!-- svelte-ignore a11y_interactive_supports_focus -->
    <span class="number" role="rowheader" onpointerdown={(event) => pressRow(event, r)}>{state ? { added: "new", changed: "edited", removed: "deleted" }[state] : r < cells.total ? (r - cells.lead + 1).toLocaleString("en") : ""}</span>
    {#each view.columns as i (i)}
      {@render value(r, i, (void result.version, cells.stored(r, i)), table?.value(result, r, i))}
    {/each}
  </div>
{/snippet}

{#snippet value(r: number, i: number, original: Cell | undefined, staged: string | null | undefined)}
  {const cell = $derived(staged === undefined ? original : staged)}
  <!-- The grid itself handles keys for its cells. -->
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_interactive_supports_focus -->
  <span
    id={grid.idOf(r, i)}
    class={["cell", {
      right: isNumeric(result.columns[i]!.typeName),
      null: cell === null,
      loading: cell === undefined && r >= cells.lead,
      default: cell === undefined && r < cells.lead,
      changed: staged !== undefined,
      selected: selection.has(r, i),
      active: selection.cursor.row === r && selection.cursor.column === i,
    }]}
    role="gridcell"
    aria-colindex={i + 2}
    aria-selected={selection.has(r, i)}
    style:left="{columns.lefts[i]}px"
    style:width="{columns.widths[i]}px"
    onpointerdown={(event) => press(event, r, i)}
    onpointerenter={(event) => event.buttons === 1 && selection.move(r, i, true)}
    oncontextmenu={(event) => rightClick(event, r, i)}
    ondblclick={() => report(cells.editable ? editing.edit() : grid.viewValue())}>{cell === undefined ? (r < cells.lead ? "default" : "") : cells.text(cell, i).slice(0, 300)}</span
  >
{/snippet}

{#if grid.viewed}<CellView {...grid.viewed} closed={closeValue} />{/if}

<style>
  .wrap { display: grid; grid-template-rows: auto minmax(0, 1fr); height: 100%; min-height: 0; }
  .banner { display: flex; align-items: center; gap: 12px; padding: 6px 12px; border-bottom: 1px solid var(--border); background: var(--clay-soft); color: var(--on-clay-soft); }
  .banner button { color: var(--text); }
  .grid { grid-row: 2; position: relative; overflow: auto; background: var(--bg); font: 12px/var(--row) var(--mono); font-variant-numeric: tabular-nums; overflow-anchor: none; user-select: none; }
  /* The active cell shows the focus. */
  .grid:has(.active):focus-visible { outline: none; }
  .grid:focus-visible { outline-offset: -2px; }
  .head { position: sticky; top: 0; z-index: 2; height: 32px; min-width: 100%; border-bottom: 1px solid var(--border); background: var(--surface); line-height: 32px; }
  .track { position: relative; }
  .row { position: absolute; left: 0; min-width: 100%; height: var(--row); border-bottom: 1px solid color-mix(in srgb, var(--border) 60%, transparent); contain: layout style; }
  .row:hover { background: var(--surface); }
  .number { position: sticky; left: 0; z-index: 1; display: inline-block; width: 60px; height: 100%; padding-right: 10px; border-right: 1px solid var(--border); background: var(--surface); color: var(--muted); font-size: 11px; text-align: right; vertical-align: top; }
  .row .number { cursor: default; }
  .cell { position: absolute; top: 0; height: 100%; padding: 0 10px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .right { text-align: right; }
  .default { color: var(--muted); }
  .added { background: var(--added); }
  .changed .cell.changed { background: var(--changed); }
  .removed { background: var(--removed) !important; }
  .removed .cell { text-decoration: line-through; }
  .failed { outline: 2px solid var(--danger); outline-offset: -2px; }
  .null { color: var(--muted); font-style: italic; }
  .loading::before { content: ""; display: inline-block; width: 60%; height: 7px; border-radius: 4px; background: var(--raised); }
  .selected { background: var(--selected); }
  .selected.null, .selected.default { color: var(--on-selected); }
  .active { outline: 1px solid var(--field); outline-offset: -1px; border-radius: 2px; }
  .grid:focus .active { outline: 2px solid var(--accent); outline-offset: -2px; }
  .head .cell { border-right: 1px solid var(--border); font-family: var(--sans); cursor: pointer; }
  .head .cell:hover { background: var(--raised); }
  .name { font-weight: 600; }
  .type { margin-left: 5px; color: var(--muted); font-size: 11px; }
  .arrow { margin-left: 4px; color: var(--accent); font-weight: 600; }
  .resize { position: absolute; top: 0; right: 0; width: 7px; height: 100%; cursor: col-resize; touch-action: none; }
  .resize:hover { background: var(--field); }
  .none { position: sticky; left: 0; padding: 20px; font: 13px/1.5 var(--sans); }
</style>
