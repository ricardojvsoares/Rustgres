<script lang="ts">
  import { report } from "../lib/app.svelte";
  import { explain } from "../lib/commands";
  import { ignoreHeldKey } from "../lib/dialog";
  import { resting, wayBack } from "../lib/focus.svelte";
  import { openMenu } from "../lib/menu.svelte";
  import { focusEditor, format, run, runAll } from "../lib/run.svelte";
  import { saved } from "../lib/saved.svelte";
  import { shortcutText } from "../lib/shortcut";
  import type { Tab } from "../lib/tab.svelte";
  import Icon from "./Icon.svelte";

  let { tab }: { tab: Tab } = $props();

  const { onfocus, back } = wayBack();

  function stop() {
    report(tab.cancel());
    back();
  }

  /** Once for each press. A key that is still held would run it again and again. */
  const once = (act: () => void) => () => {
    ignoreHeldKey();
    act();
  };

  /** A click leaves the focus where it is, mostly in the text. Otherwise Space would run the query again. */
  const onmousedown = (event: MouseEvent) => event.preventDefault();

  /** Its buttons are gone with the transaction, so the focus moves on at once. */
  const endWith = (sql: "commit" | "rollback") =>
    once(() => {
      report(tab.run(sql));
      focusEditor();
    });

  const empty = $derived(!tab.sql.trim());
  const busy = $derived(tab.running || tab.loading || tab.exporting);
</script>

<div class="bar" role="toolbar" aria-label="Query">
  <button class="primary" title="Run the selection, or the statement at the cursor" disabled={empty} {onmousedown} {...resting(tab.running, once(() => run(tab)))}>
    <Icon name="play" filled />Run <kbd data-keys={shortcutText("Ctrl+Enter")}></kbd>
  </button>
  <button title="Run everything ({shortcutText('Ctrl+Shift+Enter')})" disabled={empty} {onmousedown} {...resting(tab.running, once(() => runAll(tab)))}>
    <Icon name="forward" />Run all
  </button>
  <button title="Stop (Esc)" disabled={!busy} {onfocus} onclick={stop}><Icon name="stop" />Stop</button>
  <span class="line"></span>
  <button class="quiet" title="Format ({shortcutText('Ctrl+Shift+F')})" disabled={empty} onclick={() => report(format(tab))}>
    <Icon name="format" />Format
  </button>
  <button
    class="quiet"
    aria-haspopup="menu"
    disabled={empty}
    {...resting(tab.running, (event) =>
      openMenu(event.currentTarget, "Execution plan", [
        { label: "Explain", icon: "plan", shortcut: "Alt+E", run: () => explain(false) },
        { label: "Explain analyze", icon: "history", shortcut: "Alt+Shift+E", run: () => explain(true) },
      ]))}
  >
    <Icon name="plan" />Explain
  </button>
  <button class="quiet" title="Save ({shortcutText('Ctrl+S')})" disabled={empty} onclick={() => report(saved.saveTab(tab))}>
    <Icon name="save" />Save
  </button>
  <span class="space"></span>
  {#if tab.tx !== "auto"}
    <span class={["tx", tab.tx]}>{tab.tx === "open" ? "Open transaction" : "Transaction failed"}</span>
    {#if tab.tx === "open"}
      <button disabled={tab.running} onclick={endWith("commit")}>Commit</button>
    {/if}
    <button disabled={tab.running} onclick={endWith("rollback")}>Roll back</button>
  {/if}
</div>

<style>
  .bar { display: flex; align-items: center; gap: 6px; min-width: 0; height: 44px; padding: 0 12px; border-bottom: 1px solid var(--border); background: var(--bg); overflow-x: auto; scrollbar-width: none; }
  button { flex: none; padding: 0 10px; }
  button :global(svg) { width: 14px; }
  .line { flex: none; width: 1px; height: 18px; margin: 0 4px; background: var(--border); }
  .space { flex: 1; }
  .tx { flex: none; padding: 2px 9px; border-radius: 6px; background: var(--clay-soft); color: var(--on-clay-soft); font-size: 12px; font-weight: 500; }
  .tx.failed { background: var(--danger-soft); color: var(--danger-text); }
</style>
