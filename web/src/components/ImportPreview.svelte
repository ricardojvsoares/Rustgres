<script lang="ts">
  import { tick } from "svelte";
  import { KINDS, type Kind } from "../lib/import/create";
  import { cellText } from "../lib/grid/text";
  import type { ImportState, Warning } from "../lib/import/state.svelte";
  import { fileSize } from "../lib/import/words";
  import { preferences } from "../lib/preferences.svelte";
  import Icon from "./Icon.svelte";

  let { screen }: { screen: ImportState } = $props();

  const WIDTH = 184;
  /** Fewer columns than this are all drawn, so that the focus never leaves the page with one. */
  const MANY = 60;
  /** How much of a value is worth showing in a cell. */
  const SHORT = 200;

  let box: HTMLElement;
  let left = $state(0);
  let width = $state(0);

  const preview = $derived(screen.preview!);
  const target = $derived(screen.reason ? undefined : screen.target);
  const creating = $derived(screen.creating && !screen.reason);
  const total = $derived(preview.columns.length);
  const first = $derived(total > MANY ? Math.max(0, Math.min(total - 1, Math.floor(left / WIDTH) - 2)) : 0);
  const shown = $derived(total > MANY ? preview.columns.slice(first, first + Math.ceil(width / WIDTH) + 5) : preview.columns);
  const after = $derived(total - first - shown.length);

  /** The column that has the focus may be scrolled away. Then the preview takes it, so that it is not lost. */
  function scroll({ currentTarget: box }: Event & { currentTarget: HTMLElement }) {
    const inside = box.contains(document.activeElement);
    left = box.scrollLeft;
    if (inside) void tick().then(() => box.contains(document.activeElement) || box.focus({ preventScroll: true }));
  }

  /** Scrolls to a column of the file, and puts the focus on what becomes of it. */
  export async function reach(name: string) {
    const at = preview.columns.findIndex((column) => column.name === name);
    // The one before it stays in view when there is room.
    const before = width > 3 * WIDTH ? 1 : 0;
    left = box.scrollLeft = Math.max(0, (at - before) * WIDTH);
    await tick();
    box.querySelector<HTMLElement>(`th[aria-colindex="${at + 2}"] select`)?.focus();
  }

  const key = (row: number, column: string) => `${row} ${column}`;
  const warned = $derived(new Map<string, Warning>(screen.warnings.map((warning) => [key(warning.row, warning.column), warning])));
</script>

<!-- Focusable, so that the keyboard can scroll it. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div
  bind:this={box}
  class="scroll"
  role="region"
  aria-label="Preview"
  aria-busy={screen.loading}
  tabindex="0"
  bind:clientWidth={width}
  onscroll={scroll}
