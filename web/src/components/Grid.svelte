<script lang="ts">
  import { onMount, tick } from "svelte";
  import type { Cell } from "../lib/api";
  import { app, report } from "../lib/app.svelte";
  import { Cells, type Shown } from "../lib/grid/cells.svelte";
  import { Columns } from "../lib/grid/columns.svelte";
  import { range, trackHeight } from "../lib/grid/scroll";
  import { copyText, isNumeric, toTsv } from "../lib/grid/text";
  import { Viewport } from "../lib/grid/viewport.svelte";
  import { openMenu, type MenuEntry } from "../lib/menu.svelte";
  import type { Table } from "../lib/table.svelte";
  import type { Result } from "../lib/result.svelte";
  import type { Tab } from "../lib/tab.svelte";
  import CellEditor, { mixedLineEndings } from "./CellEditor.svelte";
  import CellView from "./CellView.svelte";

  interface Props {
    tab: Tab;
    result: Result;
    /** Set when the rows come from a table tab, which can sort and may edit them. */
    table?: Table;
  }
  let { tab, result, table }: Props = $props();

  const uid = $props.id();

  const shown: Shown = {
    get tab() { return tab; },
    get result() { return result; },
    get table() { return table; },
  };
  const cells = new Cells(shown);
  const columns = new Columns(shown, cells);
  const view = new Viewport(shown, cells, columns);

  // svelte-ignore state_referenced_locally
  let cursor = $state(result.place?.cursor ?? { row: 0, column: 0 });
  // svelte-ignore state_referenced_locally
  let anchor = $state({ ...cursor });
  let editing = $state<{ value: string | null; typed?: string } | null>(null);
  let opened = $state<{ column: string; typeName: string; value: string | null; incomplete: boolean } | null>(null);

  onMount(() => {
    view.box.addEventListener("wheel", (event) => view.wheel(event), { passive: false });
    result.grid = { goToEnd: () => goToEnd(), addRow, undo, goTo: (row) => report(goTo(row)),
      copyRow: () => report(copy({ rows: true })),
      focus: () => view.box.focus(),
      deleteRows: () => report(deleteRows()),
      setNull: () => report(setNull()),
      copy: () => report(copy()),
      view: () => report(open()),
      sort: (descending) => sortBy(cursor.column, descending),
    };
    if (result.place) void view.scrollTo(view.first);
    return () => {
      result.grid = undefined;
      result.place = { first: view.first, cursor: { ...cursor } };
    };
  });

  /** Puts a row at the top, loading it first when it is further than any so far. */
  async function goTo(row: number) {
    if (result.canPage && result.total === undefined && row >= result.known) {
      await result.pages.fetch(row, row);
      if (row >= result.known) await result.count(tab);
    }
    const target = Math.min(row, Math.max(0, cells.total - 1));
    await view.scrollTo(target);
    move(target, cursor.column, false);
  }

  async function goToEnd(column = cursor.column) {
    await result.settled;
    if (result.total === undefined) await result.count(tab);
    move(cells.total - 1, column, false);
    view.box.focus();
  }

  function move(row: number, column: number, extend: boolean) {
    row = Math.max(0, Math.min(cells.total - 1, row));
    column = Math.max(0, Math.min(result.columns.length - 1, column));
    cursor = { row, column };
    if (!extend) anchor = { row, column };
    view.reveal(row, column);
  }

  function keys(event: KeyboardEvent) {
    if (event.target !== view.box) return;
    const { row, column } = cursor;
    const control = event.ctrlKey || event.metaKey;
    // The way to the end waits for the rows. Every other key needs one that is there.
    if (!cells.total && !(control && event.key === "End")) return;
    const page = Math.max(1, Math.floor(view.fitting) - 1);
    const extend = event.shiftKey;
    const key = event.key;
    if (cells.editable && change(event)) return event.preventDefault();
    if (key === "ContextMenu" || (key === "F10" && event.shiftKey)) {
      event.preventDefault();
      return cellMenu(document.getElementById(`${uid}-${row}-${column}`) ?? view.box);
    }
    if (event.altKey && (key === "ArrowUp" || key === "ArrowDown")) {
      event.preventDefault();
      return sortBy(column, key === "ArrowDown");
    }
    if (control && key.toLowerCase() === "c") report(copy());
    else if (control && key === "End") report(goToEnd(result.columns.length - 1));
    else if (control && key === "Home") move(0, 0, extend);
    else if (key === "ArrowUp") move(row - 1, column, extend);
    else if (key === "ArrowDown") move(row + 1, column, extend);
    else if (key === "ArrowLeft") move(row, column - 1, extend);
    else if (key === "ArrowRight") move(row, column + 1, extend);
    else if (key === "PageUp") move(row - page, column, extend);
    else if (key === "PageDown") move(row + page, column, extend);
    else if (key === "Home") move(row, 0, extend);
    else if (key === "End") move(row, result.columns.length - 1, extend);
    else if (key === "Enter" || key === " ") report(open());
    else return;
    event.preventDefault();
  }

  /** Keys that edit. Returns whether the key was one of them. */
  function change(event: KeyboardEvent): boolean {
    const { key } = event;
    const control = event.ctrlKey || event.metaKey;
    if (control && key === "Backspace") report(setNull());
    else if (control && key === "Delete") report(deleteRows());
    else if (control && key.toLowerCase() === "z") undo();
    else if (control || event.altKey) return false;
    else if (key === "Enter" || key === "F2") report(edit());
    else if (key.length === 1 && key !== " ") report(edit(key));
    else return false;
    return true;
  }

  /** The direction a query's result is sorted in by this column. */
  const sorted = (column: number) =>
    table
      ? table.sort?.column === result.columns[column]!.name ? table.sort : undefined
      : result.refinement.sort.find((sort) => sort.column === column);

  function sortBy(column: number, descending?: boolean) {
    if (!table) {
      const now = sorted(column);
      const next = descending ?? !!now;
      // The third click, or the same direction again, goes back to the query's own order.
      const off = now && (descending === undefined ? now.descending : now.descending === descending);
      return report(tab.refine(result, { ...result.refinement, sort: off ? [] : [{ column, descending: next }] }));
    }
    const name = result.columns[column]!.name;
    const same = table.sort?.column === name && table.sort.descending === descending;
    if (descending === undefined) report(table.nextSort(name));
    else report(table.reload({ sort: same ? null : { column: name, descending } }));
  }

  /** Whether this column may be written. Says so when it may not. */
  function writable(column: number): boolean {
    const meta = table?.column(column);
    if (meta?.writable) return true;
    app.notice = `Postgres sets the column ${meta?.name} itself.`;
    return false;
  }

  /** Follows the version, because rows arrive after they are first drawn. */
  const rowState = (row: number) => (void result.version, table?.state(result, row));

  async function edit(typed?: string) {
    const { row, column } = cursor;
    if (!cells.total || table!.state(result, row) === "removed" || !writable(column)) return;
    if (!cells.has(row)) return;
    if (typed !== undefined) {
      editing = { value: null, typed };
      return;
    }
    const { value, incomplete } = await cells.full(row, column);
    if (incomplete) app.notice = "This value cannot be read in full any more. Reload the table to edit it.";
    else if (mixedLineEndings(value)) app.notice = "This value mixes line endings, and editing it here would change them. Use SQL instead.";
    else if (cursor.row === row && cursor.column === column) editing = { value };
  }

  function edited(value: string | undefined, to: "down" | "right" | "left" | "stay") {
    const { row, column } = cursor;
    editing = null;
    if (value !== undefined) table!.set(result, row, column, value, cells.stored(row, column));
    if (to === "down" && row + 1 < cells.total && row >= cells.lead) move(row + 1, column, false);
    if (to === "right") move(row, column + 1, false);
    if (to === "left") move(row, column - 1, false);
    if (to !== "stay") view.box.focus();
    // Keep the focus where a click moved it, but do not lose it with the editor.
    else if (document.activeElement === document.body) view.box.focus();
  }

  /** Loads every selected row. Says why and returns nothing when the selection cannot be changed. */
  async function wholeSelection() {
    if (!cells.total) return;
    const { top, bottom, left, right } = selection;
    if (bottom - top >= 10_000) {
      app.notice = "Change up to 10,000 rows at a time, or use SQL.";
      return;
    }
    if (await cells.load(top, bottom, "Nothing was changed")) return { top, bottom, left, right };
  }

  async function setNull() {
    const chosen = await wholeSelection();
    if (!chosen) return;
    const chosenColumns = range(chosen.left, chosen.right + 1);
    if (!chosenColumns.every(writable)) return;
    table!.setNull(result, chosen.top, chosen.bottom, chosenColumns);
    view.box.focus();
  }

  function addRow() {
    table!.add();
    const column = table!.meta!.columns.findIndex((c) => c.writable);
    void tick().then(() => {
      move(cells.lead - 1, Math.max(0, column), false);
      view.box.focus();
    });
  }

  async function deleteRows() {
    const chosen = await wholeSelection();
    if (!chosen) return;
    table!.remove(result, chosen.top, chosen.bottom);
    stay();
  }

  function undo() {
    table!.undo(result, cursor.row, cursor.column);
    stay();
  }

  /** Keeps the cursor on a row that exists. */
  function stay() {
    void tick().then(() => {
      if (cells.total) move(cursor.row, cursor.column, false);
      view.box.focus();
    });
  }

  const selection = $derived({
    top: Math.min(cursor.row, anchor.row),
    bottom: Math.max(cursor.row, anchor.row),
    left: Math.min(cursor.column, anchor.column),
    right: Math.max(cursor.column, anchor.column),
  });
  const isSelected = (row: number, column: number) =>
    row >= selection.top && row <= selection.bottom && column >= selection.left && column <= selection.right;

  async function open() {
    const column = result.columns[cursor.column];
    if (!column || !cells.has(cursor.row)) return;
    opened = { column: column.name, typeName: column.typeName, ...(await cells.full(cursor.row, cursor.column)) };
  }

  async function copy({ rows: whole = false, headers = false } = {}) {
    if (!cells.total) return;
    const { top, bottom } = selection;
    const [left, right] = whole ? [0, result.columns.length - 1] : [selection.left, selection.right];
    if (bottom - top >= 10_000) {
      app.notice = "Copy up to 10,000 rows at a time, or export the result.";
      return;
    }
    if (!(await cells.load(top, bottom, "Nothing was copied"))) return;
    if (top === bottom && left === right && !headers) {
      const { value, incomplete } = await cells.full(top, left);
      if (incomplete) app.notice = "Only the start of this value was available to copy.";
      return copyText(value ?? "");
    }
    const rows: Cell[][] = [];
    for (let row = top; row <= bottom; row++) {
      rows.push(range(left, right + 1).map((column) => cells.current(row, column)));
    }
    if (rows.flat().some((cell) => cell !== null && typeof cell === "object")) {
      app.notice = "Long values were copied only in part. Copy them one at a time, or export the result.";
    }
    if (headers) rows.unshift(range(left, right + 1).map((column) => result.columns[column]!.name));
    await copyText(toTsv(rows));
  }

  function cellMenu(at: { x: number; y: number } | Element) {
    const { row, column } = cursor;
    const info = result.columns[column];
    if (!info || !cells.total) return;
    const cell = cells.stored(row, column);
    const many = selection.top !== selection.bottom || selection.left !== selection.right;
    const entries: MenuEntry[] = [
      { label: many ? "Copy cells" : "Copy cell", icon: "copy", shortcut: "Ctrl+C", run: () => report(copy()) },
      { label: selection.top === selection.bottom ? "Copy row" : "Copy rows", icon: "rows", run: () => report(copy({ rows: true })) },
      { label: selection.top === selection.bottom ? "Copy row with headers" : "Copy rows with headers", run: () => report(copy({ rows: true, headers: true })) },
      { label: "View value", icon: "open", shortcut: "Space", run: () => report(open()) },
      null,
      { label: "Sort ascending", shortcut: "Alt+Up", run: () => sortBy(column, false) },
      { label: "Sort descending", shortcut: "Alt+Down", run: () => sortBy(column, true) },
    ];
    if (!table && (cell === null || typeof cell === "string")) {
      const filter = { column, op: cell === null ? ("isNull" as const) : ("equals" as const), value: cell };
      const { filters } = result.refinement;
      entries.push({
        label: "Filter by this value", icon: "filter",
        run: () => report(tab.refine(result, { ...result.refinement, filters: [...filters, filter] })),
      });
    }
    if (cells.editable) {
      entries.push(
        null,
        { label: "Edit value", icon: "edit", shortcut: "F2", run: () => report(edit()) },
        { label: "Set NULL", icon: "ban", run: () => report(setNull()) },
        { label: "Delete row", icon: "trash", danger: true, run: () => report(deleteRows()) },
      );
    }
    openMenu(at, info.name, entries, info.typeName);
  }

  function rightClick(event: MouseEvent, row: number, column: number) {
    if (row >= cells.total) return;
    event.preventDefault();
    view.box.focus();
    if (!isSelected(row, column)) move(row, column, false);
    cellMenu({ x: event.clientX, y: event.clientY });
  }

  /** Selects a whole row, or all from the cursor to it with Shift. */
  function pressRow(event: PointerEvent, row: number) {
    if (event.button !== 0 || row >= cells.total) return;
    view.box.focus();
    cursor = { row, column: 0 };
    anchor = { row: event.shiftKey ? anchor.row : row, column: result.columns.length - 1 };
  }

  function press(event: PointerEvent, row: number, column: number) {
    if (event.button !== 0) return;
    // Leaving the editor keeps its value, so do that before the cursor moves.
    view.box.focus();
    move(row, column, event.shiftKey);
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
    opened = null;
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
    aria-activedescendant={cells.total && result.columns.length ? `${uid}-${cursor.row}-${cursor.column}` : undefined}
    onscroll={() => view.scrolled()}
    onkeydown={keys}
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
          aria-sort={sorted(i) ? (sorted(i)!.descending ? "descending" : "ascending") : undefined}
          onclick={() => sortBy(i)}
          style:left="{columns.lefts[i]}px"
          style:width="{columns.widths[i]}px"
          title="{result.columns[i]!.name} ({result.columns[i]!.typeName}).{" "}Click to sort, or press Alt+Up or Alt+Down."
        >
          <span class="name">{result.columns[i]!.name}</span>
          <span class="type">{result.columns[i]!.typeName}</span>
          {#if sorted(i)}<span class="arrow" aria-hidden="true">{sorted(i)!.descending ? "↓" : "↑"}</span>{/if}
          <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
          <span class="resize" aria-hidden="true" onclick={(event) => event.stopPropagation()} onpointerdown={(event) => resize(event, i)}></span>
        </span>
      {/each}
    </div>
    <div class="track" style:height="{trackHeight(cells.tracked, view.rowHeight)}px" style:width="{columns.lefts.at(-1)}px">
      {#each view.rows as r (r)}
        {@render line(r)}
      {/each}
      {#if editing}
        {#key editing}
          <CellEditor
            {...editing}
            left={columns.lefts[cursor.column]!}
            top={view.top + (cursor.row - view.first) * view.rowHeight}
            height={view.rowHeight}
            width={columns.widths[cursor.column]!}
            done={edited}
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
    id="{uid}-{r}-{i}"
    class={["cell", {
      right: isNumeric(result.columns[i]!.typeName),
      null: cell === null,
      loading: cell === undefined && r >= cells.lead,
      default: cell === undefined && r < cells.lead,
      changed: staged !== undefined,
      selected: isSelected(r, i),
      active: cursor.row === r && cursor.column === i,
    }]}
    role="gridcell"
    aria-colindex={i + 2}
    aria-selected={isSelected(r, i)}
    style:left="{columns.lefts[i]}px"
    style:width="{columns.widths[i]}px"
    onpointerdown={(event) => press(event, r, i)}
    onpointerenter={(event) => event.buttons === 1 && move(r, i, true)}
    oncontextmenu={(event) => rightClick(event, r, i)}
    ondblclick={() => report(cells.editable ? edit() : open())}>{cell === undefined ? (r < cells.lead ? "default" : "") : cells.text(cell, i).slice(0, 300)}</span
  >
{/snippet}

{#if opened}<CellView {...opened} closed={closeValue} />{/if}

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
