<script lang="ts">
  import { report } from "../lib/app.svelte";
  import { ignoreHeldKey } from "../lib/dialog";
  import { resting } from "../lib/focus.svelte";
  import type { Table } from "../lib/table.svelte";
  import Failure from "./Failure.svelte";
  import Icon from "./Icon.svelte";

  let { table }: { table: Table } = $props();

  const problem = $derived(table.failed?.message ?? table.unsure?.message);
  const twice = "Look into the table before you apply again. Otherwise the new rows could be there twice.";

  let apply: HTMLButtonElement;
  let reload = $state<HTMLButtonElement>();

  // A key that is still held opened the review, and nobody has read it yet.
  $effect(() => {
    ignoreHeldKey();
    apply.focus();
  });

  // Enter must not apply again what may be saved. Who went on elsewhere stays there.
  $effect(() => {
    if (!table.unsure) return;
    const now = document.activeElement;
    if (reload && (now === apply || now === document.body)) reload.focus();
  });

  function start() {
    ignoreHeldKey();
    report(table.apply());
  }
</script>

<section aria-label="Review">
  <header>
    <h2>Review {table.countText}</h2>
    <span class="space"></span>
    <button {...resting(table.applying, () => (table.review = null))}>Back to rows</button>
    <button bind:this={apply} class={{ primary: !table.unsure }} {...resting(table.applying, start)}>
      {table.applying ? "Applying…" : "Apply"}
    </button>
    {#if table.unsure}
      <button bind:this={reload} class="primary" {...resting(table.applying, () => report(table.reload()))}><Icon name="refresh" />Reload rows</button>
    {/if}
  </header>
  <p class="muted">These statements run in one transaction. If one fails, none of them takes effect.</p>
  {#if problem && !table.applying}
    <Failure text={table.couldRepeat ? `${problem} ${twice}` : problem} error={table.failed?.error?.pg} />
  {/if}
  <ol>
    {#each table.review as statement, i (i)}
      <li class={{ failed: table.failed?.index === i }}><code>{statement};</code></li>
    {/each}
  </ol>
</section>

<style>
  section { height: 100%; padding: 12px 16px; overflow: auto; }
  header { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .space { flex: 1; }
  p { margin: 4px 0 12px; }
  ol { margin: 12px 0 0; padding: 0; list-style: none; }
  li { padding: 6px 10px; border-left: 2px solid var(--border); }
  li + li { margin-top: 4px; }
  li.failed { border-color: var(--danger); background: var(--removed); }
  code { font: 12px/1.6 var(--mono); white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
