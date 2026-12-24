<script lang="ts">
  import { api, errorText } from "../lib/api";
  import { app } from "../lib/app.svelte";
  import type { CatalogObject } from "../lib/catalog.svelte";
  import { closing } from "../lib/dialog";
  import Icon from "./Icon.svelte";

  let { of }: { of: CatalogObject | { schema: string } } = $props();

  let dialog: HTMLDialogElement;
  const { close, events } = closing(() => dialog, () => (app.properties = null));
  let error = $state<string>();
  let facts = $state.raw<[string, string][]>();

  const object = $derived("oid" in of ? of : undefined);
  const name = $derived(object?.name ?? of.schema);
  const count = (value: number) => value.toLocaleString("en");

  function size(bytes: number): string {
    const units = ["bytes", "kB", "MB", "GB", "TB"];
    let unit = 0;
    let value = bytes;
    for (; value >= 1024 && unit < units.length - 1; unit++) value /= 1024;
    return `${unit ? value.toFixed(value < 10 ? 1 : 0) : value} ${units[unit]}`;
  }

  interface Details {
    owner: string | null;
    comment: string | null;
    estimate: number | null;
    totalBytes: number | null;
    indexBytes: number | null;
    columns: unknown[];
    indexes: unknown[];
    constraints: unknown[];
    triggers: unknown[];
  }

  async function read(object: CatalogObject): Promise<[string, string][]> {
    const query = new URLSearchParams({ kind: object.kind, oid: String(object.oid) });
    const info = await api<Details>("GET", `/connections/${app.connectionId}/catalog/details?${query}`);
    const known: [string, string | null | false][] = [
      ["Kind", object.kind],
      ["Schema", object.schema],
      ["Owner", info.owner],
      ["Comment", info.comment],
      ["Rows", info.estimate !== null && `about ${count(info.estimate)}`],
      ["Size with indexes", info.totalBytes !== null && size(info.totalBytes)],
      ["Size of indexes", info.indexBytes !== null && size(info.indexBytes)],
      ["Columns", !!info.columns.length && count(info.columns.length)],
      ["Keys and constraints", !!info.constraints.length && count(info.constraints.length)],
      ["Indexes", !!info.indexes.length && count(info.indexes.length)],
      ["Triggers", !!info.triggers.length && count(info.triggers.length)],
      ["Object ID", String(object.oid)],
    ];
    return known.filter((fact): fact is [string, string] => !!fact[1]);
  }

  async function readSchema(schema: string): Promise<[string, string][]> {
    const info = await api<{ owner: string; comment: string | null; tables: number; views: number; functions: number }>(
      "GET", `/connections/${app.connectionId}/catalog/schema?${new URLSearchParams({ name: schema })}`,
    );
    return [
      ["Owner", info.owner],
      ...(info.comment ? [["Comment", info.comment] as [string, string]] : []),
      ["Tables", count(info.tables)],
      ["Views", count(info.views)],
      ["Functions", count(info.functions)],
    ];
  }

  $effect(() => {
    dialog.showModal();
    (object ? read(object) : readSchema(of.schema)).then((found) => (facts = found), (e) => (error = errorText(e)));
  });
</script>

<dialog bind:this={dialog} aria-label="Properties of {name}" {...events} onclick={(event) => event.target === dialog && close()}>
  <div class="box">
    <header>
      <div><h2>{name}</h2><p class="muted">{object ? object.kind : "schema"}</p></div>
      <button class="icon" aria-label="Close" onclick={close}><Icon name="close" /></button>
    </header>
    {#if error}
      <p class="error" role="alert">{error}</p>
    {:else if facts}
      <dl>{#each facts as [label, value] (label)}<dt>{label}</dt><dd>{value}</dd>{/each}</dl>
    {:else}
      <p class="muted">Loading…</p>
    {/if}
  </div>
</dialog>

<style>
  dialog { width: min(420px, 92vw); padding: 0; }
  .box { padding: 18px 20px 20px; }
  header { display: flex; justify-content: space-between; gap: 12px; margin-bottom: 14px; }
  h2 { overflow-wrap: anywhere; }
  dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 8px 20px; margin: 0; }
  dt { color: var(--muted); }
  dd { margin: 0; overflow-wrap: anywhere; text-align: right; font-variant-numeric: tabular-nums; }
</style>
