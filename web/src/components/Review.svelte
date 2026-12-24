<script lang="ts">
  import { report } from "../lib/app.svelte";
  import type { Table } from "../lib/table.svelte";
  import type { Tab } from "../lib/tab.svelte";
  import Failure from "./Failure.svelte";

  let { tab, table }: { tab: Tab; table: Table } = $props();

  let apply: HTMLButtonElement;
  $effect(() => apply.focus());
</script>

<section aria-label="Review">
  <header>
    <h2>Review {table.countText}</h2>
    <span class="space"></span>
    <button onclick={() => (table.review = null)}>Back to rows</button>
    <button bind:this={apply} class="primary" disabled={table.applying} onclick={() => report(table.apply())}>
      {table.applying ? "Applying…" : "Apply"}
    </button>
  </header>
  <p class="muted">These statements run in one transaction. If one fails, none of them takes effect.</p>
  {#if table.failed}
    <Failure {tab} text={table.failed.message} error={table.failed.error?.pg} />
  {/if}
  <ol>
    {#each table.review as statement, i (i)}
      <li class={{ failed: table.failed?.index === i }}><code>{statement};</code></li>
    {/each}
  </ol>
</section>

<style>
  section { height: 100%; padding: 12px 16px; overflow: auto; }
  header { display: flex; align-items: center; gap: 8px; }
  .space { flex: 1; }
  p { margin: 4px 0 12px; }
  ol { margin: 12px 0 0; padding: 0; list-style: none; }
  li { padding: 6px 10px; border-left: 2px solid var(--border); }
  li + li { margin-top: 4px; }
  li.failed { border-color: var(--danger); background: var(--removed); }
  code { font: 12px/1.6 var(--mono); white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
