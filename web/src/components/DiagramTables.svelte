<script lang="ts">
  import { closing } from "../lib/dialog";

  interface Props {
    all: { oid: number; name: string }[];
    chosen: number[];
    done: (list: number[]) => void;
    closed: () => void;
  }
  let { all, chosen, done, closed }: Props = $props();

  /** As on the server. More cannot be read at once, and would take long to lay out. */
  const MOST = 60;

  let dialog: HTMLDialogElement;
  const { close, events } = closing(() => dialog, () => closed());
  let q = $state("");
  // svelte-ignore state_referenced_locally
  let picked = $state(chosen);
  const shown = $derived(all.filter(({ name }) => name.toLowerCase().includes(q.trim().toLowerCase())));

  $effect(() => dialog.showModal());
</script>

<dialog bind:this={dialog} aria-label="Tables in the diagram" {...events}>
  <form
    onsubmit={(event) => {
      event.preventDefault();
      if (picked.length && picked.length <= MOST) done(all.filter(({ oid }) => picked.includes(oid)).map(({ oid }) => oid));
    }}
  >
    <h2>Tables in the diagram</h2>
    <p class="muted">
      {all.length} {all.length === 1 ? "table" : "tables"}. {all.length > MOST ? `A diagram shows up to ${MOST}, so choose the ones that matter.` : ""}
    </p>
    <div class="tools">
      <input type="search" aria-label="Search tables" placeholder="Search tables…" bind:value={q} />
      <button type="button" onclick={() => (picked = [...new Set([...picked, ...shown.map(({ oid }) => oid)])].slice(0, MOST))}>All</button>
      <button type="button" onclick={() => (picked = picked.filter((oid) => !shown.some((table) => table.oid === oid)))}>None</button>
    </div>
    <div class="list">
      {#each shown as { oid, name } (oid)}
        <label><input type="checkbox" value={oid} bind:group={picked} />{name}</label>
      {/each}
    </div>
    <div class="actions">
      <button type="button" onclick={close}>Cancel</button>
      <button class="primary" disabled={!picked.length || picked.length > MOST}>Show {picked.length} {picked.length === 1 ? "table" : "tables"}</button>
    </div>
  </form>
</dialog>

<style>
  dialog { width: min(460px, 92vw); padding: 20px; }
  form { display: grid; gap: 10px; }
  .tools { display: flex; gap: 6px; }
  .list { display: grid; align-content: start; height: min(320px, 45vh); padding: 6px; overflow: auto; border: 1px solid var(--border); border-radius: 8px; }
  label { display: flex; align-items: center; gap: 8px; min-height: 28px; padding: 0 8px; border-radius: 6px; overflow-wrap: anywhere; }
  label:hover { background: var(--raised); }
  .actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 4px; }
</style>
