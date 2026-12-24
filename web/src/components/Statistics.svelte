<script lang="ts">
  import { api, errorText } from "../lib/api";
  import { report } from "../lib/app.svelte";
  import { copyText } from "../lib/grid/text";
  import { history, type HistoryItem } from "../lib/history.svelte";
  import { openPast } from "../lib/run.svelte";
  import type { Tab, View } from "../lib/tab.svelte";
  import { duration, rowCount, when } from "../lib/time";
  import Empty from "./Empty.svelte";
  import Icon from "./Icon.svelte";

  let { tab, view }: { tab: Tab; view: View } = $props();

  interface Query {
    sql: string;
    runs: number;
    succeeded: number;
    failed: number;
    cancelled: number;
    minMs: number | null;
    averageMs: number | null;
    maxMs: number | null;
    lastAt: number;
    lastRows: number | null;
  }

  const ORDERS = {
    lastAt: "Last run", runs: "Most runs", averageMs: "Slowest on average", maxMs: "Slowest run", failed: "Most failures",
  } as const;

  let queries = $state.raw<Query[]>();
  let error = $state<string>();
  let q = $state("");
  let order = $state<keyof typeof ORDERS>("lastAt");
  // svelte-ignore state_referenced_locally
  let chosen = $state(view.kind === "statistics" ? view.sql : undefined);
  let runs = $state.raw<HistoryItem[]>([]);

  $effect(() => {
    void history.version;
    let current = true;
    api<Query[]>("GET", `/statistics?${new URLSearchParams({ connectionId: tab.connectionId })}`).then(
      (found) => current && ([queries, error] = [found, undefined]),
      (e) => current && (error = errorText(e)),
    );
    return () => (current = false);
  });

  $effect(() => {
    void history.version;
    if (chosen === undefined) return;
    let current = true;
    api<HistoryItem[]>("POST", "/statistics/runs", { connectionId: tab.connectionId, sql: chosen }).then(
      (found) => current && (runs = found),
      (e) => current && (error = errorText(e)),
    );
    return () => (current = false);
  });

  const shown = $derived.by(() => {
    const words = q.toLowerCase().split(/\s+/).filter(Boolean);
    return (queries ?? [])
      .filter(({ sql }) => words.every((word) => sql.toLowerCase().includes(word)))
      .sort((a, b) => (b[order] ?? -1) - (a[order] ?? -1));
  });
  const rate = (query: Query) => `${Math.round((query.succeeded / query.runs) * 100)}%`;
  const average = (ms: number | null) => duration(ms === null ? null : ms < 10 ? Number(ms.toFixed(1)) : Math.round(ms));

  /** Oldest first, as time goes to the right. */
  const bars = $derived(runs.slice(0, 40).reverse());
  const longest = $derived(Math.max(1, ...bars.map((run) => run.ms ?? 0)));
  const WORDS = { ok: "Succeeded", failed: "Failed", cancelled: "Cancelled" };
  const tell = (run: HistoryItem) => `${when(run.at)}: ${WORDS[run.status].toLowerCase()} after ${duration(run.ms)}`;
</script>

