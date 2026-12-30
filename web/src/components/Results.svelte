<script lang="ts">
  import { shortcutText } from "../lib/commands";
  import { keepFocus } from "../lib/focus.svelte";
  import { layout, toggleResults } from "../lib/layout.svelte";
  import type { Tab } from "../lib/tab.svelte";
  import { tabs } from "../lib/tabs.svelte";
  import { duration } from "../lib/time";
  import Empty from "./Empty.svelte";
  import Failure from "./Failure.svelte";
  import Filters from "./Filters.svelte";
  import Icon from "./Icon.svelte";
  import LazyGrid from "./LazyGrid.svelte";
  import Pager from "./Pager.svelte";
  import ResultActions from "./ResultActions.svelte";

  let { tab }: { tab: Tab } = $props();

  let box: HTMLElement;
  keepFocus(() => box, () => tab);

  let filtering = $state(false);
  const result = $derived(tab.pane === "result" ? tab.shown : undefined);
  const showFilters = $derived(filtering || !!result?.refinement.filters.length);

  function choose(pane: Tab["pane"], shown = tab.shown) {
    tab.shown = shown;
    tab.pane = pane;
    if (!layout.results) toggleResults();
  }
</script>

<section bind:this={box} aria-label="Results" class={{ closed: !layout.results }}>
  <div class="bar">
    <div class="tabs" role="tablist" aria-label="Results">
      {#each tab.results as one, i (one.key)}
        <button role="tab" aria-selected={result === one} onclick={() => choose("result", one)}>
          {tab.results.length > 1 ? `Result ${i + 1}` : "Result"}
        </button>
      {/each}
      {#if tab.plan}
        <button role="tab" aria-selected={tab.pane === "plan"} onclick={() => choose("plan")}>Plan</button>
      {/if}
      <button role="tab" aria-selected={tab.pane === "messages"} onclick={() => choose("messages")}>
        Messages{#if tab.messages.length}&nbsp;<span class="count">{tab.messages.length}</span>{/if}
      </button>
    </div>
    <span class="space"></span>
    {#if result && layout.results}
      <button class="quiet" aria-expanded={showFilters} disabled={!result.end} onclick={() => (filtering = !showFilters)}><Icon name="filter" />Filter</button>
      <ResultActions {tab} {result} />
    {/if}
    <button
      class="icon"
      aria-label={layout.results ? "Hide results" : "Show results"}
      title="{layout.results ? 'Hide' : 'Show'} results ({shortcutText('Alt+J')})"
      onclick={toggleResults}
    >
      <span class={["fold", { up: !layout.results }]}><Icon name="down" /></span>
    </button>
  </div>

  {#if layout.results}
    {#if result}
      <div class="result">
        <div>
          {#if showFilters}<Filters {tab} {result} />{/if}
          {#if result.problem}
            <div class="problem" role="alert">
              <Icon name="alert" /><span>{result.problem}</span>
              <button class="icon" aria-label="Dismiss" onclick={() => (result.problem = null)}><Icon name="close" /></button>
            </div>
          {/if}
        </div>
        {#key result}<LazyGrid {tab} {result} />{/key}
        <Pager {result} />
      </div>
    {:else if tab.pane === "plan" && tab.plan}
      <section class="plan" aria-label="Plan">
        <header>
          <p class="muted">
            {#if tab.plan.analyzed}
              The statement ran and was rolled back. Effects outside its transaction, such as sequence numbers used, are not undone.
            {:else}
              Postgres's estimate. The statement did not run.
            {/if}
          </p>
          <button onclick={() => tabs.openView({ kind: "statistics", sql: tab.plan!.sql })}><Icon name="chart" />Statistics</button>
        </header>
        <!-- Focusable, so that the keyboard can scroll it. -->
        <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
        <pre tabindex="0">{tab.plan.text}</pre>
      </section>
    {:else if tab.pane === "result"}
      {#if tab.running}
        <p class="wait muted">Running…</p>
      {:else}
        <Empty icon="play" title="Ready when you are">
          <kbd>{shortcutText("Ctrl+Enter")}</kbd> runs the statement at the cursor. <kbd>{shortcutText("Ctrl+Shift+Enter")}</kbd> runs everything.
        </Empty>
      {/if}
    {:else}
      <div class="messages">
        {#each tab.messages as message, i (i)}
          {#if message.error}
            <Failure {tab} text={message.text} error={message.error} />
          {:else}
            <p class={{ warning: message.kind === "notice" }}>{message.text}</p>
          {/if}
        {/each}
        {#if tab.failure && tab.ms !== undefined}<p class="muted">{tab.cancelled ? "Cancelled" : "Failed"} after {duration(tab.ms)}.</p>{/if}
      </div>
    {/if}
  {/if}
</section>

<style>
  section { display: grid; grid-template-rows: auto minmax(0, 1fr); height: 100%; min-width: 0; }
  section.closed { height: auto; border-top: 1px solid var(--border); }
  .bar { display: flex; align-items: center; gap: 2px; min-width: 0; height: 36px; padding: 0 8px; overflow-x: auto; border-bottom: 1px solid var(--border); background: var(--surface); scrollbar-width: none; }
  .closed .bar { border-bottom: 0; }
  .tabs { display: flex; gap: 2px; height: 100%; }
  .bar [role="tab"] { min-height: 0; padding: 0 10px; border: 0; border-radius: 0; background: transparent; color: var(--muted); font-size: 12px; }
  .bar [role="tab"][aria-selected="true"] { color: var(--text); box-shadow: inset 0 -2px var(--accent); }
  .bar [role="tab"]:focus-visible { outline-offset: -2px; }
  .bar > button { flex: none; min-height: 26px; padding: 0 8px; font-size: 12px; }
  .bar > .icon { width: 28px; padding: 0; }
  .bar > button :global(svg) { width: 14px; }
  .count { padding: 0 5px; border-radius: 5px; background: var(--raised); color: var(--text); font-size: 11px; }
  .space { flex: 1; }
  .fold { display: grid; }
  .fold.up { transform: rotate(180deg); }
  .result { display: grid; grid-template-rows: auto minmax(0, 1fr) auto; min-width: 0; min-height: 0; }
  .problem { display: flex; align-items: center; gap: 8px; padding: 4px 8px 4px 12px; border-bottom: 1px solid var(--border); background: var(--danger-soft); color: var(--danger-text); font-size: 12px; overflow-wrap: anywhere; }
  .problem span { flex: 1; }
  .wait, .messages { padding: 12px 16px; }
  .messages { overflow: auto; font: 12px/1.6 var(--mono); overflow-wrap: anywhere; }
  .messages p { white-space: pre-wrap; }
  .messages > :global(* + *) { margin-top: 6px; }
  .plan { display: block; padding: 12px 16px; overflow: auto; }
  .plan header { display: flex; align-items: center; justify-content: space-between; gap: 12px; margin-bottom: 10px; }
  pre { margin: 0; font: 12px/1.6 var(--mono); }
  .warning { color: var(--warning-text); }
</style>
