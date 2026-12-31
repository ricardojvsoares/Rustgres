<script lang="ts">
  import { flushSync } from "svelte";
  import { ApiFail, errorText } from "../lib/api";
  import { app, report } from "../lib/app.svelte";
  import { closing, ignoreHeldKey } from "../lib/dialog";
  import { incomplete, prepare, type Choice, type ExportOf, type Format } from "../lib/export";
  import { canHoldFormulas, FORMATS, isScript, notes, refusal, selectionNotes } from "../lib/export-notes";
  import type { Selected } from "../lib/result.svelte";

  let props: ExportOf = $props();

  const uid = $props.id();
  const LAST = "export-format";
  const NOT_STORED = "The selected rows are not in the database yet. Apply them first.";
  const last = localStorage.getItem(LAST);
  // svelte-ignore state_referenced_locally
  const { tab } = props;

  // svelte-ignore state_referenced_locally
  let result = $state.raw(props.result);
  // svelte-ignore state_referenced_locally
  let selected = $state.raw(props.part);
  // svelte-ignore state_referenced_locally
  let onlySelected = $state(!!props.selection && !!props.part);
  // svelte-ignore state_referenced_locally
  let format = $state<Format>(props.format ?? FORMATS.find(({ value }) => value === last)?.value ?? "csv");
  // For a query these start empty, because a guess could write to the wrong table.
  let schema = $state(tab.table?.object.schema ?? "");
  let table = $state(tab.table?.object.name ?? "");
  let harmlessFormulas = $state(false);
  /** What goes on, or nothing. */
  let work = $state<"" | "reading" | "checking">("");
  let error = $state("");
  /** Whether the rows were read again, and the file lacks something that was not said before. */
  let look = $state(false);
  /** Whether the table was left empty. */
  let nameless = $state(false);

  let dialog: HTMLDialogElement;
  let schemaField = $state<HTMLInputElement>();
  let tableField = $state<HTMLInputElement>();

  /** Aborted once the panel is closed. What arrives later must not start a download. */
  const closed = new AbortController();
  const { close, events } = closing(() => dialog, () => {
    closed.abort();
    if (work === "reading") report(tab.cancel());
    app.exportPanel = null;
    focusRows();
  });

  /**
   * Gives the focus to the rows when closing left it nowhere: rows that were read again have a new grid, and
   * "Export…" cannot be used while a query runs or a file is written.
   */
  function focusRows() {
    const now = document.activeElement;
    if (!now || now === document.body || now.matches(":disabled") || dialog?.contains(now)) tab.shown?.grid?.focus();
  }

  $effect(() => {
    dialog.showModal();
    dialog.querySelector<HTMLInputElement>("input:checked")!.focus();
    // It also goes away when the login ends.
    return () => closed.abort();
  });

  const about = $derived(FORMATS.find(({ value }) => value === format)!.about);
  const part = $derived(onlySelected ? selected : undefined);
  const all = $derived(incomplete(result));
  const missing = $derived(part ? incomplete(result, part) : all);
  /** Why this selection cannot be exported in any format. */
  const blocked = $derived(part && (!part.rows ? NOT_STORED : missing && !missing.rows ? missing.text : undefined));
  const lacks = $derived(
    !part ? notes(format, result, tab.table?.count ?? 0)
    : blocked ? []
    : selectionNotes(format, result, part, tab.table?.changesIn(result, part) ?? { rows: 0, sure: true }),
  );
  const refused = $derived(refusal(format, result, part));
  /** All that the user can read about what the file lacks. */
  const said = $derived([missing?.text, refused, ...lacks].filter(Boolean));
  const rows = $derived(result.total === undefined ? "All rows" : result.total === 1 ? "1 row" : `${result.total.toLocaleString("en")} rows`);
  const loaded = $derived(missing?.rows === 1 ? "the loaded row" : `the ${missing?.rows.toLocaleString("en")} loaded rows`);

  function sizeOf({ rows, added, columns }: Selected): string {
    if (!rows) return added === 1 ? "1 new row" : `${added.toLocaleString("en")} new rows`;
    const of = result.columns.length;
    const chosen = columns.length === of ? "all columns" : `${columns.length} of ${of.toLocaleString("en")} columns`;
    return `${rows === 1 ? "1 row" : `${rows.toLocaleString("en")} rows`}, ${chosen}`;
  }

  /**
   * Keeps the choices as they were asked for while something goes on, whether by mouse or by key, which clicks
   * too. With `disabled`, the field that was used would lose the focus.
   */
  function keepChoices(event: MouseEvent) {
    if (work && event.target instanceof HTMLInputElement) event.preventDefault();
  }

  function choice(): Choice {
    if (isScript(format)) return { format, table: { schema, name: table } };
    return canHoldFormulas(format) && harmlessFormulas ? { format, harmlessFormulas } : { format };
  }

  /** Has Postgres read the rows once more. Returns whether they are there. */
  async function readAgain(): Promise<boolean> {
    const before = tab.shown;
    const { failure } = tab;
    result.problem = null;
    if (tab.table) await tab.table.reload();
    else await tab.refine(result, result.refinement);
    if (tab.shown?.end && tab.shown !== before) {
      result = tab.shown;
      // The same numbers could mean other rows now.
      selected = undefined;
      return true;
    }
    // A failure from before is not the reason.
    const problem = result.problem ?? (tab.failure === failure ? null : tab.failure?.text);
    // It is said here, so not behind the panel as well.
    result.problem = null;
    if (problem) throw new Error(problem);
    // The user keeps the changes that are not applied.
    return false;
  }

  async function start(again: boolean) {
    if (work) return;
    error = "";
    look = false;
    if (blocked) {
      error = blocked;
      return;
    }
    nameless = isScript(format) && !(schema && table);
    if (nameless) return (schema ? tableField : schemaField)?.focus();
    try {
      if (again) {
        const before = said;
        work = "reading";
        if (!(await readAgain()) || closed.signal.aborted) return;
        if (said.some((text) => !before.includes(text))) {
          // A key that is still held was not meant for what is said now.
          ignoreHeldKey();
          look = true;
          return;
        }
      }
      work = "checking";
      const save = await prepare(tab, result, choice(), { part, signal: closed.signal });
      if (closed.signal.aborted) return;
      localStorage.setItem(LAST, format);
      close();
      report(save());
      // Only now "Export…" is disabled.
      flushSync();
      focusRows();
    } catch (e) {
      // That the result is closed is said with what can be done about it.
      if (!(e instanceof ApiFail && e.code === "expired")) error = errorText(e);
    } finally {
      work = "";
    }
  }