<section class="page" aria-label="Statistics">
  <header>
    <h2>Statistics</h2>
    <p class="muted">Made from the history kept for this connection. Clearing the history clears them, and runs outside Rustgres are not counted.</p>
  </header>
  {#if error}<p class="error pad" role="alert">{error}</p>{/if}
  {#if queries && !queries.length}
    <Empty icon="chart" title="No statements yet">Run something, and its durations are collected here.</Empty>
  {:else if queries}
    <div class="filters">
      <input type="search" aria-label="Search statements" placeholder="Search SQL…" bind:value={q} />
      <select aria-label="Order" bind:value={order}>
        {#each Object.entries(ORDERS) as [name, label] (name)}<option value={name}>{label}</option>{/each}
      </select>
    </div>
    <div class={["body", { split: chosen !== undefined }]}>
      <div class="scroll">
        <table>
          <thead>
            <tr><th>Statement</th><th>Runs</th><th>Succeeded</th><th>Fastest</th><th>Average</th><th>Slowest</th><th>Rows</th></tr>
          </thead>
          <tbody>
            {#each shown as query (query.sql)}
              <tr class={{ chosen: query.sql === chosen }}>
                <td>
                  <button class="quiet" aria-pressed={query.sql === chosen} onclick={() => (chosen = query.sql === chosen ? undefined : query.sql)}>
                    <code>{query.sql.replace(/\s+/g, " ").slice(0, 300)}</code>
                  </button>
                </td>
                <td>{query.runs.toLocaleString("en")}</td>
                <td>{rate(query)}</td>
                <td>{duration(query.minMs)}</td>
                <td>{average(query.averageMs)}</td>
                <td>{duration(query.maxMs)}</td>
                <td>{query.lastRows?.toLocaleString("en") ?? "–"}</td>
              </tr>
            {/each}
          </tbody>
        </table>
        {#if !shown.length}<p class="muted pad">No matches</p>{/if}
      </div>
      {#if chosen !== undefined}
        <section class="details" aria-label="Runs">
          <header class="title">
            <h3>Recent runs</h3>
            <button class="icon" aria-label="Close" onclick={() => (chosen = undefined)}><Icon name="close" /></button>
          </header>
          <pre>{chosen}</pre>
          <div class="actions">
            <button onclick={() => openPast({ sql: chosen!, masked: runs.some((run) => run.masked) })}><Icon name="open" />Open in a new tab</button>
            <button onclick={() => report(copyText(chosen!))}><Icon name="copy" />Copy</button>
          </div>
          {#if bars.length > 1}
            <figure>
              <figcaption class="muted">Duration of the last {bars.length} runs, up to {duration(longest)}</figcaption>
              <!-- The list below has the same numbers. -->
              <div class="chart" aria-hidden="true">
                {#each bars as run (run.id)}
                  <span class={["bar", run.status]} title={tell(run)}>
                    {#if run.status !== "ok"}<i>×</i>{/if}
                    <b style:height="{Math.max(3, ((run.ms ?? 0) / longest) * 100)}%"></b>
                  </span>
                {/each}
              </div>
              {#if bars.some((run) => run.status !== "ok")}<p class="muted">× did not finish</p>{/if}
            </figure>
          {/if}
          <ul>
            {#each runs as run (run.id)}
              <li>
                <span class={run.status}><Icon name={run.status === "ok" ? "check" : run.status === "failed" ? "alert" : "stop"} /></span>
                <span class="muted">{when(run.at)}</span>
                <span class="sr-only">{WORDS[run.status]}</span>
                <span class="space"></span>
                {#if run.rows !== null}<span class="muted">{rowCount(run.rows, run.rowsPartial)}</span>{/if}
                <span>{duration(run.ms)}</span>
              </li>
            {/each}
          </ul>
        </section>
      {/if}
    </div>
  {:else if !error}
    <p class="muted pad">Loading…</p>
  {/if}
</section>

<style>
  .page { display: grid; grid-template-rows: auto auto minmax(0, 1fr); min-width: 0; min-height: 0; background: var(--bg); }
  .page > header { padding: 16px 20px 12px; }
  .pad { padding: 12px 20px; }
  .filters { display: flex; gap: 8px; padding: 0 20px 14px; border-bottom: 1px solid var(--border); }
  .filters input { flex: 1; }
  .filters select { width: 190px; }
  .body { display: grid; min-height: 0; }
  .body.split { grid-template-columns: minmax(0, 1fr) minmax(280px, 360px); }
  .scroll { min-width: 0; overflow: auto; }
  table { width: 100%; border-collapse: collapse; font-size: 12px; font-variant-numeric: tabular-nums; }
  th { position: sticky; top: 0; z-index: 1; padding: 8px 12px; border-bottom: 1px solid var(--border); background: var(--surface); color: var(--muted); font-weight: 500; text-align: right; white-space: nowrap; }
  td { padding: 4px 12px; border-bottom: 1px solid var(--border); text-align: right; white-space: nowrap; }
  th:first-child { padding-left: 20px; text-align: left; }
  td:first-child { width: 100%; max-width: 0; padding-left: 10px; }
  td button { justify-content: flex-start; width: 100%; padding: 0 10px; }
  code { overflow: hidden; font: 12px/20px var(--mono); text-overflow: ellipsis; }
  tr.chosen { background: var(--selected); }
  .details { padding: 14px 16px; overflow: auto; border-left: 1px solid var(--border); background: var(--surface); }
  .title { display: flex; align-items: center; justify-content: space-between; margin-bottom: 8px; }
  pre { max-height: 140px; margin: 0; padding: 10px 12px; overflow: auto; border: 1px solid var(--border); border-radius: 8px; background: var(--bg); font: 12px/1.6 var(--mono); overflow-wrap: anywhere; white-space: pre-wrap; }
  .actions { display: flex; gap: 6px; margin: 10px 0 18px; }
  figure { margin: 0 0 16px; font-size: 12px; }
  .chart { display: flex; align-items: stretch; gap: 2px; height: 72px; margin-top: 8px; border-bottom: 1px solid var(--field); }
  .bar { display: flex; flex: 1; flex-direction: column; justify-content: flex-end; align-items: center; max-width: 24px; min-width: 0; }
  .bar b { flex: none; width: 100%; border-radius: 3px 3px 0 0; background: var(--brand); }
  .bar.failed b, .bar.cancelled b { background: var(--field); }
  .bar i { font: 600 11px/12px var(--sans); color: var(--danger-text); }
  .bar:hover b { background: var(--accent); }
  ul { margin: 0; padding: 0; list-style: none; font-size: 12px; font-variant-numeric: tabular-nums; }
  li { display: flex; align-items: center; gap: 8px; padding: 6px 0; border-top: 1px solid var(--border); }
  li span:first-child { display: grid; }
  li :global(svg) { width: 13px; }
  .ok { color: var(--success-text); }
  li .failed { color: var(--danger-text); }
  li .cancelled { color: var(--warning-text); }
  .space { flex: 1; }
  @media (max-width: 1100px) {
    .body.split { grid-template-columns: 1fr; grid-template-rows: 1fr 1fr; }
    .details { border-top: 1px solid var(--border); border-left: 0; }
  }
</style>
