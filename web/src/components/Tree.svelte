<script lang="ts">
  import { untrack } from "svelte";
  import { app, currentConnection } from "../lib/app.svelte";
  import { catalog, type TreeRow } from "../lib/catalog.svelte";
  import type { IconName } from "../lib/icons";
  import { layout } from "../lib/layout.svelte";
  import { treeMenu } from "../lib/menus";
  import { preferences } from "../lib/preferences.svelte";
  import { tabs } from "../lib/tabs.svelte";
  import EditConnection from "./EditConnection.svelte";
  import Icon from "./Icon.svelte";

  const HEIGHT = $derived(preferences.density === "compact" ? 24 : 28);
  const uid = $props.id();

  let box: HTMLDivElement;
  let top = $state(0);
  let height = $state(0);
  let activeKey = $state<string>();

  $effect(() => {
    const id = app.connectionId;
    untrack(() => catalog.use(id, currentConnection()?.defaultSchema));
  });

  const rows = $derived(catalog.rows);
  const active = $derived(Math.max(0, rows.findIndex((row) => row.key === activeKey)));
  const shown = $derived.by(() => {
    const first = Math.max(0, Math.floor(top / HEIGHT) - 5);
    const slice = rows.slice(first, Math.ceil((top + height) / HEIGHT) + 5);
    const list = slice.map((row, i) => ({ row, index: first + i }));
    // Assistive technology follows the active row, so it always exists.
    const current = rows[active];
    if (current && !list.some(({ index }) => index === active)) list.push({ row: current, index: active });
    return list;
  });

  function select(index: number) {
    index = Math.max(0, Math.min(rows.length - 1, index));
    activeKey = rows[index]?.key;
    const y = index * HEIGHT;
    if (y < box.scrollTop) box.scrollTop = y;
    else if (y + HEIGHT > box.scrollTop + height) box.scrollTop = y + HEIGHT - height;
  }

  function use(row: TreeRow) {
    if (!row.object) return catalog.toggle(row);
    tabs.openObject(row.object);
    layout.overlay = false;
  }

  function parentOf(index: number) {
    const depth = rows[index]!.depth;
    return rows.findLastIndex((row, i) => i < index && row.depth < depth);
  }

  function keys(event: KeyboardEvent) {
    const row = rows[active];
    if (row && (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey))) {
      event.preventDefault();
      return treeMenu(row, document.getElementById(`${uid}-${row.key}`) ?? box);
    }
    if (!row || event.ctrlKey || event.metaKey || event.altKey) return;
    const page = Math.max(1, Math.floor(height / HEIGHT) - 1);
    if (event.key === "ArrowDown") select(active + 1);
    else if (event.key === "ArrowUp") select(active - 1);
    else if (event.key === "PageDown") select(active + page);
    else if (event.key === "PageUp") select(active - page);
    else if (event.key === "Home") select(0);
    else if (event.key === "End") select(rows.length - 1);
    else if (event.key === "Enter" || event.key === " ") use(row);
    else if (event.key === "ArrowRight") {
      if (row.open) select(active + 1);
      else catalog.toggle(row, true);
    } else if (event.key === "ArrowLeft") {
      if (row.open) catalog.toggle(row, false);
      else if (row.depth) select(parentOf(active));
    } else return;
    event.preventDefault();
  }

  const icons: Record<string, IconName> = {
    table: "table",
    "foreign table": "table",
    view: "view",
    "materialized view": "view",
    function: "function",
    procedure: "function",
    aggregate: "function",
    sequence: "sequence",
    type: "type",
  };
  const icon = (row: TreeRow): IconName | undefined =>
    row.object ? icons[row.object.kind] : row.kind === "schema" ? "schema" : (row.kind === "group" || row.kind === "prefix") ? "folder" : undefined;

  const schemas = $derived(catalog.schemas.length);
  const tables = $derived(catalog.schemas.reduce((sum, schema) => sum + schema.tables, 0));
  const plural = (count: number, one: string) => `${count.toLocaleString("en")} ${one}${count === 1 ? "" : "s"}`;

  const describe = (row: TreeRow) =>
    [row.error && `Could not be read: ${row.error}`, row.object?.estimate !== undefined && `about ${row.count} rows`]
      .filter(Boolean)
      .join(". ") || undefined;
</script>

