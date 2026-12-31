<script lang="ts">
  import { api, errorText } from "../lib/api";
  import { report } from "../lib/app.svelte";
  import { catalog, type CatalogObject } from "../lib/catalog.svelte";
  import { copyText } from "../lib/clipboard";

  interface Named {
    name: string;
    definition: string;
  }
  interface Info {
    comment: string | null;
    columns: { name: string; typeName: string; nullable: boolean; default: string | null; comment: string | null; identity: string; generated: string }[];
    indexes: Named[];
    constraints: (Named & { kind: string })[];
    triggers: Named[];
    ddl: string | null;
  }

  let { connectionId, object }: { connectionId: string; object: CatalogObject } = $props();

  let info = $state.raw<Info>();
  let error = $state<string>();

  $effect(() => {
    void catalog.version;
    let current = true;
    const query = new URLSearchParams({ kind: object.kind, oid: String(object.oid) });
    api<Info>("GET", `/connections/${connectionId}/catalog/details?${query}`).then(
      (loaded) => {
        if (current) [info, error] = [loaded, undefined];
      },
      (e) => {
        if (current) error = errorText(e);
      },
    );
    return () => (current = false);
  });

  function value(column: Info["columns"][number]) {
    if (column.identity) return `identity, ${column.identity === "a" ? "always" : "by default"}`;
    if (column.generated) return `generated: ${column.default}`;
    return column.default ?? "";
  }
</script>

<section aria-label="Details">
  <h2>{object.name}</h2>
  <p class="muted">{object.kind} in {object.schema}</p>
  {#if error}
    <p class="error" role="alert">{error}</p>
  {:else if info}
    {#if info.comment}<p>{info.comment}</p>{/if}
    {#if info.columns.length}
      <h3>Columns</h3>
      <div class="scroll">
        <table>
          <thead><tr><th>Name</th><th>Type</th><th>NULL</th><th>Default</th><th>Comment</th></tr></thead>
          <tbody>
            {#each info.columns as column (column.name)}
              <tr>
                <td>{column.name}</td><td>{column.typeName}</td><td>{column.nullable ? "allowed" : "no"}</td>
                <td>{value(column)}</td><td class="text">{column.comment ?? ""}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
    {@render list("Keys and constraints", info.constraints)}
    {@render list("Indexes", info.indexes)}
    {@render list("Triggers", info.triggers)}
    <h3>DDL</h3>
    {#if info.ddl}
      <div class="ddl">
        <button onclick={() => report(copyText(info!.ddl!))}>Copy</button>
        <!-- Focusable, so that the keyboard can scroll it. -->
        <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
        <pre tabindex="0">{info.ddl}</pre>
      </div>
    {:else}
      <p class="muted">Postgres has no definition to show for this kind of object.</p>
    {/if}
  {/if}
</section>

{#snippet list(title: string, items: Named[])}
  {#if items.length}
    <h3>{title}</h3>
    <dl>
      {#each items as item (item.name)}
        <div><dt>{item.name}</dt><dd>{item.definition}</dd></div>
      {/each}
    </dl>
  {/if}
{/snippet}

<style>
  section { height: 100%; padding: 20px 24px; overflow: auto; }
  section > :global(p) { margin-top: 4px; }
  h3 { margin: 20px 0 8px; font-size: 14px; }
  .scroll { overflow-x: auto; }
  table { border-collapse: collapse; font: 12px/1.6 var(--mono); }
  th { color: var(--muted); font: 500 12px/1.5 var(--sans); text-align: left; }
  th, td { padding: 4px 24px 4px 0; border-bottom: 1px solid var(--border); vertical-align: top; }
  td.text { font-family: var(--sans); }
  dl { display: grid; gap: 8px; margin: 0; font: 12px/1.6 var(--mono); overflow-wrap: anywhere; }
  dt { font-weight: 600; }
  dd { margin: 0; color: var(--muted); }
  .ddl { position: relative; }
  .ddl button { position: absolute; top: 8px; right: 8px; background: var(--surface); }
  pre { margin: 0; padding: 12px 16px; overflow: auto; border: 1px solid var(--border); border-radius: 10px; background: var(--surface); font: 12px/1.6 var(--mono); }
</style>
