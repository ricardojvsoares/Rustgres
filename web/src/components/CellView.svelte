<script lang="ts">
  import { report } from "../lib/app.svelte";
  import { closing } from "../lib/dialog";
  import { copyText } from "../lib/grid/text";
  import Icon from "./Icon.svelte";

  interface Props {
    column: string;
    typeName: string;
    value: string | null;
    /** Set when only the start of the value is available. */
    incomplete?: boolean;
    closed: () => void;
  }
  let { column, typeName, value, incomplete = false, closed }: Props = $props();

  let dialog: HTMLDialogElement;
  const { close, events } = closing(() => dialog, () => closed());
  let formatted = $state(true);
  const isJson = $derived(typeName === "json" || typeName === "jsonb");
  const pretty = $derived.by(() => {
    if (!isJson || value === null || incomplete) return null;
    try {
      return JSON.stringify(JSON.parse(value), null, 2);
    } catch {
      return null;
    }
  });
  const bytes = $derived(new TextEncoder().encode(value ?? "").length);

  $effect(() => dialog.showModal());
</script>

<dialog bind:this={dialog} aria-label="Value of {column}" {...events}>
  <header>
    <h2>{column}</h2>
    <span class="muted">{typeName} · {value === null ? "NULL" : `${bytes.toLocaleString("en")} bytes`}</span>
    <span class="space"></span>
    {#if pretty !== null}
      <label><input type="checkbox" bind:checked={formatted} /> Format</label>
    {/if}
    <button onclick={() => report(copyText(value ?? ""))}>Copy</button>
    <button class="icon" aria-label="Close" onclick={close}><Icon name="close" /></button>
  </header>
  {#if incomplete}<p class="note">Only the start of this value is available.</p>{/if}
  <!-- Focusable, so that the keyboard can scroll it. -->
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <pre tabindex="0">{formatted && pretty !== null ? pretty : value}</pre>
</dialog>

<style>
  dialog { width: min(900px, 90vw); max-height: 80vh; padding: 0; border: 1px solid var(--border); border-radius: 6px; background: var(--surface); color: var(--text); }
  dialog[open] { display: grid; grid-template-rows: auto auto minmax(0, 1fr); }
  dialog::backdrop { background: rgb(0 0 0 / 0.5); }
  header { display: flex; align-items: center; gap: 8px; padding: 8px 8px 8px 16px; border-bottom: 1px solid var(--border); }
  .space { flex: 1; }
  label { display: flex; align-items: center; gap: 6px; }
  .note { padding: 8px 16px; color: var(--warning-text); }
  pre { grid-row: 3; margin: 0; padding: 12px 16px; overflow: auto; font: 13px/1.5 var(--mono); white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
