<script lang="ts">
  import { errorText } from "../lib/api";
  import { app } from "../lib/app.svelte";
  import { history, type HistoryItem } from "../lib/history.svelte";
  import { openMenu } from "../lib/menu.svelte";
  import { report } from "../lib/app.svelte";
  import { copyText } from "../lib/clipboard";
  import { openPast, runPast } from "../lib/run.svelte";
  import { tabs } from "../lib/tabs.svelte";
  import { duration, rowCount, when } from "../lib/time";
  import Empty from "./Empty.svelte";
  import Icon from "./Icon.svelte";

  /** The latest statements of the selected connection. The full history has the rest. */
  const SHOWN = 60;
  let q = $state("");
  let items = $state.raw<HistoryItem[]>();
  let error = $state<string>();

  $effect(() => {
    void history.version;
    const filter = { connectionId: app.connectionId, q: q.trim(), limit: SHOWN };
    let current = true;
    const timer = setTimeout(() => {
      history.load(filter).then(
        (found) => current && ([items, error] = [found, undefined]),
        (e) => current && (error = errorText(e)),
      );
    }, items ? 120 : 0);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  });

  function actions(event: MouseEvent, item: HistoryItem) {
    event.preventDefault();
    openMenu({ x: event.clientX, y: event.clientY }, when(item.at), [
      { label: "Open in a new tab", icon: "open", run: () => void openPast(item) },
      { label: "Run again", icon: "play", run: () => runPast(item) },
      { label: "Copy", icon: "copy", run: () => report(copyText(item.sql)) },
      { label: item.pinned ? "Unpin" : "Pin", icon: "pin", run: () => report(history.pin(item)) },
      null,
      { label: "Delete", icon: "trash", danger: true, run: () => report(history.remove(item)) },
    ], duration(item.ms));
  }

  const icons = { ok: "check", failed: "alert", cancelled: "stop" } as const;
  const words = { ok: "Succeeded", failed: "Failed", cancelled: "Cancelled" };
</script>

<div class="panel">
  <div class="head">
    <input type="search" aria-label="Search recent statements" placeholder="Search history…" bind:value={q} />
    <button class="icon" aria-label="Open the full history" title="Open the full history" onclick={() => tabs.openView({ kind: "history" })}>
      <Icon name="open" />
    </button>
  </div>
  {#if error}
    <p class="error note" role="alert">{error}</p>
  {:else if items && !items.length}
    {#if q.trim()}<p class="muted note">No matches</p>
    {:else}<Empty icon="history" title="No statements yet">What you run appears here.</Empty>{/if}
  {:else}
    <ul aria-label="Recent statements">
      {#each items ?? [] as item (item.id)}
        <li>
          <button class="quiet" oncontextmenu={(event) => actions(event, item)} onclick={() => openPast(item)}>
            <code>{item.sql.replace(/\s+/g, " ").slice(0, 200)}</code>
            <span class="muted numeric">
              <span class={item.status} title={words[item.status]}><Icon name={icons[item.status]} /></span>
              {when(item.at)} · {duration(item.ms)}{item.rows === null ? "" : ` · ${rowCount(item.rows, item.rowsPartial)}`}
              {#if item.pinned}<Icon name="pin" filled />{/if}
            </span>
          </button>
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .panel { display: grid; grid-template-rows: auto minmax(0, 1fr); min-height: 0; }
  .head { display: flex; gap: 6px; padding: 0 6px 8px 10px; }
  input { border-color: var(--border) !important; }
  .note { padding: 8px 14px; }
  ul { margin: 0; padding: 0 6px 8px; overflow: auto; list-style: none; scrollbar-width: thin; }
  li button { display: grid; justify-content: stretch; gap: 2px; width: 100%; padding: 6px 10px; text-align: left; }
  code { overflow: hidden; font: 12px/18px var(--mono); text-overflow: ellipsis; }
  li button > span { display: flex; align-items: center; gap: 5px; font-size: 11px; font-weight: 400; }
  li :global(svg) { width: 12px; height: 12px; }
  li span span { display: grid; }
  .ok { color: var(--success-text); }
  .failed { color: var(--danger-text); }
  .cancelled { color: var(--warning-text); }
</style>
