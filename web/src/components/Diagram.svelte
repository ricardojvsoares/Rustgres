<script lang="ts" module>
  import { ICONS } from "../lib/icons";
  const KEY = ICONS.key;
  const LINK = ICONS.link;
</script>

<script lang="ts">
  import { onMount } from "svelte";
  import { api, errorText } from "../lib/api";
  import { report } from "../lib/app.svelte";
  import {
    arrange, bounds, connect, fit, HEAD, heightOf, readSaved, ROW, SCALE, WIDTH,
    type Key, type Places, type Table,
  } from "../lib/diagram";
  import { resting } from "../lib/focus.svelte";
  import { readSetting, saveSoon } from "../lib/settings";
  import type { Tab, View } from "../lib/tab.svelte";
  import DiagramTables from "./DiagramTables.svelte";
  import Empty from "./Empty.svelte";
  import Icon from "./Icon.svelte";

  let { tab, view }: { tab: Tab; view: View } = $props();

  /** Below this size only the names can be read, so only they are drawn. */
  const DETAIL = 0.4;

  // The tab is made anew for another schema.
  // svelte-ignore state_referenced_locally
  const { connectionId } = tab;
  // svelte-ignore state_referenced_locally
  const schema = view.kind === "diagram" ? view.schema : "";
  const setting = `diagram.${connectionId}.${schema}`;

  let all = $state.raw<{ oid: number; name: string }[]>([]);
  let tables = $state.raw<Table[]>();
  let keys = $state.raw<Key[]>([]);
  let places = $state<Places>({});
  let chosen = $state.raw<number[]>([]);
  let choosing = $state(false);
  let loading = $state(true);
  let error = $state<string>();
  /** The table pointed at or focused. Its keys stand out. */
  let near = $state<number>();

  let width = $state(0);
  let height = $state(0);
  let eye = $state({ x: 0, y: 0, scale: 1 });
  let canvas = $state<SVGSVGElement>();
  let fitted = false;

  const lines = $derived(
    keys.flatMap((key) => {
      const line = connect(key, tables ?? [], places);
      return line ? [{ key, ...line }] : [];
    }),
  );
  const nameOf = (oid: number) => tables?.find((table) => table.oid === oid)?.name;
  const describe = (key: Key) =>
    `${nameOf(key.from)}.${key.fromColumns.join(", ")} refers to ${nameOf(key.to)}.${key.toColumns.join(", ")}, ` +
    `${key.unique ? "one" : "many"} to one${key.optional ? ", optional" : ""}`;

  async function load() {
    loading = true;
    error = undefined;
    try {
      const query = new URLSearchParams({ schema, ...(chosen.length ? { tables: chosen.join(",") } : {}) });
      const found = await api<{ all: typeof all; tables: Table[]; keys: Key[] }>("GET", `/connections/${connectionId}/catalog/diagram?${query}`);
      ({ all, tables, keys } = found);
      // Tables that were placed before stay there, unless there are new ones to fit in.
      if (tables.some((table) => !places[table.oid])) places = arrange(tables, keys);
      if (!tables.length && all.length) choosing = true;
      fitted = false;
    } catch (e) {
      error = errorText(e);
    } finally {
      loading = false;
    }
  }

  onMount(async () => {
    try {
      ({ places, tables: chosen } = readSaved(await readSetting(setting)));
    } catch {
      // The tables are arranged anew.
    }
    await load();
  });

  function showAll() {
    if (tables?.length && width && height) eye = fit(bounds(tables, places), width, height);
  }
  // The first look shows everything, once the size of the window is known.
  $effect(() => {
    if (fitted || !tables?.length || !width || !height) return;
    fitted = true;
    showAll();
  });

  const save = () => saveSoon(setting, () => JSON.stringify({ places, tables: chosen }));

  function again() {
    places = arrange(tables ?? [], keys);
    showAll();
    save();
  }

  /** Changes the size around a point, by default the middle. */
  function zoom(factor: number, x = width / 2, y = height / 2) {
    const scale = Math.min(SCALE.most, Math.max(SCALE.least, eye.scale * factor));
    const change = scale / eye.scale;
    eye = { scale, x: x - (x - eye.x) * change, y: y - (y - eye.y) * change };
  }

  // Svelte's own wheel listeners cannot keep the browser from zooming the page.
  $effect(() => {
    const target = canvas;
    if (!target) return;
    const wheel = (event: WheelEvent) => {
      event.preventDefault();
      const unit = event.deltaMode === 1 ? 16 : 1;
      if (event.ctrlKey || event.metaKey) {
        const box = target.getBoundingClientRect();
        zoom(Math.exp(-event.deltaY * unit * 0.002), event.clientX - box.left, event.clientY - box.top);
      } else {
        const [dx, dy] = event.shiftKey ? [event.deltaY, event.deltaX] : [event.deltaX, event.deltaY];
        eye = { ...eye, x: eye.x - dx * unit, y: eye.y - dy * unit };
      }
    };
    target.addEventListener("wheel", wheel, { passive: false });
    return () => target.removeEventListener("wheel", wheel);
  });

  /** What is being dragged: a table, or the whole view. */
  let drag: { oid?: number; x: number; y: number; from: { x: number; y: number }; moved: boolean } | undefined;

  function press(event: PointerEvent, oid?: number) {
    if (event.button !== 0) return;
    event.stopPropagation();
    canvas!.setPointerCapture(event.pointerId);
    const from = oid === undefined ? eye : places[oid]!;
    drag = { oid, x: event.clientX, y: event.clientY, from: { x: from.x, y: from.y }, moved: false };
  }

  function move(event: PointerEvent) {
    if (!drag) return;
    const [dx, dy] = [event.clientX - drag.x, event.clientY - drag.y];
    drag.moved ||= Math.abs(dx) + Math.abs(dy) > 3;
    if (!drag.moved) return;
    if (drag.oid === undefined) eye = { ...eye, x: drag.from.x + dx, y: drag.from.y + dy };
    else places[drag.oid] = { x: Math.round(drag.from.x + dx / eye.scale), y: Math.round(drag.from.y + dy / eye.scale) };
  }

  function drop() {
    if (drag?.moved && drag.oid !== undefined) save();
    drag = undefined;
  }

  const ARROWS: Record<string, [number, number]> = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };

  /** Arrow keys move the focused table, or else the view. */
  function key(event: KeyboardEvent, oid?: number) {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    const arrow = ARROWS[event.key];
    if (arrow && oid !== undefined) {
      const { x, y } = places[oid]!;
      places[oid] = { x: x + arrow[0] * 20, y: y + arrow[1] * 20 };
      save();
    } else if (arrow) eye = { ...eye, x: eye.x - arrow[0] * 60, y: eye.y - arrow[1] * 60 };
    else if (event.key === "+" || event.key === "=") zoom(1.25);
    else if (event.key === "-") zoom(0.8);
    else if (event.key === "0") showAll();
    else return;
    event.preventDefault();
    event.stopPropagation();
  }

  function choose(list: number[]) {
    choosing = false;
    // Choosing every table means all of them, also those made later.
    chosen = list.length === all.length ? [] : list;
    save();
    report(load());
  }

  const clip = (text: string, most: number) => (text.length > most ? `${text.slice(0, most - 1)}…` : text);