<aside aria-label="Schema">
  <div class="head">
    <input
      type="search"
      placeholder="Search tables, views…"
      aria-label="Filter"
      value={catalog.filter}
      oninput={(event) => catalog.search(event.currentTarget.value)}
      onkeydown={(event) => {
        if (event.key === "Escape" && catalog.filter) {
          event.preventDefault();
          catalog.search("");
        } else if (event.key === "ArrowDown") {
          event.preventDefault();
          box.focus();
        }
      }}
    />
    <button class="icon" aria-label="Refresh all schemas" title="Refresh all schemas" onclick={() => catalog.refresh()}>
      <span class={["turning", { busy: catalog.loading }]}><Icon name="refresh" /></span>
    </button>
    <button class="icon" aria-label="Collapse all" title="Collapse all" onclick={() => catalog.collapse()}>
      <Icon name="collapse" />
    </button>
  </div>
  {#if catalog.error}
    <div class="error message" role="alert">
      <p>{catalog.error}</p>
      {#if catalog.keyChanged}
        <EditConnection id={app.connectionId} />
      {:else}
        <button onclick={() => catalog.refresh()}>Try again</button>
      {/if}
    </div>
  {:else if catalog.filter && !rows.length && !catalog.loading}
    <p class="muted message">No matches</p>
  {/if}
  <div
    bind:this={box}
    bind:clientHeight={height}
    class="tree"
    role="tree"
    tabindex="0"
    aria-label="Schema tree"
    aria-busy={catalog.loading}
    aria-activedescendant={rows.length ? `${uid}-${rows[active]!.key}` : undefined}
    onscroll={() => (top = box.scrollTop)}
    onkeydown={keys}
  >
    <div style:height="{rows.length * HEIGHT}px">
      {#each shown as { row, index } (row.key)}
        <!-- The tree itself handles keys for its items. -->
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_interactive_supports_focus -->
        <div
          id="{uid}-{row.key}"
          class={["row", { active: index === active, plain: row.kind === "message" }]}
          role="treeitem"
          aria-label={row.note ? `${row.label} ${row.note}` : row.label}
          aria-level={row.depth + 1}
          aria-expanded={row.open}
          aria-selected={index === active}
          aria-busy={row.busy}
          aria-describedby={describe(row) ? `${uid}-${row.key}-more` : undefined}
          title={row.object ? `${row.schema}.${row.label}${row.object.arguments !== undefined ? `(${row.object.arguments})` : ""}` : undefined}
          style:top="{index * HEIGHT}px"
          style:height="{HEIGHT}px"
          style:padding-left="{4 + row.depth * 14}px"
          onclick={() => {
            activeKey = row.key;
            use(row);
          }}
          oncontextmenu={(event) => {
            event.preventDefault();
            activeKey = row.key;
            box.focus();
            treeMenu(row, { x: event.clientX, y: event.clientY });
          }}
        >
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          <span
            class={["chevron", { open: row.open }]}
            onclick={(event) => {
              if (row.open === undefined) return;
              event.stopPropagation();
              activeKey = row.key;
              catalog.toggle(row);
            }}
          >{#if row.open !== undefined}<Icon name="chevron" />{/if}</span>
          {#if icon(row)}<span class={["glyph", row.kind]}><Icon name={icon(row)!} /></span>{/if}
          <span class="label">{row.label}</span>
          {#if describe(row)}<span id="{uid}-{row.key}-more" hidden>{describe(row)}</span>{/if}
          {#if row.note}<span class="muted note">{row.note}</span>{/if}
          <span class="space"></span>
          {#if row.busy}
            <span class="turning busy"><Icon name="refresh" /></span>
          {:else if row.error}
            <span class="error" title={row.error}><Icon name="alert" /></span>
          {:else if row.count}
            <span class="muted count" data-count={row.count}></span>
          {/if}
        </div>
      {/each}
    </div>
  </div>
  <footer>
    <span class="muted">{plural(schemas, "schema")} · {plural(tables, "table")}</span>
    <label>
      <input
        type="checkbox"
        checked={catalog.system}
        onchange={(event) => catalog.showSystem(event.currentTarget.checked)}
      /> System schemas
    </label>
  </footer>
</aside>

<style>
  aside { display: grid; grid-template-rows: auto auto minmax(0, 1fr) auto; height: 100%; min-height: 0; }
  .head { display: flex; gap: 2px; padding: 0 6px 8px 10px; }
  .head input { margin-right: 4px; border-color: var(--border); }
  .message { grid-row: 2; display: grid; justify-items: start; gap: 8px; padding: 8px 14px; overflow-wrap: anywhere; }
  .message button { color: var(--text); }
  .tree { grid-row: 3; padding: 0 6px; overflow: hidden auto; scrollbar-width: thin; }
  .tree:focus-visible { outline: none; }
  .tree > div { position: relative; }
  .row { position: absolute; left: 0; right: 0; display: flex; align-items: center; padding-right: 8px; border-radius: 6px; white-space: nowrap; cursor: pointer; }
  .row:hover { background: var(--raised); }
  .active { background: var(--raised); }
  .tree:focus .active { background: var(--selected); color: var(--on-selected); }
  .tree:focus-visible .active { outline: 1.5px solid var(--ring); outline-offset: -1.5px; }
  .tree:focus .active .muted, .tree:focus .active .glyph { color: inherit; }
  .plain { color: var(--muted); cursor: default; }
  .chevron { display: grid; place-items: center; flex: none; width: 18px; height: 100%; color: var(--muted); }
  .chevron > :global(svg) { width: 11px; transition: transform var(--quick); }
  .chevron.open > :global(svg) { transform: rotate(90deg); }
  .glyph { display: grid; margin-right: 7px; color: var(--muted); }
  .glyph.schema { color: var(--accent); }
  .glyph > :global(svg) { width: 14px; }
  .label { overflow: hidden; text-overflow: ellipsis; }
  .note { margin-left: 6px; overflow: hidden; font-size: 12px; text-overflow: ellipsis; }
  .space { flex: 1; }
  /* Drawn here, because it is no part of the name. */
  .count::after { content: attr(data-count) / ""; }
  .count { padding-left: 8px; font-size: 11px; font-variant-numeric: tabular-nums; }
  .turning { display: grid; }
  .turning.busy { animation: turn 900ms linear infinite; }
  .row .turning, .row .error { display: grid; }
  .row .turning :global(svg), .row .error :global(svg) { width: 13px; }
  @keyframes turn { to { transform: rotate(360deg); } }
  footer { grid-row: 4; display: flex; align-items: center; justify-content: space-between; gap: 8px; min-width: 0; height: 32px; padding: 0 12px; border-top: 1px solid var(--border); font-size: 12px; white-space: nowrap; }
  footer span { overflow: hidden; text-overflow: ellipsis; }
  label { display: flex; align-items: center; gap: 6px; }
</style>
