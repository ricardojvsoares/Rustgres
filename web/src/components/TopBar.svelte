<script lang="ts">
  import { app, currentConnection, nextTheme, selectConnection } from "../lib/app.svelte";
  import { toggleTree, treeShown } from "../lib/layout.svelte";
  import { shortcutText } from "../lib/shortcut";
  import Brand from "./Brand.svelte";
  import Icon from "./Icon.svelte";

  const connection = $derived(currentConnection());
  const themeIcon = { system: "system", dark: "moon", light: "sun" } as const;
</script>

<header>
  {#if !app.form}
    <button class="icon" aria-label="Sidebar" title="Show or hide the sidebar ({shortcutText('Alt+B')})" aria-pressed={treeShown()} onclick={toggleTree}>
      <Icon name="sidebar" />
    </button>
  {/if}
  <span class="brand"><Brand size={22} /><strong>Rustgres</strong></span>
  <span class="connection" data-color={connection?.color ?? ""}>
    <span class="mark"></span>
    <select
      aria-label="Connection"
      value={app.connectionId}
      onchange={(event) => selectConnection(event.currentTarget.value)}
    >
      {#each app.connections as c (c.id)}
        <option value={c.id}>{c.name === c.database ? c.name : `${c.name} / ${c.database}`}</option>
      {/each}
    </select>
    <Icon name="down" />
  </span>
  {#if connection?.readOnly}<span class="chip">Read-only</span>{/if}
  {#if connection && connection.id !== "env"}
    <button class="icon" aria-label="Edit connection" title="Edit connection" onclick={() => (app.form = connection)}>
      <Icon name="edit" />
    </button>
  {/if}
  <button class="icon" aria-label="Add connection" title="Add connection" onclick={() => (app.form = "new")}>
    <Icon name="plus" />
  </button>
  <span class="space"></span>
  <button class="search" aria-label="Commands" onclick={() => (app.palette = "commands")}>
    <Icon name="search" /><span>Commands</span><kbd data-keys={shortcutText("Ctrl+K")}></kbd>
  </button>
  <button class="icon" aria-label="Theme: {app.theme}" title="Theme: {app.theme}" onclick={nextTheme}>
    <Icon name={themeIcon[app.theme]} />
  </button>
  <button class="icon" aria-label="Settings" title="Settings ({shortcutText('Ctrl+,')})" onclick={() => (app.settings = "general")}>
    <Icon name="settings" />
  </button>
</header>

<style>
  header { display: flex; align-items: center; gap: 4px; min-width: 0; height: 48px; padding: 0 10px; border-bottom: 1px solid var(--border); background: var(--chrome); }
  .brand { display: inline-flex; align-items: center; gap: 8px; margin: 0 14px 0 4px; }
  strong { font-size: 14px; font-weight: 600; letter-spacing: -0.2px; }
  .connection { position: relative; display: inline-flex; align-items: center; min-width: 0; }
  .mark { position: absolute; left: 11px; width: 8px; height: 8px; border-radius: 50%; background: var(--mark); pointer-events: none; }
  .connection :global(svg) { position: absolute; right: 8px; width: 12px; color: var(--muted); pointer-events: none; }
  select { width: auto; min-width: 0; max-width: min(300px, 100%); padding: 0 28px 0 27px !important; border-color: var(--border) !important; border-radius: 8px !important; font-weight: 500; text-overflow: ellipsis; appearance: none; cursor: pointer; }
  select:hover { border-color: var(--field) !important; }
  .chip { flex: none; margin-left: 4px; padding: 1px 8px; border-radius: 6px; background: var(--clay-soft); color: var(--on-clay-soft); font-size: 11px; font-weight: 500; }
  .search { min-width: 190px; justify-content: flex-start; border-radius: 8px; color: var(--muted); font-weight: 400; }
  .search span { flex: 1; text-align: left; }
  .space { flex: 1; }
  @media (max-width: 760px) {
    strong, .search span, .search kbd, .chip { display: none; }
    .search { min-width: 0; }
    .brand { margin-right: 6px; }
  }
</style>