</script>

<section aria-label="Diagram">
  <header>
    <h2>{schema}</h2>
    <span class="muted">{tables ? `${tables.length === all.length ? "" : `${tables.length} of `}${all.length} ${all.length === 1 ? "table" : "tables"}` : ""}</span>
    <span class="space"></span>
    <button class="quiet" disabled={!all.length} onclick={() => (choosing = true)}><Icon name="table" />Choose tables</button>
    <button class="quiet" disabled={!tables?.length} onclick={again}><Icon name="diagram" />Arrange again</button>
    <button class="icon" aria-label="Refresh diagram" title="Refresh diagram" {...resting(loading, () => report(load()))}><Icon name="refresh" /></button>
  </header>

  <div class="stage" bind:clientWidth={width} bind:clientHeight={height}>
    {#if error}
      <div class="message" role="alert"><p class="error">{error}</p><button onclick={() => report(load())}>Try again</button></div>
    {:else if tables && !all.length}
      <Empty icon="diagram" title="Nothing to draw">This schema has no tables.</Empty>
    {:else if tables && !tables.length}
      <Empty icon="diagram" title="{all.length} tables">Choose which of them to draw.</Empty>
    {:else if tables}
      <!-- The keys move the view, as the pointer does. -->
      <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
      <svg
        bind:this={canvas}
        tabindex="0"
        role="application"
        aria-label="Tables of {schema}. Arrow keys move the view, plus and minus zoom, 0 shows everything."
        onpointerdown={(event) => press(event)}
        onpointermove={move}
        onpointerup={drop}
        onpointercancel={drop}
        onkeydown={(event) => key(event)}
      >
        <defs>
          <marker id="one" viewBox="0 0 16 12" markerWidth="16" markerHeight="12" refX="16" refY="6" orient="auto-start-reverse" markerUnits="userSpaceOnUse">
            <path d="M9 1v10M5 1v10" />
          </marker>
          <marker id="maybe" viewBox="0 0 16 12" markerWidth="16" markerHeight="12" refX="16" refY="6" orient="auto-start-reverse" markerUnits="userSpaceOnUse">
            <path d="M11 1v10" /><circle cx="5" cy="6" r="3" />
          </marker>
          <marker id="many" viewBox="0 0 16 12" markerWidth="16" markerHeight="12" refX="16" refY="6" orient="auto-start-reverse" markerUnits="userSpaceOnUse">
            <path d="M16 1L6 6l10 5" />
          </marker>
        </defs>
        <g class="world" transform="translate({eye.x} {eye.y}) scale({eye.scale})">
          {#each lines as { key, path } (`${key.from}.${key.name}`)}
            <path
              class={["line", { near: near === key.from || near === key.to }]}
              role="img"
              aria-label={describe(key)}
              d={path}
              marker-start="url(#{key.unique ? 'one' : 'many'})"
              marker-end="url(#{key.optional ? 'maybe' : 'one'})"
            ><title>{describe(key)}</title></path>
          {/each}
          {#each tables as table (table.oid)}
            <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
            <g
              class={["table", { near: near === table.oid }]}
              role="group"
              aria-label={table.name}
              tabindex="0"
              transform="translate({places[table.oid]?.x ?? 0} {places[table.oid]?.y ?? 0})"
              onpointerdown={(event) => press(event, table.oid)}
              onpointerenter={() => (near = table.oid)}
              onpointerleave={() => (near = undefined)}
              onfocus={() => (near = table.oid)}
              onblur={() => (near = undefined)}
              onkeydown={(event) => key(event, table.oid)}
            >
              <title>{table.name}</title>
              <rect class="body" width={WIDTH} height={heightOf(table)} rx="10" />
              <path class="head" d="M0 {HEAD}V10a10 10 0 0110-10H{WIDTH - 10}a10 10 0 0110 10V{HEAD}z" />
              <text class="name" x="12" y="21">{clip(table.name, 28)}</text>
              {#if eye.scale >= DETAIL}
                {#each table.columns as column, i (column.name)}
                  <g transform="translate(0 {HEAD + i * ROW})">
                    {#if column.primary}
                      <g class="key" role="img" aria-label="Primary key" transform="translate(9 4) scale(0.85)"><path d={KEY} /></g>
                    {:else if column.foreign}
                      <g class="link" role="img" aria-label="Foreign key" transform="translate(9 4) scale(0.85)"><path d={LINK} /></g>
                    {/if}
                    <text class={{ strong: column.primary }} x="30" y="15">{clip(column.name, 17)}</text>
                    <text class="type" x={WIDTH - 10} y="15" text-anchor="end">{clip(column.typeName, 13)}{column.nullable ? "?" : ""}</text>
                    <title>{column.name} {column.typeName}{column.nullable ? "" : " not null"}{column.unique ? " unique" : ""}</title>
                  </g>
                {/each}
              {/if}
            </g>
          {/each}
        </g>
      </svg>
      <div class="zoom">
        <button class="icon" aria-label="Zoom out" title="Zoom out" onclick={() => zoom(0.8)}><Icon name="minus" /></button>
        <span role="status" aria-label="Zoom">{Math.round(eye.scale * 100)}%</span>
        <button class="icon" aria-label="Zoom in" title="Zoom in" onclick={() => zoom(1.25)}><Icon name="plus" /></button>
        <button class="icon" aria-label="Fit to window" title="Fit to window" onclick={showAll}><Icon name="fit" /></button>
      </div>
      <p class="legend muted">
        <span class="key"><Icon name="key" /></span>Primary key
        <span class="link"><Icon name="link" /></span>Foreign key
        <span>? May be NULL</span>
      </p>
    {:else}
      <p class="message muted">Loading…</p>
    {/if}
  </div>
</section>

{#if choosing}
  <DiagramTables {all} chosen={chosen.length ? chosen : (tables ?? []).map((table) => table.oid)} done={choose} closed={() => (choosing = false)} />
{/if}

<style>
  section { display: grid; grid-template-rows: auto minmax(0, 1fr); min-width: 0; min-height: 0; }
  header { display: flex; align-items: center; gap: 8px; height: 48px; padding: 0 12px 0 20px; border-bottom: 1px solid var(--border); white-space: nowrap; }
  .space { flex: 1; }
  .stage { position: relative; min-width: 0; min-height: 0; overflow: hidden; background: var(--surface); }
  svg[role="application"] { display: block; width: 100%; height: 100%; cursor: grab; touch-action: none; user-select: none; }
  svg[role="application"]:active { cursor: grabbing; }
  svg[role="application"]:focus-visible { outline-offset: -2px; }
  .message { display: grid; justify-items: start; gap: 8px; padding: 16px 20px; }
  .table { cursor: move; outline: none; }
  .body { fill: var(--bg); stroke: var(--field); stroke-width: 1; }
  .head { fill: var(--selected); }
  .table.near .body { stroke: var(--accent); stroke-width: 2; }
  text { fill: var(--text); font: 12px var(--sans); }
  .name { fill: var(--on-selected); font-weight: 600; font-size: 13px; }
  .strong { font-weight: 600; }
  .type { fill: var(--muted); font: 11px var(--mono); }
  .key { color: var(--warning-text); }
  .link { color: var(--accent); }
  g.key, g.link { fill: none; stroke: currentColor; stroke-width: 1.5; stroke-linecap: round; stroke-linejoin: round; }
  .line { fill: none; stroke: var(--field); stroke-width: 1.4; }
  .line.near { stroke: var(--accent); stroke-width: 2.2; }
  marker path, marker circle { fill: var(--surface); stroke: context-stroke; stroke-width: 1.4; }
  marker path { fill: none; }
  .zoom { position: absolute; right: 14px; bottom: 14px; display: flex; align-items: center; padding: 3px; border: 1px solid var(--border); border-radius: 10px; background: var(--popover); box-shadow: var(--shadow); }
  .zoom span { min-width: 44px; font-size: 12px; font-variant-numeric: tabular-nums; text-align: center; }
  .legend { position: absolute; left: 14px; bottom: 14px; display: flex; align-items: center; gap: 6px; padding: 5px 10px; border: 1px solid var(--border); border-radius: 8px; background: var(--popover); font-size: 11px; pointer-events: none; }
  .legend span { display: grid; }
  .legend span:not(:first-child) { margin-left: 8px; }
  .legend :global(svg) { width: 12px; }
</style>