</script>

<dialog bind:this={dialog} aria-labelledby="{uid}-title" aria-describedby="{uid}-notes" {...events}>
  <form
    novalidate
    onclickcapture={keepChoices}
    onsubmit={(event) => {
      event.preventDefault();
      void start(!!missing?.again);
    }}
  >
    <h2 id="{uid}-title">Export {tab.table?.object.name ?? tab.title}</h2>
    <fieldset aria-describedby="{uid}-about">
      <legend>Format</legend>
      <div class="formats">
        {#each FORMATS as { value, name } (value)}
          <label><input type="radio" name="{uid}-format" {value} bind:group={format} aria-disabled={!!work} onchange={() => (error = "")} />{name}</label>
        {/each}
      </div>
    </fieldset>
    <p id="{uid}-about" class="muted" aria-live="polite">{about}</p>

    {#if selected}
      <fieldset>
        <legend>Rows</legend>
        <div class="rows">
          <!-- Those that are here can be all that there is to have. -->
          <label><input type="radio" name="{uid}-rows" value={false} bind:group={onlySelected} aria-disabled={!!work} onchange={() => (error = "")} />{all && !all.again ? "Loaded rows" : "All rows"}</label>
          <label><input type="radio" name="{uid}-rows" value={true} bind:group={onlySelected} aria-disabled={!!work} onchange={() => (error = "")} />Selection: {sizeOf(selected)}</label>
        </div>
      </fieldset>
    {/if}

    {#if isScript(format)}
      <div class="two">
        <div>
          <label for="{uid}-schema">Schema</label>
          <input id="{uid}-schema" bind:this={schemaField} bind:value={schema} readonly={!!work} autocomplete="off" spellcheck="false" aria-invalid={nameless && !schema} aria-describedby="{uid}-nameless" />
        </div>
        <div>
          <label for="{uid}-table">Table</label>
          <input id="{uid}-table" bind:this={tableField} bind:value={table} readonly={!!work} autocomplete="off" spellcheck="false" aria-invalid={nameless && !table} aria-describedby="{uid}-nameless" />
        </div>
        <p id="{uid}-nameless" class={nameless && !(schema && table) ? "error" : "muted"}>
          {nameless && !(schema && table) ? "Enter the schema and the table that the script writes to." : "The script writes to this table. Upper and lower case count."}
        </p>
      </div>
    {:else if canHoldFormulas(format)}
      <div class="option">
        <input id="{uid}-formulas" type="checkbox" bind:checked={harmlessFormulas} aria-disabled={!!work} aria-describedby="{uid}-formulas-help" />
        <div>
          <label for="{uid}-formulas">Make formulas harmless</label>
          <p id="{uid}-formulas-help" class="muted">
            Puts ' before texts that start like a formula of a spreadsheet. This changes the data, so do not import the file again.
          </p>
        </div>
      </div>
    {/if}

    <div id="{uid}-notes" class="notes" aria-live="polite">
      {#if blocked}
        {#if !error}<p class="warning">{blocked}</p>{/if}
      {:else if missing}
        <p class="warning">{missing.text}</p>
        {#if missing.again}<p>Reading the rows again runs the query once more, so they can differ from those on the screen.</p>{/if}
      {:else if !selected || (!part && result.total !== undefined)}
        <p>{rows}</p>
      {/if}
      {#each lacks as note (note)}<p>{note}</p>{/each}
      {#if refused && !blocked && !error}<p class="warning">{refused}</p>{/if}
    </div>
    {#if error}<p class="error" role="alert">{error}</p>{/if}

    <div class="actions">
      <span class="muted" role="status">{work === "reading" ? "Reading the rows again…" : work === "checking" ? "Asking the server…" : look ? "The rows were read again. Look at what is new above, then export them." : ""}</span>
      <button type="button" onclick={close}>Cancel</button>
      {#if missing?.again && missing.rows}
        <button type="button" onclick={() => start(false)}>Export {loaded}</button>
      {/if}
      <button class="primary">
        {!missing || blocked ? "Export" : part ? "Export anyway" : missing.again ? "Read again and export" : `Export ${loaded}`}
      </button>
    </div>
  </form>
</dialog>

<style>
  dialog { width: min(540px, 92vw); padding: 20px; overflow-wrap: anywhere; }
  form { display: grid; gap: 14px; }
  fieldset { min-width: 0; margin: 0; padding: 0; border: 0; }
  legend { margin-bottom: 6px; padding: 0; font-weight: 500; }
  .formats { display: grid; grid-template-columns: repeat(auto-fill, minmax(110px, 1fr)); gap: 6px; }
  .rows { display: grid; gap: 6px; }
  fieldset label { display: flex; align-items: center; gap: 8px; min-height: var(--control); padding: 0 10px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg); cursor: pointer; }
  fieldset label:has(:checked) { border-color: var(--accent); background: var(--selected); color: var(--on-selected); }
  .two { display: grid; grid-template-columns: 1fr 1fr; gap: 6px 12px; }
  .two label { display: block; margin-bottom: 4px; font-weight: 500; }
  .two p { grid-column: 1 / -1; }
  .option { display: flex; gap: 8px; }
  .option input { flex: none; margin-top: 2px; }
  /* The server mostly answers before this is seen. */
  label:has([aria-disabled="true"]), .option [aria-disabled="true"], .option [aria-disabled="true"] + div, input:read-only:not([type]) {
    opacity: 0.6; cursor: default; transition: opacity 0s 0.3s;
  }
  .notes { display: grid; gap: 6px; }
  .warning { color: var(--warning-text); }
  .actions { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 8px; }
  .actions span { flex: 1; }
</style>
