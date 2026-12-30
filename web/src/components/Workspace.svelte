<script lang="ts">
  import { onMount } from "svelte";
  import { app, report } from "../lib/app.svelte";
  import { errorText } from "../lib/api";
  import { followTab } from "../lib/focus.svelte";
  import { layout, setLayout } from "../lib/layout.svelte";
  import { load } from "../lib/load";
  import type { View } from "../lib/tab.svelte";
  import { tabs } from "../lib/tabs.svelte";
  import Details from "./Details.svelte";
  import Editor from "./Editor.svelte";
  import Failure from "./Failure.svelte";
  import { downloadGrid } from "./LazyGrid.svelte";
  import Results from "./Results.svelte";
  import Sidebar from "./Sidebar.svelte";
  import Split from "./Split.svelte";
  import StatusBar from "./StatusBar.svelte";
  import TabBar from "./TabBar.svelte";
  import TableView from "./TableView.svelte";
  import Toolbar from "./Toolbar.svelte";

  const tab = $derived(tabs.active);
  followTab(() => tab, () => tabs.visible.length);

  $effect(() => {
    if (app.connectionId) tabs.ensure();
  });

  /** By then the workspace has loaded what it shows, and few have asked for rows. */
  const GRID_AFTER = 2_000;

  onMount(() => {
    // When this fails, the first result tries again and says so.
    const timer = setTimeout(() => void downloadGrid().catch(() => {}), GRID_AFTER);
    return () => clearTimeout(timer);
  });

  function keys(event: KeyboardEvent) {
    // A dialog takes Escape for itself.
    if ((event.target as Element).closest?.("dialog")) return;
    if (event.key === "Escape" && !event.defaultPrevented && tab?.canStop) report(tab.cancel());
  }

  /** These are loaded when they are first opened. */
  const VIEWS = {
    history: () => import("./HistoryView.svelte"),
    statistics: () => import("./Statistics.svelte"),
    diagram: () => import("./Diagram.svelte"),
    import: () => import("./Import.svelte"),
  };
  /** Counts up to load a view once more. */
  let attempt = $state(0);
  const show = (view: View, _attempt: number) => load(() => VIEWS[view.kind]());
</script>

<svelte:window onkeydown={keys} />

<div class="workspace">
  <!-- One element with and without the sidebar. Otherwise what is open would start anew when the window becomes narrow. -->
  <Split direction="row" label="Tree width" size={layout.tree} min={200} resized={(tree) => setLayout({ tree })} alone={!layout.wide || !layout.showTree}>
    {#snippet first()}<Sidebar />{/snippet}
    {#snippet second()}{@render work()}{/snippet}
  </Split>
  {#if layout.overlay && !layout.wide}<div class="overlay"><Sidebar /></div>{/if}
</div>

{#snippet work()}
  {#if tab}
    <main>
      <TabBar />
      {#if tab.view}
        {#key tab.id}
          {#await show(tab.view, attempt)}
            <p class="wait muted">Loading…</p>
          {:then { default: Shown }}
            <Shown {tab} view={tab.view} />
          {:catch error}
            <div class="wait">
              <Failure {tab} text={errorText(error)} />
              <button onclick={() => attempt++}>Try again</button>
            </div>
          {/await}
        {/key}
      {:else if tab.table}
        {#key tab.id}<TableView {tab} table={tab.table} />{/key}
      {:else if tab.object}
        {#key tab.id}<Details connectionId={tab.connectionId} object={tab.object} />{/key}
      {:else}
        <div class="query">
          <Toolbar {tab} />
          {#if layout.results}
            <Split direction="column" label="Editor height" size={layout.editor} resized={(editor) => setLayout({ editor })}>
              {#snippet first()}<Editor {tab} />{/snippet}
              {#snippet second()}<Results {tab} />{/snippet}
            </Split>
          {:else}
            <Editor {tab} />
            <Results {tab} />
          {/if}
        </div>
      {/if}
      <StatusBar {tab} />
    </main>
  {/if}
{/snippet}

<style>
  .workspace { position: relative; min-width: 0; min-height: 0; }
  .overlay { position: absolute; inset: 0 auto 0 0; z-index: 5; width: min(320px, 85vw); border-right: 1px solid var(--border); box-shadow: var(--shadow); }
  main { display: grid; grid-template-rows: auto minmax(0, 1fr) auto; min-width: 0; min-height: 0; height: 100%; background: var(--bg); }
  .query { display: grid; grid-template-rows: auto minmax(0, 1fr) auto; min-width: 0; min-height: 0; }
  .wait { padding: 16px; }
  .wait button { margin-top: 8px; }
</style>
