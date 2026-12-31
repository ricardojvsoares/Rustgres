<script lang="ts">
  import { onMount } from "svelte";
  import { app, report } from "../lib/app.svelte";
  import { keepFocus, resting } from "../lib/focus.svelte";
  import type { Table } from "../lib/table.svelte";
  import type { Tab } from "../lib/tab.svelte";
  import Details from "./Details.svelte";
  import Failure from "./Failure.svelte";
  import Icon from "./Icon.svelte";
  import LazyGrid, { gridIsHere } from "./LazyGrid.svelte";
  import Pager from "./Pager.svelte";
  import ResultActions from "./ResultActions.svelte";
  import Review from "./Review.svelte";

  let { tab, table }: { tab: Tab; table: Table } = $props();

  // svelte-ignore state_referenced_locally
  let filter = $state(table.filter);

  onMount(() => {
    if (!tab.shown && !tab.running) report(table.load());
  });

  let box: HTMLDivElement;
  keepFocus(() => box, () => tab);

  $effect(() => {
    const of = table;
    of.isTyping = () => box.contains(document.activeElement) && document.activeElement!.matches("input");
    return () => (of.isTyping = () => false);
  });

  const tool = $derived(tab.shown?.grid);
  /** While the rows are read again, and after that has failed, there is nothing that could be changed. */
  const none = $derived(!tool || table.isEmpty);

  /** Where the focus was when "Edit data" began to wait. */
  let before: Element | null = null;

  // "Edit data" waits for the rows, which say whether they can be edited.
  $effect(() => {
    if (!table.wantsEditing) return;
    const now = document.activeElement;
    if (!tool || tab.running) {
      before ??= now;
      return;
    }
    table.wantsEditing = false;
    const moved = before && now !== before && now !== document.body;
    before = null;
    if (!table.editable) app.notice = table.reason ?? "These rows cannot be edited.";
    // Who went on elsewhere meanwhile stays there.
    if (!moved) tool.focus();
  });
</script>

<div bind:this={box} class="table" data-takes-files={tab.id}>
  <div class="bar">
    <div role="tablist" aria-label="View">
      <button role="tab" aria-selected={table.view === "data"} onclick={() => (table.view = "data")}>Data</button>
      <button role="tab" aria-selected={table.view === "details"} onclick={() => (table.view = "details")}>Details</button>
    </div>
    {#if table.view === "data" && !table.review}
      <form
        onsubmit={(event) => {
          event.preventDefault();
          report(table.reload({ filter }));
        }}
      >
        <input
          bind:value={filter}
          aria-label="Filter rows"
          placeholder="WHERE condition, such as id > 100"
          spellcheck="false"
          autocomplete="off"
        />
      </form>
      {#if table.editable}
        <button class="quiet edits" disabled={!gridIsHere()} {...resting(!tool, () => tool?.addRow())}><Icon name="plus" />Add row</button>
        <button class="quiet edits" disabled={!gridIsHere()} {...resting(none, () => tool?.deleteRows())}><Icon name="trash" />Delete row</button>
        <button class="quiet edits" disabled={!gridIsHere()} {...resting(none, () => tool?.setNull())}><Icon name="ban" />Set NULL</button>
        {#if table.count}
          <button onclick={() => tool?.undo()}>Undo change</button>
          <button class="primary" onclick={() => report(table.preview())}>Review {table.countText}</button>
        {/if}
      {:else if table.reason}
        <span class="muted reason">{table.reason}</span>
      {/if}
      {#if tab.shown && !tab.failure}<ResultActions {tab} result={tab.shown} />{/if}
    {/if}
  </div>
  <!-- The review has its own words for changes that may be saved. -->
  {#if table.view === "data" && (table.unsure ? !table.review : table.outdated)}
    <p class="outdated" role="status">
      {#if table.unsure}
        Changes to these rows may be in the table already.
      {:else}
        {table.outdated === "saved" ? "Rows were imported after these were read." : "An import may have changed the table after these rows were read."}
      {/if}
      <button onclick={() => report(table.reload())}><Icon name="refresh" />Reload rows</button>
    </p>
  {/if}
  {#if table.lostSort !== undefined && table.view === "data"}
    <p class="lost" role="status">The table has no column "{table.lostSort}" any more, so its rows are not sorted by it.</p>
  {/if}
  <div class="body">
    {#if table.view === "details"}
      <Details connectionId={tab.connectionId} object={table.object} />
    {:else if table.review}
      <Review {table} />
    {:else if tab.failure}
      <div class="message"><Failure {tab} text={tab.failure.text} error={tab.failure.error} /></div>
    {:else if tab.shown}
      <div class="rows">
        {#key tab.shown}<LazyGrid {tab} result={tab.shown} {table} />{/key}
        <Pager result={tab.shown} />
      </div>
    {:else}
      <p class="message muted">Loading…</p>
    {/if}
  </div>
</div>

<style>
  .table { display: flex; flex-direction: column; min-width: 0; min-height: 0; }
  .outdated, .lost { display: flex; flex: none; flex-wrap: wrap; align-items: center; gap: 4px 12px; padding: 6px 12px; border-bottom: 1px solid var(--border); background: var(--selected); color: var(--on-selected); }
  .outdated button { color: var(--text); }
  .bar { display: flex; flex: none; align-items: center; gap: 6px; min-width: 0; height: 44px; padding: 0 8px 0 4px; border-bottom: 1px solid var(--border); overflow-x: auto; scrollbar-width: none; }
  [role="tablist"] { display: flex; align-self: stretch; }
  [role="tab"] { height: 100%; border: 0; border-radius: 0; background: transparent; color: var(--muted); }
  [role="tab"][aria-selected="true"] { color: var(--text); box-shadow: inset 0 -2px var(--accent); }
  [role="tab"]:focus-visible { outline-offset: -2px; }
  form { flex: 1; min-width: 160px; }
  .bar > button { flex: none; padding: 0 10px; }
  .bar > button :global(svg) { width: 14px; }
  /* Reading the rows again is mostly too short to show that these cannot be used. */
  .edits:global([aria-disabled="true"]) { animation: late 0.3s step-end; }
  @keyframes late { from { opacity: 1; } }
  input { font: 12px var(--mono) !important; }
  .rows { display: grid; grid-template-rows: minmax(0, 1fr) auto; height: 100%; min-width: 0; }
  .reason { font-size: 12px; }
  .body { flex: 1; min-width: 0; min-height: 0; }
  .message { padding: 12px 16px; }
</style>
