<script lang="ts">
  import type { PgFail } from "../lib/api";
  import { report } from "../lib/app.svelte";
  import type { Tab } from "../lib/tab.svelte";
  import EditConnection from "./EditConnection.svelte";
  import Icon from "./Icon.svelte";

  /** Without a tab, connecting again is not offered. */
  let { text, error, tab, connectionId = tab?.connectionId ?? null }: {
    text: string; error?: PgFail | null; tab?: Tab; connectionId?: string | null;
  } = $props();

  const stopped = $derived(error?.kind === "cancelled");
</script>

<div role="alert" class={{ stopped }}>
  <Icon name={stopped ? "stop" : "alert"} />
  <section>
    <p class={{ error: !stopped }}>{text}</p>
    {#if error?.detail}<p>{error.detail}</p>{/if}
    {#if error?.hint}<p>Hint: {error.hint}</p>{/if}
    {#if error?.sqlstate && !stopped}<p class="muted">SQLSTATE {error.sqlstate}</p>{/if}
    {#if error?.kind === "sshKey"}
      <EditConnection id={connectionId} />
    {:else if tab && error && ["connection", "refused"].includes(error.kind)}
      <button onclick={() => report(tab.reconnect())}><Icon name="plug" />Reconnect</button>
    {/if}
  </section>
</div>

<style>
  div { display: flex; gap: 10px; padding: 10px 12px; border: 1px solid color-mix(in srgb, var(--danger) 30%, transparent); border-radius: 8px; background: var(--danger-soft); overflow-wrap: anywhere; }
  div > :global(svg) { margin-top: 2px; color: var(--danger-text); }
  .stopped { border-color: var(--border); background: var(--surface); }
  .stopped > :global(svg) { color: var(--muted); }
  section { min-width: 0; font: 12px/1.6 var(--mono); }
  p { white-space: pre-wrap; }
  button { margin-top: 8px; font-family: var(--sans); font-size: 13px; }
</style>
