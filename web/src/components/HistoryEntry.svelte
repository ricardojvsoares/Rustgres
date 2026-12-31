<script lang="ts">
  import { app, report } from "../lib/app.svelte";
  import { copyText } from "../lib/clipboard";
  import { history, type HistoryItem } from "../lib/history.svelte";
  import { duration, rowCount, when } from "../lib/time";
  import Icon from "./Icon.svelte";

  interface Props {
    item: HistoryItem;
    open: (item: HistoryItem) => void;
    run: (item: HistoryItem) => void;
  }
  let { item, open, run }: Props = $props();

  const OUTCOMES = { ok: ["check", "Succeeded"], failed: ["alert", "Failed"], cancelled: ["stop", "Cancelled"] } as const;
  const [icon, outcome] = $derived(OUTCOMES[item.status]);
  const connection = $derived(app.connections.find((c) => c.id === item.connectionId));
</script>

<li>
  <div class="facts">
    <span class={["outcome", item.status]}><Icon name={icon} />{outcome}</span>
    <span class="muted numeric" title={new Date(item.at * 1000).toLocaleString()}>{when(item.at)}</span>
    <span class="chip" data-color={connection?.color ?? ""}><span class="mark"></span>{connection?.name ?? "Deleted connection"}</span>
    <span class="muted numeric">
      {duration(item.ms)}{item.rows === null ? "" : ` · ${rowCount(item.rows, item.rowsPartial)}`}
    </span>
    <span class="space"></span>
    <span class="actions">
      <button class="icon" aria-label="Open in a new tab" title="Open in a new tab" onclick={() => open(item)}><Icon name="open" /></button>
      <button class="icon" aria-label="Run again" title="Run again" onclick={() => run(item)}><Icon name="play" /></button>
      <button class="icon" aria-label="Copy" title="Copy" onclick={() => report(copyText(item.sql))}><Icon name="copy" /></button>
      <button class="icon" aria-label="Delete" title="Delete" onclick={() => report(history.remove(item))}><Icon name="trash" /></button>
    </span>
    <button
      class={["icon", { pinned: item.pinned }]}
      aria-label={item.pinned ? "Unpin" : "Pin"}
      title={item.pinned ? "Unpin" : "Pin, to keep it when the history is cleared"}
      onclick={() => report(history.pin(item))}
    >
      <Icon name="pin" filled={item.pinned} />
    </button>
  </div>
  <code>{item.sql.slice(0, 2000)}</code>
  {#if item.error}<p class={item.status === "failed" ? "error" : "muted"}>{item.error}</p>{/if}
</li>

<style>
  li { padding: 8px 10px 10px 14px; border: 1px solid var(--border); border-radius: 10px; background: var(--bg); transition: border-color var(--quick); }
  li:hover { border-color: var(--field); }
  .facts { display: flex; align-items: center; gap: 12px; min-width: 0; font-size: 12px; white-space: nowrap; }
  .outcome { display: inline-flex; align-items: center; gap: 5px; width: 88px; font-weight: 500; }
  .outcome :global(svg) { width: 14px; }
  .ok { color: var(--success-text); }
  .failed { color: var(--danger-text); }
  .cancelled { color: var(--warning-text); }
  .chip { display: inline-flex; align-items: center; gap: 6px; max-width: 200px; overflow: hidden; padding: 1px 8px; border-radius: 6px; background: var(--raised); text-overflow: ellipsis; }
  .mark { flex: none; width: 7px; height: 7px; border-radius: 50%; background: var(--mark); }
  .space { flex: 1; }
  .actions { display: flex; opacity: 0.55; transition: opacity var(--quick); }
  li:hover .actions, li:focus-within .actions { opacity: 1; }
  .icon { width: 28px; min-height: 28px; }
  .icon.pinned { color: var(--warning-text); }
  code { display: -webkit-box; margin-top: 4px; overflow: hidden; font: 12px/18px var(--mono); overflow-wrap: anywhere; white-space: pre-wrap; -webkit-box-orient: vertical; -webkit-line-clamp: 4; line-clamp: 4; }
  p { margin-top: 6px; font-size: 12px; overflow-wrap: anywhere; }
</style>
