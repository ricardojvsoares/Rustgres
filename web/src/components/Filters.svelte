<script lang="ts">
  import { report } from "../lib/app.svelte";
  import type { FilterOp, Refinement, Result } from "../lib/result.svelte";
  import type { Tab } from "../lib/tab.svelte";
  import Icon from "./Icon.svelte";

  let { tab, result }: { tab: Tab; result: Result } = $props();

  const CONDITIONS: Record<FilterOp, string> = {
    contains: "contains",
    startsWith: "starts with",
    equals: "equals",
    notEquals: "does not equal",
    less: "is less than",
    atMost: "is at most",
    greater: "is greater than",
    atLeast: "is at least",
    isNull: "is NULL",
    isNotNull: "is not NULL",
  };

  let column = $state(0);
  let op = $state<FilterOp>("contains");
  let value = $state("");
  const needsValue = $derived(op !== "isNull" && op !== "isNotNull");

  const { filters } = $derived(result.refinement);
  const filterBy = (list: Refinement["filters"]) => report(tab.refine(result, { ...result.refinement, filters: list }));
  const describe = (filter: Refinement["filters"][number]) =>
    [result.columns[filter.column]?.name, CONDITIONS[filter.op], filter.value].filter((part) => part !== null).join(" ");
</script>

<div class="filters">
  <form
    aria-label="Filter"
    onsubmit={(event) => {
      event.preventDefault();
      filterBy([...filters, { column, op, value: needsValue ? value : null }]);
      value = "";
    }}
  >
    <select aria-label="Column" bind:value={column}>
      {#each result.columns as { name }, i (i)}<option value={i}>{name}</option>{/each}
    </select>
    <select aria-label="Condition" bind:value={op}>
      {#each Object.entries(CONDITIONS) as [name, label] (name)}<option value={name}>{label}</option>{/each}
    </select>
    {#if needsValue}<input aria-label="Value" placeholder="Value" bind:value autocomplete="off" spellcheck="false" />{/if}
    <button disabled={tab.running}><Icon name="plus" />Add</button>
  </form>
  {#each filters as filter, i (i)}
    <span class="chip">
      {describe(filter)}
      <button class="icon" aria-label="Remove filter {describe(filter)}" disabled={tab.running} onclick={() => filterBy(filters.filter((_, other) => other !== i))}>
        <Icon name="close" />
      </button>
    </span>
  {/each}
  {#if filters.length}<button class="quiet" disabled={tab.running} onclick={() => filterBy([])}>Clear filters</button>{/if}
</div>

<style>
  .filters { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 6px 12px; border-bottom: 1px solid var(--border); background: var(--surface); font-size: 12px; }
  form { display: flex; gap: 6px; }
  select, input { width: auto !important; max-width: 180px; min-height: 26px !important; padding: 0 8px !important; border-color: var(--border) !important; }
  button { min-height: 26px; padding: 0 8px; font-size: 12px; }
  button :global(svg) { width: 12px; }
  .chip { display: inline-flex; align-items: center; max-width: 320px; padding-left: 9px; overflow: hidden; border-radius: 6px; background: var(--selected); color: var(--on-selected); text-overflow: ellipsis; white-space: nowrap; }
  .chip .icon { width: 24px; min-height: 24px; color: inherit; }
</style>
