<script lang="ts">
  import { tick } from "svelte";
  import { currentConnection, report } from "../lib/app.svelte";
  import { takesFiles } from "../lib/files";
  import type { IconName } from "../lib/icons";
  import { openMenu } from "../lib/menu.svelte";
  import type { Tab } from "../lib/tab.svelte";
  import { tabs } from "../lib/tabs.svelte";
  import Icon from "./Icon.svelte";

  const color = $derived(currentConnection()?.color ?? "");

  const VIEWS = { history: "history", statistics: "chart", diagram: "diagram", import: "upload" } as const;
  const icon = (tab: Tab): IconName =>
    tab.view ? VIEWS[tab.view.kind] : tab.object ? (tab.object.kind.includes("view") ? "view" : tab.table ? "table" : "info") : "code";

  async function move(event: KeyboardEvent, tab: Tab) {
    const step = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
    if (!step) return;
    event.preventDefault();
    const visible = tabs.visible;
    const next = visible[(visible.indexOf(tab) + step + visible.length) % visible.length]!;
    tabs.select(next);
    // The SQL editor takes the focus when its tab is shown. Here it stays with the tabs.
    await tick();
    document.getElementById(`tab-${next.id}`)?.focus();
  }

  /** Closes one after the other, because each may ask. */
  async function closeAll(list: Tab[]) {
    for (const tab of list) await tabs.close(tab);
  }

  function actions(event: MouseEvent, tab: Tab) {
    event.preventDefault();
    const others = tabs.visible.filter((other) => other !== tab);
    openMenu({ x: event.clientX, y: event.clientY }, tab.title, [
      { label: "Close", icon: "close", shortcut: tab === tabs.active ? "Alt+W" : undefined, run: () => report(tabs.close(tab)) },
      { label: "Close others", disabled: !others.length, run: () => report(closeAll(others)) },
      { label: "Reopen closed tab", icon: "history", disabled: !tabs.canReopen, run: () => tabs.reopen() },
    ]);
  }
</script>

<div class="bar" data-color={color}>
  <!-- A tab list may hold only tabs, so it names them and the close buttons stay outside it. -->
  <div role="tablist" aria-label="Open tabs" aria-owns={tabs.visible.map((tab) => `tab-${tab.id}`).join(" ")}></div>
  <div class="tabs">
    {#each tabs.visible as tab (tab.id)}
      <!-- The keyboard has commands for closing and opening again. -->
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <span class={["tab", { active: tab === tabs.active }]} data-takes-files={takesFiles(tab)} oncontextmenu={(event) => actions(event, tab)}>
        <button
          id="tab-{tab.id}"
          role="tab"
          aria-selected={tab === tabs.active}
          tabindex={tab === tabs.active ? 0 : -1}
          onclick={() => tabs.select(tab)}
          onauxclick={(event) => event.button === 1 && report(tabs.close(tab))}
          onkeydown={(event) => move(event, tab)}
        >
          <Icon name={icon(tab)} />
          <span class="title">{tab.title}</span>
          {#if tab.running || tab.importing?.busy}<span class="running" title="Running"></span>{/if}
        </button>
        <button class="icon" aria-label="Close {tab.title}" onclick={() => report(tabs.close(tab))}>
          <Icon name="close" />
        </button>
      </span>
    {/each}
  </div>
  <button class="icon" aria-label="New tab" title="New tab" onclick={() => tabs.open()}><Icon name="plus" /></button>
</div>

<style>
  .bar { display: flex; align-items: center; gap: 4px; min-width: 0; height: 40px; padding: 0 8px; border-bottom: 1px solid var(--border); background: var(--chrome); }
  .tabs { display: flex; align-items: center; gap: 3px; min-width: 0; height: 100%; overflow-x: auto; scrollbar-width: none; }
  .tab { display: flex; align-items: center; flex: none; height: 30px; border: 1px solid transparent; border-radius: 8px; transition: background-color var(--quick); }
  .tab:hover { background: var(--raised); }
  .tab.active { border-color: var(--border); background: var(--bg); }
  .tab.active [role="tab"] :global(svg) { color: var(--mark); }
  [role="tab"] { height: 100%; min-height: 0; max-width: 220px; gap: 7px; padding: 0 2px 0 10px; border: 0; border-radius: 8px; background: transparent !important; color: var(--muted); font-size: 12px; }
  [role="tab"] :global(svg) { width: 14px; }
  .title { overflow: hidden; text-overflow: ellipsis; }
  .active [role="tab"] { color: var(--text); }
  .tab .icon { width: 24px; min-height: 24px; margin-right: 3px; }
  .tab .icon :global(svg) { width: 12px; }
  .tab:not(.active, :hover, :focus-within) .icon { opacity: 0; }
  .running { width: 7px; height: 7px; border-radius: 50%; background: var(--clay); animation: pulse 1.2s ease-in-out infinite; }
  @keyframes pulse { 50% { opacity: 0.35; } }
  [role="tab"]:focus-visible { outline-offset: -2px; }
</style>
