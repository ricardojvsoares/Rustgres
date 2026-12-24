<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import { api, type Cell } from "../lib/api";
  import { app, report } from "../lib/app.svelte";
  import { PAGE } from "../lib/grid/pages";
  import { COMPACT_HEIGHT, isScaled, ROW_HEIGHT, rowAt, scrollFor, trackHeight } from "../lib/grid/scroll";
  import { copyText, displayText, isNumeric, toTsv } from "../lib/grid/text";
  import { openMenu, type MenuEntry } from "../lib/menu.svelte";
  import { preferences } from "../lib/preferences.svelte";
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

  const HEAD = 32;
  const GUTTER = 60;
  const CHAR = 7.3;
  const OVERSCAN = 4;
  const uid = $props.id();

  let box: HTMLDivElement;
  let height = $state(0);
  let width = $state(0);
  let scrollLeft = $state(0);
  /** The first visible row, with a fraction. */
  // svelte-ignore state_referenced_locally
  let first = $state(result.place?.first ?? 0);
  /** Where scrolling was last set from code, to tell those events from the user's. */
  let expected = NaN;

  // svelte-ignore state_referenced_locally
  let cursor = $state(result.place?.cursor ?? { row: 0, column: 0 });
  // svelte-ignore state_referenced_locally
  let anchor = $state({ ...cursor });
  let editing = $state<{ value: string | null; typed?: string } | null>(null);
  let opened = $state<{ column: string; typeName: string; value: string | null; incomplete: boolean } | null>(null);

  const editable = $derived(!!table?.editable);
  /** New rows come before the rows of the result. */
  const lead = $derived(table?.inserts.length ?? 0);
  const total = $derived((result.total ?? result.known) + lead);
  /** Until the end is known, one more page leaves room to scroll on. */
  const tracked = $derived(result.total === undefined && result.canPage ? total + PAGE : total);
  const viewport = $derived(Math.max(0, height - HEAD));
  const rowHeight = $derived(preferences.density === "compact" ? COMPACT_HEIGHT : ROW_HEIGHT);
  const scaled = $derived(isScaled(tracked, rowHeight));
  const show = (row: Cell, column: number) => displayText(row, result.columns[column]!.typeName, preferences);

  // svelte-ignore state_referenced_locally
  let measured = result.widths.length ? Infinity : result.rows.length;
  // svelte-ignore state_referenced_locally
  if (!result.widths.length) result.widths = measure();
  const widths = $derived(result.widths);
  const lefts = $derived.by(() => {
    let left = GUTTER;
    const edges = widths.map((w) => (left += w) - w);
    return [...edges, left];
  });

  function measure() {
    return result.columns.map((column, i) => {
      let longest = column.name.length + column.typeName.length + 1;
      for (const row of result.rows.slice(0, 100)) longest = Math.max(longest, show(row[i]!, i).length, 4);
      return Math.round(Math.min(400, longest * CHAR + 30));
    });
  }

  $effect(() => {
    // Column widths follow the first 100 rows as they arrive, then stay put.
    if (measured >= 100 || result.rows.length <= measured) return;
    measured = result.rows.length;
    result.widths = untrack(measure);
  });

  const range = (from: number, to: number) => Array.from({ length: Math.max(0, to - from) }, (_, i) => from + i);
  const visibleRows = $derived(
    range(Math.max(0, Math.floor(first) - OVERSCAN), Math.min(tracked, Math.ceil(first + viewport / rowHeight) + OVERSCAN)),
  );
  const visibleColumns = $derived(
    range(0, widths.length).filter((i) => lefts[i + 1]! > scrollLeft && lefts[i]! < scrollLeft + width + 100),
  );

  /** Where the track is scrolled to, given `first`. */
  const top = $derived(scrollFor(first, viewport, tracked, rowHeight));

  // The page number outside follows the rows in view.
  $effect(() => {
    result.top = Math.max(0, first - lead);
    result.shown = viewport / rowHeight;
  });

  // Rows of another height move everything.
  $effect(() => {
    void rowHeight;
    untrack(() => scrollTo(first));
  });

  $effect(() => {
    if (visibleRows.length && result.canPage) {
      const from = Math.max(0, visibleRows[0]! - lead);
      const to = Math.max(from, visibleRows.at(-1)! - lead);
      untrack(() => result.pages.ensure(from, to));
    }
  });

  function scrolled() {
    scrollLeft = box.scrollLeft;
    if (Math.abs(box.scrollTop - expected) < 1.5) return;
    expected = NaN;
    first = rowAt(box.scrollTop, viewport, tracked, rowHeight);
  }

  function scrollTo(row: number) {
    first = Math.min(Math.max(0, row), Math.max(0, tracked - viewport / rowHeight));
    // The track may have just grown, so wait for it.
    return tick().then(() => {
      box.scrollTop = top;
      expected = box.scrollTop;
    });
  }

  /** On a scaled track one pixel covers many rows, so the wheel moves by rows instead. */
  function wheel(event: WheelEvent) {
    if (!scaled || event.ctrlKey || event.shiftKey || !event.deltaY) return;
    event.preventDefault();
    const pixels = event.deltaMode === 1 ? event.deltaY * rowHeight : event.deltaMode === 2 ? event.deltaY * viewport : event.deltaY;
    scrollTo(first + pixels / rowHeight);
  }

  onMount(() => {
    box.addEventListener("wheel", wheel, { passive: false });
    result.grid = { goToEnd: () => goToEnd(), addRow, undo, goTo: (row) => report(goTo(row)),
      copyRow: () => report(copy({ rows: true })),
      focus: () => box.focus(),
      deleteRows: () => report(deleteRows()),
      setNull: () => report(setNull()),
      copy: () => report(copy()),
      view: () => report(open()),
      sort: (descending) => sortBy(cursor.column, descending),
    };
    if (result.place) void scrollTo(first);
    return () => {
      result.grid = undefined;
      result.place = { first, cursor: { ...cursor } };
    };
  });

  /** Puts a row at the top, loading it first when it is further than any so far. */
  async function goTo(row: number) {
    if (result.canPage && result.total === undefined && row >= result.known) {
      await result.pages.fetch(row, row);
      if (row >= result.known) await result.count(tab);
    }
    const target = Math.min(row, Math.max(0, total - 1));
    await scrollTo(target);
    move(target, cursor.column, false);
  }

  async function goToEnd(column = cursor.column) {
    await result.settled;
    if (result.total === undefined) await result.count(tab);
    move(total - 1, column, false);
    box.focus();
  }

  function move(row: number, column: number, extend: boolean) {
    row = Math.max(0, Math.min(total - 1, row));
    column = Math.max(0, Math.min(result.columns.length - 1, column));
    cursor = { row, column };
    if (!extend) anchor = { row, column };
    const shown = viewport / rowHeight;
    if (row < first) scrollTo(row);
    else if (row + 1 > first + shown) scrollTo(row + 1 - shown);
    const left = lefts[column] ?? 0;
    const right = lefts[column + 1] ?? left;
    if (left - GUTTER < box.scrollLeft) box.scrollLeft = left - GUTTER;
    else if (right > box.scrollLeft + width) box.scrollLeft = Math.min(right - width, left - GUTTER);
  }

  function keys(event: KeyboardEvent) {
    if (event.target !== box) return;
    const { row, column } = cursor;
    const control = event.ctrlKey || event.metaKey;
    // The way to the end waits for the rows. Every other key needs one that is there.
    if (!total && !(control && event.key === "End")) return;
    const page = Math.max(1, Math.floor(viewport / rowHeight) - 1);
    const extend = event.shiftKey;
    const key = event.key;
    if (editable && change(event)) return event.preventDefault();
    if (key === "ContextMenu" || (key === "F10" && event.shiftKey)) {
      event.preventDefault();
      return cellMenu(document.getElementById(`${uid}-${row}-${column}`) ?? box);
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

  /** The value in the database. */
  const stored = (row: number, column: number) => (row < lead ? undefined : result.row(row - lead)?.[column]);

  async function edit(typed?: string) {
    const { row, column } = cursor;
    if (!total || table!.state(result, row) === "removed" || !writable(column)) return;
    if (row >= lead && !result.row(row - lead)) return;
    if (typed !== undefined) {
      editing = { value: null, typed };
      return;
    }
    const { value, incomplete } = await fullValue(row, column);
    if (incomplete) app.notice = "This value cannot be read in full any more. Reload the table to edit it.";
    else if (mixedLineEndings(value)) app.notice = "This value mixes line endings, and editing it here would change them. Use SQL instead.";
    else if (cursor.row === row && cursor.column === column) editing = { value };
  }

  function edited(value: string | undefined, to: "down" | "right" | "left" | "stay") {
    const { row, column } = cursor;
    editing = null;
    if (value !== undefined) table!.set(result, row, column, value, stored(row, column));
    if (to === "down" && row + 1 < total && row >= lead) move(row + 1, column, false);
    if (to === "right") move(row, column + 1, false);
    if (to === "left") move(row, column - 1, false);
    if (to !== "stay") box.focus();
    // Keep the focus where a click moved it, but do not lose it with the editor.
    else if (document.activeElement === document.body) box.focus();
  }

  /** Loads every selected row. Says why and returns nothing when the selection cannot be changed. */
  async function wholeSelection() {
    if (!total) return;
    const { top, bottom, left, right } = selection;
    if (bottom - top >= 10_000) {
      app.notice = "Change up to 10,000 rows at a time, or use SQL.";
      return;
    }
    if (await loadRows(top, bottom, "Nothing was changed")) return { top, bottom, left, right };
  }

  /** Loads some rows. When one of them cannot be had, says what that means and returns false. */
  async function loadRows(top: number, bottom: number, otherwise: string): Promise<boolean> {
    const before = lead;
    if (result.canPage && bottom >= before) await result.pages.fetch(Math.max(0, top - before), bottom - before);
    // Meanwhile the rows may have moved, or been loaded again.
    if (lead !== before || tab.shown !== result) {
      app.notice = `${otherwise}, because the rows changed meanwhile.`;
      return false;
    }
    for (let row = Math.max(top, lead); row <= bottom; row++) {
      if (!result.row(row - lead)) {
        app.notice = `${otherwise}, because some of the selected rows could not be loaded.`;
        return false;
      }
    }
    return true;
  }

  async function setNull() {
    const chosen = await wholeSelection();
    if (!chosen) return;
    const columns = range(chosen.left, chosen.right + 1);
    if (!columns.every(writable)) return;
    table!.setNull(result, chosen.top, chosen.bottom, columns);
    box.focus();
  }

  function addRow() {
    table!.add();
    const column = table!.meta!.columns.findIndex((c) => c.writable);
    void tick().then(() => {
      move(lead - 1, Math.max(0, column), false);
      box.focus();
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
      if (total) move(cursor.row, cursor.column, false);
      box.focus();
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

  async function fullValue(row: number, column: number): Promise<{ value: string | null; incomplete: boolean }> {
    const staged = table?.value(result, row, column);
    if (staged !== undefined) return { value: staged, incomplete: false };
    const cell = stored(row, column) ?? null;
    if (cell === null || typeof cell === "string") return { value: cell, incomplete: false };
    if (!result.canOpenCells) return { value: cell.short, incomplete: true };
    const { value } = await api<{ value: string | null }>(
      "GET",
      `/tabs/${tab.id}/results/${result.resultId}/cell?row=${row - lead}&column=${column}`,
    );
    return { value, incomplete: false };
  }

  async function open() {
    const column = result.columns[cursor.column];
    if (!column || (cursor.row >= lead && !result.row(cursor.row - lead))) return;
    opened = { column: column.name, typeName: column.typeName, ...(await fullValue(cursor.row, cursor.column)) };
  }

  async function copy({ rows: whole = false, headers = false } = {}) {
    if (!total) return;
    const { top, bottom } = selection;
    const [left, right] = whole ? [0, result.columns.length - 1] : [selection.left, selection.right];
    if (bottom - top >= 10_000) {
      app.notice = "Copy up to 10,000 rows at a time, or export the result.";
      return;
    }
    if (!(await loadRows(top, bottom, "Nothing was copied"))) return;
    if (top === bottom && left === right && !headers) {
      const { value, incomplete } = await fullValue(top, left);
      if (incomplete) app.notice = "Only the start of this value was available to copy.";
      return copyText(value ?? "");
    }
    // A cell that is staged as NULL has a value: it is not one without a change.
    const current = (row: number, column: number): Cell => {
      const staged = table?.value(result, row, column);
      return staged === undefined ? (stored(row, column) ?? null) : staged;
    };
    const rows: Cell[][] = [];
    for (let row = top; row <= bottom; row++) {
      rows.push(range(left, right + 1).map((column) => current(row, column)));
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
    if (!info || !total) return;
    const cell = stored(row, column);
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
    if (editable) {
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
    if (row >= total) return;
    event.preventDefault();
    box.focus();
    if (!isSelected(row, column)) move(row, column, false);
    cellMenu({ x: event.clientX, y: event.clientY });
  }

  /** Selects a whole row, or all from the cursor to it with Shift. */
  function pressRow(event: PointerEvent, row: number) {
    if (event.button !== 0 || row >= total) return;
    box.focus();
    cursor = { row, column: 0 };
    anchor = { row: event.shiftKey ? anchor.row : row, column: result.columns.length - 1 };
  }

  function press(event: PointerEvent, row: number, column: number) {
    if (event.button !== 0) return;
    // Leaving the editor keeps its value, so do that before the cursor moves.
    box.focus();
    move(row, column, event.shiftKey);
  }

  function resize(event: PointerEvent, column: number) {
    event.preventDefault();
    event.stopPropagation();
    const handle = event.currentTarget as HTMLElement;
    const start = event.clientX - widths[column]!;
    handle.setPointerCapture(event.pointerId);
    handle.onpointermove = (e) => (result.widths[column] = Math.max(40, e.clientX - start));
    handle.onpointerup = () => (handle.onpointermove = handle.onpointerup = null);
  }

  function closeValue() {
    opened = null;
    box.focus();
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
    bind:this={box}
    bind:clientHeight={height}
    bind:clientWidth={width}
    class="grid"
    style:--row="{rowHeight}px"
    role="grid"
    tabindex="0"
    aria-label="Rows"
    aria-rowcount={result.total === undefined ? -1 : result.total + 1}
    aria-colcount={result.columns.length + 1}
    aria-multiselectable="true"
    aria-activedescendant={total && result.columns.length ? `${uid}-${cursor.row}-${cursor.column}` : undefined}
    onscroll={scrolled}
    onkeydown={keys}
  >
    <div class="head" role="row" aria-rowindex={1} style:width="{lefts.at(-1)}px">
      <span class="number" role="columnheader" aria-label="Row number"></span>
      {#each visibleColumns as i (i)}
        <!-- The grid handles the keys: Alt+Up and Alt+Down sort. -->
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_interactive_supports_focus -->
        <span
          class={["cell", { right: isNumeric(result.columns[i]!.typeName) }]}
          role="columnheader"
          aria-colindex={i + 2}
          aria-sort={sorted(i) ? (sorted(i)!.descending ? "descending" : "ascending") : undefined}
          onclick={() => sortBy(i)}
          style:left="{lefts[i]}px"
          style:width="{widths[i]}px"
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
    <div class="track" style:height="{trackHeight(tracked, rowHeight)}px" style:width="{lefts.at(-1)}px">
      {#each visibleRows as r (r)}
        {@render line(r)}
      {/each}
      {#if editing}
        {#key editing}
          <CellEditor
            {...editing}
            left={lefts[cursor.column]!}
            top={top + (cursor.row - first) * rowHeight}
            height={rowHeight}
            width={widths[cursor.column]!}
            done={edited}
          />
        {/key}
      {/if}
    </div>
    {#if !total && result.end && !lead}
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
    style:top="{top + (r - first) * rowHeight}px"
    style:width="{lefts.at(-1)}px"
  >
    <!-- Shift with the arrow keys selects as well. -->
    <!-- svelte-ignore a11y_interactive_supports_focus -->
    <span class="number" role="rowheader" onpointerdown={(event) => pressRow(event, r)}>{state ? { added: "new", changed: "edited", removed: "deleted" }[state] : r < total ? (r - lead + 1).toLocaleString("en") : ""}</span>
    {#each visibleColumns as i (i)}
      {@render value(r, i, (void result.version, stored(r, i)), table?.value(result, r, i))}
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
      loading: cell === undefined && r >= lead,
      default: cell === undefined && r < lead,
      changed: staged !== undefined,
      selected: isSelected(r, i),
      active: cursor.row === r && cursor.column === i,
    }]}
    role="gridcell"
    aria-colindex={i + 2}
    aria-selected={isSelected(r, i)}
    style:left="{lefts[i]}px"
    style:width="{widths[i]}px"
    onpointerdown={(event) => press(event, r, i)}
    onpointerenter={(event) => event.buttons === 1 && move(r, i, true)}
    oncontextmenu={(event) => rightClick(event, r, i)}
    ondblclick={() => report(editable ? edit() : open())}>{cell === undefined ? (r < lead ? "default" : "") : show(cell, i).slice(0, 300)}</span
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