>
  <table aria-label="First rows of the file" aria-colcount={total + 1} style:width="{total * WIDTH + 52}px">
    <colgroup>
      <col style:width="52px" />
      {#if first}<col style:width="{first * WIDTH}px" />{/if}
      {#each shown as column (column.name)}<col style:width="{WIDTH}px" />{/each}
      {#if after}<col style:width="{after * WIDTH}px" />{/if}
    </colgroup>
    <thead>
      <tr>
        <th scope="col" class="row">Row</th>
        {#if first}<td></td>{/if}
        {#each shown as column, i (column.name)}
          {const to = $derived(screen.mapping.get(column.name))}
          {const draft = $derived(creating ? screen.drafted.get(column.name) : undefined)}
          <th scope="col" aria-colindex={first + i + 2} class={{ out: draft ? draft.out : target && !to }}>
            <span class="name" title={column.name}>{column.name}</span>
            {#if target}
              <select
                aria-label="Column for {column.name}"
                value={to ?? ""}
                onchange={(event) => screen.send(column.name, event.currentTarget.value || null)}
              >
                <option value="">Leave out</option>
                {#each target.columns as { name, typeName, writable } (name)}
                  <option value={name} disabled={!writable}>{name} · {writable ? typeName : "set by Postgres"}</option>
                {/each}
              </select>
            {:else if draft}
              <input
                aria-label="Name for {column.name}"
                value={draft.to}
                disabled={draft.out}
                spellcheck="false"
                autocomplete="off"
                oninput={(event) => screen.setDraft(column.name, { name: event.currentTarget.value })}
              />
              <select
                aria-label="Type for {column.name}"
                value={draft.out ? "" : draft.kind}
                onchange={({ currentTarget: { value } }) => screen.setDraft(column.name, value ? { kind: value as Kind, out: false } : { out: true })}
              >
                <option value="">Leave out</option>
                {#each KINDS as kind (kind)}<option>{kind}</option>{/each}
              </select>
            {/if}
          </th>
        {/each}
        {#if after}<td></td>{/if}
      </tr>
    </thead>
    <tbody>
      {#each preview.rows as { row, line, values, error } (row)}
        <tr>
          <th scope="row" class="row" title="Line {line.toLocaleString('en')}">{row}</th>
          {#if values}
            {#if first}<td></td>{/if}
            {#each shown as column, i (column.name)}
              {const cell = $derived(values[first + i] ?? null)}
              {const text = $derived(cellText(cell).slice(0, SHORT))}
              {const warning = $derived(warned.get(key(row, column.name)))}
              <td
                class={[warning?.kind, { null: cell === null, out: (target || creating) && !screen.mapping.has(column.name) }]}
                title={warning ? `${warning.message}\n${text}` : text}
              >
                {#if warning}<span class="mark"><Icon name={warning.kind === "invalid" ? "alert" : "info"} /></span>{/if}
                {cell === null ? preferences.nullText : text}
                {#if warning}<span class="sr-only">({warning.message})</span>{/if}
              </td>
            {/each}
            {#if after}<td></td>{/if}
          {:else}
            <td class="invalid whole" colspan={shown.length + Number(!!first) + Number(!!after)}>
              <span class="mark"><Icon name="alert" /></span>{error}
            </td>
          {/if}
        </tr>
      {/each}
    </tbody>
  </table>
  {#if !preview.rows.length && !preview.broken}
    <p class="muted">
      {#if preview.read}No row ends in the first {fileSize(preview.read)} of the file, so none can be shown.
      {:else}The file has no rows{total ? ", only names" : ""}.{/if}
    </p>
  {/if}
</div>

<style>
  /* What only screen readers read has a position, and would otherwise widen the page. */
  .scroll { position: relative; min-width: 0; height: 100%; overflow: auto; border: 1px solid var(--border); border-radius: 8px; background: var(--bg); }
  .scroll[aria-busy="true"] tbody { opacity: 0.6; }
  table { border-collapse: separate; border-spacing: 0; table-layout: fixed; }
  thead th, thead td { position: sticky; top: 0; z-index: 1; padding: 8px 8px 8px 10px; border-bottom: 1px solid var(--border); background: var(--surface); text-align: left; vertical-align: top; }
  .name { display: block; overflow: hidden; margin-bottom: 6px; font: 600 12px/18px var(--mono); text-overflow: ellipsis; white-space: nowrap; }
  select, input { min-height: 26px !important; padding: 2px 4px !important; font-size: 12px; font-weight: 400; text-overflow: ellipsis; }
  input { margin-bottom: 4px; padding-inline: 8px !important; font-family: var(--mono); }
  .out .name, thead .out :is(select, input) { color: var(--muted); }
  .row { left: 0; width: 52px; color: var(--muted); font-size: 11px; font-variant-numeric: tabular-nums; font-weight: 400; text-align: right !important; }
  thead .row { z-index: 2; padding-top: 10px; }
  tbody th { position: sticky; padding: 0 10px 0 4px; border-bottom: 1px solid var(--border); background: var(--surface); }
  tbody td { height: 26px; padding: 0 10px; overflow: hidden; border-bottom: 1px solid var(--border); font: 12px/18px var(--mono); text-overflow: ellipsis; white-space: nowrap; }
  tbody .out { color: var(--muted); }
  .null { color: var(--muted); font-style: italic; }
  .invalid { background: var(--removed); color: var(--text) !important; }
  .changed { background: var(--changed); color: var(--text) !important; }
  .whole { font-family: var(--sans); }
  .mark { display: inline-block; margin-right: 6px; vertical-align: -2px; }
  .mark :global(svg) { width: 13px; height: 13px; }
  .invalid .mark { color: var(--danger-text); }
  .changed .mark { color: var(--warning-text); }
  p { position: sticky; left: 0; padding: 16px; }
</style>
