<script lang="ts">
  import { errorText } from "../lib/api";
  import { app, report, selectConnection } from "../lib/app.svelte";
  import { history, type HistoryItem, type Outcome } from "../lib/history.svelte";
  import { openPast, runPast } from "../lib/run.svelte";
  import type { Tab } from "../lib/tab.svelte";
  import Empty from "./Empty.svelte";
  import HistoryEntry from "./HistoryEntry.svelte";
  import Icon from "./Icon.svelte";

  let { tab }: { tab: Tab; view: unknown } = $props();

  const PAGE = 100;
  type Shown = "all" | Outcome | "pinned";
  const SHOWN: [Shown, string][] = [
    ["all", "All"], ["ok", "Succeeded"], ["failed", "Failed"], ["cancelled", "Cancelled"], ["pinned", "Pinned"],
  ];

  let q = $state("");
  // svelte-ignore state_referenced_locally
  let connectionId = $state(tab.connectionId);
  let shown = $state<Shown>("all");
  let items = $state.raw<HistoryItem[]>();
  let more = $state(false);
  let error = $state<string>();
  let loading = $state(false);

  const filter = $derived({
    q: q.trim(),
    connectionId: connectionId || null,
    status: shown === "all" || shown === "pinned" ? null : shown,
    pinned: shown === "pinned",
  });
  const filtered = $derived(!!filter.q || shown !== "all");

  $effect(() => {
    void history.version;
    const wanted = filter;
    let current = true;
    loading = true;
    const timer = setTimeout(async () => {
      try {
        const found = await history.load({ ...wanted, limit: PAGE });
        if (current) [items, more, error] = [found, found.length === PAGE, undefined];
      } catch (e) {
        if (current) error = errorText(e);
      } finally {
        if (current) loading = false;
      }
    }, items ? 120 : 0);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  });

  async function older() {
    const found = await history.load({ ...filter, limit: PAGE, before: items!.at(-1)!.id });
    items = [...items!, ...found];
    more = found.length === PAGE;
  }

  function select(item: HistoryItem) {
    if (app.connections.some((c) => c.id === item.connectionId)) selectConnection(item.connectionId);
  }
</script>

<section aria-label="History">
  <header>
    <div>
      <h2>History</h2>
      <p class="muted">Every statement you ran, kept in Rustgres itself. Passwords are left out.</p>
    </div>
    <button class="icon" aria-label="Refresh history" title="Refresh history" onclick={() => history.changed()}><Icon name="refresh" /></button>
    <button disabled={!items?.length && !filtered} onclick={() => report(history.clear(connectionId || null))}>
      <Icon name="trash" />Clear history
    </button>
  </header>
  <div class="filters">
    <input type="search" aria-label="Search history" placeholder="Search SQL and errors…" bind:value={q} />
    <select aria-label="Connection" bind:value={connectionId}>
      <option value="">All connections</option>
      {#each app.connections as connection (connection.id)}<option value={connection.id}>{connection.name}</option>{/each}
    </select>
    <div class="group" role="group" aria-label="Outcome">
      {#each SHOWN as [value, label] (value)}
        <button aria-pressed={shown === value} onclick={() => (shown = value)}>{label}</button>
      {/each}
    </div>
  </div>
  <div class="scroll" aria-busy={loading}>
    {#if error}
      <p class="error" role="alert">{error}</p>
    {:else if items && !items.length}
      {#if filtered}
        <Empty icon="search" title="Nothing matches">Try other words, or show every outcome.</Empty>
      {:else}
        <Empty icon="history" title="No statements yet">What you run appears here, with its time, duration and rows.</Empty>
      {/if}
    {:else if items}
      <ul>
        {#each items as item (item.id)}
          <HistoryEntry {item} open={(chosen) => { select(chosen); openPast(chosen); }} run={(chosen) => { select(chosen); runPast(chosen); }} />
        {/each}
      </ul>
      {#if more}<button onclick={() => report(older())}>Show older statements</button>{/if}
    {:else}
      <p class="muted">Loading…</p>
    {/if}
  </div>
</section>

<style>
  section { display: grid; grid-template-rows: auto auto minmax(0, 1fr); min-width: 0; min-height: 0; background: var(--surface); }
  header { display: flex; align-items: center; gap: 8px; padding: 16px 20px 12px; }
  header div { flex: 1; }
  .filters { display: flex; flex-wrap: wrap; gap: 8px; padding: 0 20px 14px; border-bottom: 1px solid var(--border); }
  input { flex: 1 1 220px; width: auto !important; }
  select { width: auto; max-width: 220px; }
  .group { display: flex; gap: 2px; padding: 2px; border-radius: 8px; background: var(--raised); }
  .group button { min-height: calc(var(--control) - 4px); padding: 0 10px; border: 0; background: transparent; color: var(--muted); font-size: 12px; }
  .group button[aria-pressed="true"] { background: var(--popover); color: var(--text); box-shadow: 0 1px 2px rgb(0 0 0 / 0.08); }
  .scroll { padding: 14px 20px; overflow: auto; }
  ul { display: grid; gap: 8px; margin: 0 0 12px; padding: 0; list-style: none; }
  ul > :global(li) { min-width: 0; }
</style>
