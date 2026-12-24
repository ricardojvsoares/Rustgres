<script lang="ts">
  import { errorText } from "../lib/api";
  import { app } from "../lib/app.svelte";
  import { closing } from "../lib/dialog";
  import { saved, type Draft } from "../lib/saved.svelte";
  import { tabs } from "../lib/tabs.svelte";

  let { draft }: { draft: Draft } = $props();

  // svelte-ignore state_referenced_locally
  let fields = $state({ ...draft });
  let error = $state("");
  let failure = $state("");
  let busy = $state(false);
  let dialog: HTMLDialogElement;
  let name: HTMLInputElement;

  const { close, events } = closing(() => dialog, () => (saved.draft = null));

  $effect(() => {
    dialog.showModal();
    name.select();
  });

  async function store(asNew = false) {
    error = fields.name.trim() ? "" : "Enter a name.";
    if (error) return name.focus();
    busy = true;
    try {
      await saved.store({ ...fields, id: asNew ? undefined : fields.id }, tabs.active);
      close();
    } catch (e) {
      failure = errorText(e);
    } finally {
      busy = false;
    }
  }
</script>

<dialog bind:this={dialog} aria-labelledby="save-title" {...events}>
  <form
    novalidate
    onsubmit={(event) => {
      event.preventDefault();
      void store();
    }}
  >
    <h2 id="save-title">{fields.id === undefined ? "Save query" : "Edit saved query"}</h2>
    <div>
      <label for="save-name">Name</label>
      <input id="save-name" bind:this={name} bind:value={fields.name} autocomplete="off" aria-invalid={!!error} aria-describedby="save-error" />
      <p id="save-error" class="error">{error}</p>
    </div>
    <div class="two">
      <div>
        <label for="save-folder">Folder</label>
        <input id="save-folder" list="save-folders" bind:value={fields.folder} placeholder="Optional" autocomplete="off" />
        <datalist id="save-folders">{#each saved.folders as folder (folder)}<option value={folder}></option>{/each}</datalist>
      </div>
      <div>
        <label for="save-connection">Connection</label>
        <select id="save-connection" bind:value={fields.connectionId}>
          <option value={null}>Any</option>
          {#each app.connections as connection (connection.id)}<option value={connection.id}>{connection.name}</option>{/each}
        </select>
      </div>
    </div>
    <div>
      <label for="save-sql">SQL</label>
      <textarea id="save-sql" rows="7" bind:value={fields.sql} spellcheck="false"></textarea>
    </div>
    <label class="choice"><input type="checkbox" bind:checked={fields.favorite} />Favourite</label>
    {#if failure}<p class="error" role="alert">{failure}</p>{/if}
    <div class="actions">
      <button type="button" onclick={close}>Cancel</button>
      {#if fields.id !== undefined}<button type="button" disabled={busy} onclick={() => store(true)}>Save as new</button>{/if}
      <button class="primary" disabled={busy}>Save</button>
    </div>
  </form>
</dialog>

<style>
  dialog { width: min(520px, 92vw); padding: 20px; }
  form { display: grid; gap: 12px; }
  .two { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }
  label { display: block; margin-bottom: 4px; font-weight: 500; }
  .choice { display: flex; align-items: center; gap: 8px; margin: 0; font-weight: 400; }
  textarea { font: 12px/18px var(--mono); resize: vertical; }
  .error:empty { display: none; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 4px; }
</style>
