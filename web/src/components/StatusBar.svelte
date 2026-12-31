<script lang="ts">
  import { currentConnection, report } from "../lib/app.svelte";
  import { wayBack } from "../lib/focus.svelte";
  import { preferences } from "../lib/preferences.svelte";
  import { cursor } from "../lib/run.svelte";
  import type { Tab } from "../lib/tab.svelte";

  let { tab }: { tab: Tab } = $props();

  const { onfocus, back } = wayBack();

  function stop() {
    report(tab.cancel());
    back();
  }

  const connection = $derived(currentConnection());
  const result = $derived(tab.pane === "result" ? tab.shown : undefined);
  const rows = $derived.by(() => {
    if (!result) return "";
    const known = result.total ?? result.known;
    const more = result.total === undefined && result.end !== "all" ? "+" : "";
    return `${known.toLocaleString("en")}${more} ${known === 1 && !more ? "row" : "rows"}`;
  });
  const work = $derived(tab.running ? "Running…" : tab.table?.applying ? "Applying…" : tab.exporting ? "Exporting…" : tab.loading ? "Loading…" : "");
  const state = $derived(work && tab.stopping ? "Stopping…" : work);
  const parts = $derived([
    state || (tab.cancelled ? "Cancelled" : rows),
    !state && !tab.cancelled && result?.limited ? `limited to ${result.limit!.toLocaleString("en")}` : "",
    !tab.running && tab.ms !== undefined ? `${tab.ms.toLocaleString("en")} ms` : "",
    { auto: preferences.autocommit ? "Auto-commit" : "Manual commit", open: "Transaction open", failed: "Transaction failed" }[tab.tx],
    connection?.readOnly ? "Read-only" : "",
  ]);
</script>

<footer>
  {#if tab.view}
    <span class="muted">{connection?.name}</span>
  {:else}
    <span role="status" aria-label="Tab status" class={{ warning: tab.tx !== "auto" }}>
      {parts.filter(Boolean).join(" · ")}
    </span>
    {#if state}<button {onfocus} onclick={stop}>Stop <kbd>Esc</kbd></button>{/if}
  {/if}
  <span class="space"></span>
  {#if connection}
    <span class="muted place">{connection.user}@{connection.host}:{connection.port}/{connection.database}</span>
  {/if}
  {#if tab.isEditor}
    <span class="muted numeric">
      Ln {cursor.line}, Col {cursor.column}{cursor.selected ? ` (${cursor.selected.toLocaleString("en")} selected)` : ""}
    </span>
  {/if}
</footer>

<style>
  footer { display: flex; align-items: center; gap: 14px; min-width: 0; height: 28px; padding: 0 12px; border-top: 1px solid var(--border); background: var(--chrome); font-size: 12px; white-space: nowrap; }
  .warning { color: var(--warning-text); }
  .space { flex: 1; }
  .place { overflow: hidden; text-overflow: ellipsis; }
  button { min-height: 20px; padding: 0 8px; font-size: 12px; }
  @media (max-width: 760px) { .place { display: none; } }
</style>
