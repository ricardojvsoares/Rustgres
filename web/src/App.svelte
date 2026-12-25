<script lang="ts">
  import { errorText } from "./lib/api";
  import { app, start } from "./lib/app.svelte";
  import { handleShortcut } from "./lib/commands";
  import { ignoreHeldKey } from "./lib/dialog";
  import { dragFile } from "./lib/files";
  import { load } from "./lib/load";
  import { menu } from "./lib/menu.svelte";
  import { saved } from "./lib/saved.svelte";
  import ConnectionForm from "./components/ConnectionForm.svelte";
  import Connections from "./components/Connections.svelte";
  import Dialog from "./components/Dialog.svelte";
  import Icon from "./components/Icon.svelte";
  import Login from "./components/Login.svelte";
  import Menu from "./components/Menu.svelte";
  import Palette from "./components/Palette.svelte";
  import Properties from "./components/Properties.svelte";
  import SaveQuery from "./components/SaveQuery.svelte";
  import TopBar from "./components/TopBar.svelte";
  import Workspace from "./components/Workspace.svelte";

  start();

  /** Where the focus was before the button that dismisses a message got it. */
  let before: HTMLElement | null = null;

  function dismiss() {
    app.notice = null;
    // The button is gone, and a key that is still held was meant for it.
    ignoreHeldKey();
    before?.focus();
  }

  /** Without the download nothing opens, so Settings are closed again. Shortcuts wait for as long as they are open. */
  async function loadSettings() {
    try {
      return (await load(() => import("./components/Settings.svelte"))).default;
    } catch (e) {
      app.settings = null;
      app.notice = errorText(e);
    }
  }
</script>

<svelte:window onkeydowncapture={handleShortcut} ondragover={dragFile} ondragleave={dragFile} ondrop={dragFile} />

{#if app.loggedIn === false}
  <Login />
{:else if app.loggedIn}
  <div class="page">
    {#if app.connections.length}<TopBar />{/if}
    {#if app.form === "choose"}
      <Connections />
    {:else if app.form}
      {#key app.form}
        <ConnectionForm editing={app.form === "new" ? null : app.form} />
      {/key}
    {:else}
      <Workspace />
    {/if}
  </div>
{/if}

{#if app.notice}
  <div class="notice" role="alert">
    <span>{app.notice}</span>
    <button class="icon" aria-label="Dismiss" onfocus={(event) => (before = event.relatedTarget as HTMLElement | null)} onclick={dismiss}><Icon name="close" /></button>
  </div>
{/if}

{#if app.palette}
  {#key app.palette}<Palette mode={app.palette} />{/key}
{/if}

{#if app.properties}<Properties of={app.properties} />{/if}
{#if saved.draft}<SaveQuery draft={saved.draft} />{/if}
{#if app.settings}
  {#await loadSettings() then Settings}
    <Settings />
  {/await}
{/if}
{#if menu.open}
  {#key menu.open}<Menu open={menu.open} />{/key}
{/if}

{#if app.question}
  <Dialog question={app.question} />
{/if}

<style>
  .page { display: grid; grid-template-rows: auto minmax(0, 1fr); height: 100%; }
  .page > :global(:only-child) { grid-row: 1 / -1; }
  .notice {
    position: fixed; right: 16px; bottom: 44px; z-index: 10; display: flex; align-items: center; gap: 8px;
    max-width: 480px; padding: 8px 8px 8px 16px; border: 1px solid var(--border); border-radius: 10px; background: var(--popover);
    box-shadow: var(--shadow); overflow-wrap: anywhere; white-space: pre-line;
  }
</style>
