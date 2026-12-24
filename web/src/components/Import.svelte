<script lang="ts">
  import { tick } from "svelte";
  import { ApiFail, errorText } from "../lib/api";
  import { report } from "../lib/app.svelte";
  import { catalog } from "../lib/catalog.svelte";
  import { ENCODINGS, type Encoding, type FileType } from "../lib/import/decode";
  import { ImportState, problemsOf } from "../lib/import/state.svelte";
  import type { End, Now } from "../lib/import/transfer";
  import { fileSize, notWritten, summary, type Existing } from "../lib/import/words";
  import type { Tab, View } from "../lib/tabs.svelte";
  import { rowCount } from "../lib/time";
  import Empty from "./Empty.svelte";
  import Failure from "./Failure.svelte";
  import Icon from "./Icon.svelte";
  import ImportPreview from "./ImportPreview.svelte";
  import ImportProblems from "./ImportProblems.svelte";

  let { tab, view }: { tab: Tab; view: View } = $props();

  // It belongs to the tab, so that an import goes on while another tab is shown.
  // svelte-ignore state_referenced_locally
  const screen = (tab.importing ??= ImportState.open(tab, view as Extract<View, { kind: "import" }>)) as ImportState;

  const DELIMITERS = [[",", "Comma"], [";", "Semicolon"], ["\t", "Tab"], ["|", "Vertical bar"]] as const;
  const FORMATS: [FileType, string][] = [["csv", "CSV"], ["json", "JSON"], ["jsonl", "JSONL, one object per line"]];
  const EXISTING: [Existing, string][] = [
    ["keep", "Keep them, and add the rows of the file"],
    ["update", "Update those with the same key, and add the others"],
    ["leave", "Keep those with the same key, and add the others"],
    ["replace", "Delete them all first"],
  ];

  const uid = $props.id();
  let input: HTMLInputElement;
  let box: HTMLElement;
  let encoding = $state<HTMLSelectElement>();
  let otherDelimiter = $state(false);

  const step = $derived(screen.step);
  const csv = $derived(screen.csv);
  const known = $derived(DELIMITERS.some(([value]) => value === csv.delimiter));
  const other = $derived(otherDelimiter || !known);
  const place = $derived(screen.object ? `${screen.object.schema}.${screen.object.name}` : "");
  const schemas = $derived([...new Set([screen.schema, ...catalog.schemas.map((schema) => schema.name)])]);
  /** A view is no target, but it may be what the screen was opened with. */
  const tables = $derived.by(() => {
    const { object, tables = [] } = screen;
    return !object || tables.some((table) => table.oid === object.oid) ? tables : [object, ...tables];
  });
  const invalid = $derived(new Set(screen.misfits.filter(({ kind }) => kind === "invalid").map(({ row }) => row)).size);
  const changed = $derived(screen.misfits.filter(({ kind }) => kind === "changed").length);
  const least = $derived(screen.isCut ? "At least " : "");
  const names = (list: string[]) => (list.length > 12 ? `${list.slice(0, 12).join(", ")} and ${list.length - 12} more` : list.join(", "));
  const values = (count: number) => (count === 1 ? "1 value" : `${count.toLocaleString("en")} values`);

  /** What is on screen. A review can be confirmed only once the SQL is there. */
  const shown = () => (step.name === "review" && step.sql ? "ready" : step.name);

  // The focus follows to what the step is about. Coming back from another tab does not move it.
  // svelte-ignore state_referenced_locally
  let before = shown();
  $effect(() => {
    const now = shown();
    if (now === before) return;
    before = now;
    void tick().then(focusFirst);
  });

  /** The first one that can be used now. */
  const focusFirst = () => box.querySelector<HTMLElement>("[data-first]:not(:disabled)")?.focus();

  /** Where and when the review was asked for with the mouse. */
  let pressed = { x: 0, y: 0, at: -Infinity };
  /** Whether this is the second half of a double click there. It would confirm what nobody has seen. */
  const again = ({ clientX, clientY, detail, timeStamp }: MouseEvent) =>
    detail > 0 && timeStamp - pressed.at < 1000 && Math.hypot(clientX - pressed.x, clientY - pressed.y) < 8;

  /** The focus moves on to the next button. A key that is still held must not press that one too. */
  function hold(event: KeyboardEvent) {
    const { target } = event;
    if (event.repeat && event.key === "Enter" && target instanceof HTMLButtonElement && box.contains(target)) event.preventDefault();
  }

  function review(event: MouseEvent) {
    pressed = { x: event.clientX, y: event.clientY, at: event.timeStamp };
    report(screen.review());
  }

  function choose(event: Event & { currentTarget: HTMLInputElement }) {
    const [file] = event.currentTarget.files ?? [];
    if (file) screen.setFile(file);
    // The same file can then be chosen again, after it was corrected.
    event.currentTarget.value = "";
  }

  const share = (now: Now) => (screen.file!.size ? Math.floor((now.read / screen.file!.size) * 100) : 0);

  function heading(end: End) {
    if (end.kind === "saved") return `${place} has the rows of the file`;
    if (end.kind === "cancelled") return "The import was cancelled";
    return end.kind === "failed" ? "Nothing was imported" : "The rows may have been saved or not";
  }

  /** What Postgres said. The connection of an import cannot be opened again, so that is not offered. */
  const postgres = (error: unknown) =>
    error instanceof ApiFail && error.pg ? { ...error.pg, kind: "sql" as const } : null;

  /** Said aloud, a quarter at a time. */
  const said = $derived.by(() => {
    if (step.name !== "run") return "";
    if (step.cancelling) return "Cancelling";
    if (step.now.stuck) return "Rustgres is not answering";
    if (step.now.saving) return "Postgres is checking and writing the rows";
    const quarter = Math.floor(share(step.now) / 25) * 25;
    return quarter ? `${quarter}% sent` : "Sending the file";
  });
</script>

<svelte:window onkeydown={hold} />

<section class="import" aria-label="Import" data-takes-files={tab.id} bind:this={box}>
  <p class="sr-only" role="status" aria-label="Progress">{said}</p>
  <input bind:this={input} type="file" hidden accept=".csv,.tsv,.txt,.json,.jsonl,.ndjson,text/*,application/json" onchange={choose} />
  {#if step.name === "choose"}
    {@render choices()}
  {:else if step.name === "review"}
    <header>
      <h2>Review the import</h2>
      <button data-first={step.sql ? undefined : ""} onclick={() => screen.back()}>Back to the choices</button>
      <button
        class="primary"
        data-first={step.sql ? "" : undefined}
        disabled={!step.sql}
        onclick={(event) => again(event) || report(screen.run())}
      >Import</button>
    </header>
    <div class="scroll">
      <p>
        {screen.file!.name}, {fileSize(screen.file!.size)}, goes into {place}.
        {#if screen.existing === "replace"}<strong class="warning">Every row that is there now is deleted first. {screen.sideEffects}</strong>{/if}
        {#if screen.matches}Rows with the same <span class="names">{screen.keyColumns.join(", ")}</span> are {screen.existing === "update" ? "updated" : "left as they are"}.{/if}
        {#if screen.skipInvalid}Invalid rows are skipped and listed.{/if}
      </p>
      {@render notImported()}
      <p class="muted">The rows go to a temporary table first. Then this runs in one transaction. If anything fails, nothing changes.
        {#if screen.matches}EXPLAIN ANALYZE does run the INSERT, and tells how many rows were {screen.existing === "update" ? "updated" : "left"}.{/if}</p>
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <pre tabindex="0" role="region" aria-label="SQL to run">{step.sql ?? "Preparing…"}</pre>
    </div>
  {:else if step.name === "run"}
    {const { now, cancelling } = $derived(step)}
    <div class="scroll">
      <div class="progress">
        <h2>{cancelling ? "Cancelling…" : now.saving ? "Postgres is checking and writing the rows…" : "Sending the file…"}</h2>
        <p class="muted">{screen.file!.name} into {place}</p>
        <!-- Two elements, because Svelte makes a missing value 0. -->
        {#if now.saving}<progress aria-label="Import"></progress>{:else}<progress aria-label="Import" max="100" value={share(now)}></progress>{/if}
        <p class="numeric">
          {fileSize(now.read)} of {fileSize(screen.file!.size)} · {rowCount(now.rows)} read
        </p>
        {#if now.waiting}
          <p class="warning" role="alert">
            Rustgres is not answering. {now.stuck ? "It keeps what it has for 10 minutes." : "Trying again…"}
          </p>
        {/if}
        <div class="buttons">
          {#if now.stuck}<button class="primary" onclick={() => { screen.retry(); focusFirst(); }}>Try again</button>{/if}
          <button data-first disabled={cancelling} onclick={() => report(screen.cancel())}>Cancel <kbd data-keys="Esc"></kbd></button>
        </div>
        <p class="muted">You can work in other tabs meanwhile. The rows appear in the table all at once, at the end.</p>
        <!-- Nobody can see from here whether it does so now, and there is no limit to how long. -->
        {#if now.saving}<p class="muted">Postgres waits when somebody else is changing the same rows{screen.existing === "replace" ? ", or a table that refers to them" : ""}.</p>{/if}
      </div>
    </div>
  {:else}
    {@render result(step.end)}
  {/if}
</section>

{#snippet notImported()}
  {const { nowhere } = $derived(screen.rest)}
  {#if nowhere.length}<p>Not imported from the file: <span class="names">{names(nowhere)}</span></p>{/if}
{/snippet}

<!-- Not for the review, because the table may have other columns by then. The SQL has those that are filled. -->
{#snippet leftOver()}
  {const { required, unfilled } = $derived(screen.rest)}
  {#if required.length}
    <p class="warning"><Icon name="alert" />
      <span><strong>{names(required)}</strong> {required.length === 1 ? "needs a value and gets" : "need values and get"} none, so nothing can be imported.</span>
    </p>
  {/if}
  {@render notImported()}
  {#if unfilled.length}<p class="muted">Left to the table's defaults: <span class="names">{names(unfilled)}</span></p>{/if}
{/snippet}

{#snippet choices()}
  <header>
    <h2>Import a file</h2>
    <span class="muted why" id="{uid}-why">{screen.blocked ?? ""}</span>
    <button class="primary" data-first disabled={!!screen.blocked} aria-describedby="{uid}-why" onclick={review}>Review import</button>
  </header>
  <div class="scroll page">
    {#if screen.refused}<Failure {tab} text={errorText(screen.refused)} error={postgres(screen.refused)} />{/if}
    <div class="cards">
      <fieldset>
        <legend>File</legend>
        <div class="file">
          <button data-first onclick={() => input.click()}><Icon name="folder" />{screen.file ? "Choose another file…" : "Choose a file…"}</button>
          {#if screen.file}<span class="chosen" title={screen.file.name}><span>{screen.file.name}</span> <span class="muted">{fileSize(screen.file.size)}</span></span>{/if}
        </div>
        <div class="fields">
          <label>Format
            <select value={screen.type} onchange={(event) => screen.setType(event.currentTarget.value as FileType)}>
              {#each FORMATS as [value, label] (value)}<option {value}>{label}</option>{/each}
            </select>
          </label>
          <label>Encoding
            <select bind:this={encoding} value={screen.encoding} onchange={(event) => screen.setEncoding(event.currentTarget.value as Encoding)}>
              {#each Object.entries(ENCODINGS) as [value, label] (value)}<option {value}>{label}</option>{/each}
            </select>
          </label>
          {#if screen.type === "csv"}
            <div class="pair">
              <label>Delimiter
                <select
                  value={other ? "" : csv.delimiter}
                  onchange={(event) => {
                    otherDelimiter = !event.currentTarget.value;
                    if (event.currentTarget.value) screen.setCsv({ delimiter: event.currentTarget.value });
                  }}
                >
                  {#each DELIMITERS as [value, label] (value)}<option {value}>{label}</option>{/each}
                  <option value="">Other…</option>
                </select>
              </label>
              {#if other}
                <input
                  class="one"
                  aria-label="Other delimiter"
                  maxlength="1"
                  value={known ? "" : csv.delimiter}
                  oninput={(event) => event.currentTarget.value && screen.setCsv({ delimiter: event.currentTarget.value }, true)}
                />
              {/if}
            </div>
            <label>Quote
              <select value={csv.quote ?? ""} onchange={(event) => screen.setCsv({ quote: event.currentTarget.value || null })}>
                <option value={'"'}>Double quote "</option>
                <option value="'">Single quote '</option>
                <option value="">None</option>
              </select>
            </label>
            <label>A quote inside quotes
              <select value={csv.escape ?? ""} disabled={csv.quote === null} onchange={(event) => screen.setCsv({ escape: event.currentTarget.value || null })}>
                <option value="">Is written twice</option>
                <option value="\">Follows a backslash \</option>
              </select>
            </label>
            <label>Text that means NULL
              <input value={csv.nullText} placeholder="Empty" spellcheck="false" autocomplete="off" oninput={(event) => screen.setCsv({ nullText: event.currentTarget.value }, true)} />
            </label>
            <label class="choice wide">
              <input type="checkbox" checked={csv.header} onchange={(event) => screen.setCsv({ header: event.currentTarget.checked })} />The first row holds the names
            </label>
          {/if}
        </div>
      </fieldset>
      <fieldset>
        <legend>Table</legend>
        <div class="fields">
          <label>Schema
            <select value={screen.schema} onchange={(event) => screen.setSchema(event.currentTarget.value)}>
              {#each schemas as name (name)}<option>{name}</option>{/each}
            </select>
          </label>
          <label>Table
            <select value={String(screen.object?.oid ?? "")} onchange={(event) => screen.setTable(tables.find((table) => String(table.oid) === event.currentTarget.value))}>
              <option value="" disabled>{tables.length ? "Choose a table" : screen.tables ? "No tables" : "Reading…"}</option>
              {#each tables as table (table.oid)}<option value={String(table.oid)}>{table.name}</option>{/each}
            </select>
          </label>
        </div>
        {#if screen.targetProblem || screen.reason}
          <p class="error" role="alert"><Icon name="ban" />{screen.targetProblem ?? screen.reason}</p>
        {:else}
          <div role="radiogroup" aria-labelledby="{uid}-existing" class="existing">
            <span id="{uid}-existing" class="title">Rows that are there already</span>
            {#each EXISTING as [value, label] (value)}
              {const byKey = $derived(value === "update" || value === "leave")}
              <label class="choice">
                <input type="radio" name="{uid}-existing" checked={screen.existing === value} disabled={byKey && !screen.target?.keys.length} onchange={() => screen.setExisting(value)} />{label}
              </label>
              {#if byKey && screen.existing === value && screen.target}
                <label class="key">Key
                  <select value={screen.key} onchange={(event) => screen.setKey(event.currentTarget.value)}>
                    {#each screen.target.keys as key (key.name)}<option value={key.name}>{key.columns.join(", ")}{key.primary ? " (primary key)" : ""}</option>{/each}
                  </select>
                </label>
              {/if}
            {/each}
            {#if screen.target && !screen.target.keys.length}
              <p class="muted">This table has no primary key or unique constraint that rows can be matched by.</p>
            {/if}
          </div>
          <label class="choice">
            <input type="checkbox" bind:checked={screen.skipInvalid} />Skip invalid rows, and list them at the end
          </label>
        {/if}
      </fieldset>
    </div>
    {#if screen.problem}
      <div class="problem" role="alert">
        <Icon name="alert" />
        <p>{screen.problem.message}</p>
        {#if screen.problem.suggestion}
          {const suggestion = $derived(screen.problem.suggestion)}
          <button onclick={() => { screen.setEncoding(suggestion); encoding!.focus(); }}>Read it as {ENCODINGS[suggestion]}</button>
        {/if}
      </div>
    {:else if screen.preview}
      <div class="notes" aria-live="polite">
        {#if screen.preview.broken}
          <p class="warning"><Icon name="alert" /><span>The file cannot be read further than line {screen.preview.broken.line.toLocaleString("en")}: {screen.preview.broken.message}</span></p>
        {/if}
        {#if screen.target && !screen.reason}
          {#if !csv.header && screen.type === "csv"}
            <p>The file has no names. <button class="small" onclick={() => screen.sendInOrder()}>Match the columns in order</button></p>
          {/if}
          {@render leftOver()}
          {#if screen.unchecked}<p class="muted">{screen.unchecked}</p>{/if}
        {/if}
        {#if screen.misfits.length}
          <details>
            <summary>
              {#if invalid}<strong class="error">{least}{rowCount(invalid)} {invalid === 1 ? "does" : "do"} not fit</strong>{screen.skipInvalid ? " and would be skipped" : ", which would stop the import"}{/if}{invalid && changed ? ". " : ""}{#if changed}<strong class="warning">{least}{values(changed)} would be changed</strong>{/if}
            </summary>
            {#if screen.misfits.length > 1000}<p class="muted">The first 1,000 of {screen.misfits.length.toLocaleString("en")}:</p>{/if}
            <div class="list"><ImportProblems problems={screen.misfits.slice(0, 1000)} label="What does not fit" /></div>
          </details>
        {/if}
      </div>
      <div class="preview"><ImportPreview {screen} /></div>
    {:else if screen.file}
      <p class="muted">Reading…</p>
    {:else}
      <Empty icon="upload" title="Choose a file, or drop it here">CSV, JSON or JSONL, of any size. You see the rows and the SQL before anything is written.</Empty>
    {/if}
  </div>
{/snippet}

{#snippet result(end: End)}
  {const repeated = $derived(end.kind === "failed" && end.error instanceof ApiFail && end.error.code === "repeated_keys")}
  {const problems = $derived(end.kind === "saved" ? end.outcome.invalid : end.kind === "failed" ? problemsOf(end.error) : undefined)}
  <header>
    <h2 tabindex="-1" data-first>{heading(end)}</h2>
    {#if end.kind === "saved"}
      <button onclick={() => { screen.another(); input.click(); }}>Import another file</button>
    {:else}
      <button class={{ primary: end.kind !== "unknown" }} onclick={() => screen.back()}>Back to the choices</button>
    {/if}
    {#if end.kind === "saved" || end.kind === "unknown"}<button class="primary" onclick={() => screen.openTable()}><Icon name="table" />Open table</button>{/if}
  </header>
  <div class="scroll page">
    {#if end.kind === "saved"}
      {const missing = $derived(notWritten(end.outcome))}
      {#if end.late}<p class="warning"><Icon name="info" />It was too late to cancel: the rows had been saved already.</p>{/if}
      {#if screen.existing === "replace" && end.outcome.read === end.outcome.invalid.rows}
        <p>{end.outcome.read ? "No row of the file is valid" : "The file has no rows to write"}, so the table was left as it was.</p>
      {:else}
        <ul>{#each summary(end.outcome, screen.existing) as line (line)}<li class="numeric">{line}</li>{/each}</ul>
      {/if}
      {#if missing}<p class="warning"><Icon name="alert" />{rowCount(missing)} of the file {missing === 1 ? "was" : "were"} skipped by a trigger or rule of the table.</p>{/if}
      {#if end.outcome.unexpected.length}
        <p>The preview did not show these names, so their values were left out:
          <span class="names">{end.outcome.unexpected.map(({ name, rows }) => `${name} (${rowCount(rows)})`).join(", ")}</span>
        </p>
      {/if}
    {:else if end.kind === "cancelled"}
      <p>Nothing was written to {place}.</p>
    {:else}
      <Failure {tab} text={errorText(end.error)} error={postgres(end.error)} />
      {#if end.kind === "failed" && problems && !repeated && !screen.skipInvalid}<p class="muted">Correct the file, or go back and choose to skip invalid rows.</p>{/if}
      {#if end.kind === "unknown"}<p>Look into the table before you import the file again. Otherwise its rows could be there twice.</p>{/if}
    {/if}
    {#if problems?.rows}
      {#if problems.rows > problems.first.length}
        <p class="muted">The first {problems.first.length.toLocaleString("en")} of {problems.rows.toLocaleString("en")} {repeated ? "rows that repeat a key" : "invalid rows"}:</p>
      {/if}
      <div class="preview"><ImportProblems problems={problems.first} label={repeated ? "Rows that repeat a key" : "Invalid rows"} /></div>
    {/if}
  </div>
{/snippet}

<style>
  .import { display: flex; flex-direction: column; min-width: 0; min-height: 0; background: var(--bg); }
  header { display: flex; flex: none; flex-wrap: wrap; align-items: center; gap: 8px 10px; padding: 12px 20px; border-bottom: 1px solid var(--border); }
  h2 { flex: 1 1 auto; overflow-wrap: anywhere; }
  h2:focus { outline: none; }
  .scroll { flex: 1; min-width: 0; min-height: 0; padding: 16px 20px; overflow: auto; }
  .scroll > :global(* + *) { margin-top: 12px; }
  .page { display: flex; flex-direction: column; }
  .cards { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 400px), 1fr)); gap: 12px; }
  fieldset { min-width: 0; margin: 0; padding: 14px 16px; border: 1px solid var(--border); border-radius: 10px; background: var(--surface); }
  legend { float: left; width: 100%; margin-bottom: 10px; padding: 0; font-size: 14px; font-weight: 600; }
  legend + * { clear: both; }
  .file { display: flex; align-items: center; gap: 10px; min-width: 0; margin-bottom: 12px; }
  .file button { flex: none; }
  .chosen { display: flex; gap: 8px; min-width: 0; }
  .chosen span:first-child { overflow: hidden; font-weight: 500; text-overflow: ellipsis; white-space: nowrap; }
  .chosen .muted { flex: none; }
  .fields { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 10px 12px; }
  label { display: grid; gap: 4px; min-width: 0; color: var(--muted); font-size: 12px; font-weight: 500; }
  label :is(select, input) { color: var(--text); font-size: 13px; font-weight: 400; }
  .choice { display: flex; align-items: center; gap: 8px; min-height: 24px; color: var(--text); font-size: 13px; font-weight: 400; }
  .choice input { flex: none; }
  .choice:has(:disabled) { color: var(--muted); }
  .wide { grid-column: 1 / -1; }
  .pair { display: flex; align-items: end; gap: 6px; min-width: 0; }
  .pair label { flex: 1; }
  .one { flex: none; width: 44px !important; text-align: center; font-family: var(--mono); }
  .existing { display: grid; gap: 2px; margin: 14px 0 10px; }
  .title { margin-bottom: 2px; color: var(--muted); font-size: 12px; font-weight: 500; }
  .key { max-width: 320px; margin: 2px 0 8px 23px; }
  p:has(> :global(svg)) { display: flex; gap: 8px; }
  p > :global(svg) { flex: none; margin-top: 2px; }
  .warning { color: var(--warning-text); overflow-wrap: anywhere; }
  .names { font-family: var(--mono); font-size: 12px; overflow-wrap: anywhere; }
  .problem { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; padding: 10px 12px; border: 1px solid color-mix(in srgb, var(--danger) 30%, transparent); border-radius: 8px; background: var(--danger-soft); }
  .problem > :global(svg) { flex: none; color: var(--danger-text); }
  .problem p { flex: 1 1 240px; overflow-wrap: anywhere; }
  .notes { display: grid; gap: 4px; }
  .notes:empty { display: none; }
  .small { min-height: 24px; padding: 0 8px; font-size: 12px; }
  summary { cursor: pointer; }
  .list { display: flex; max-height: 160px; margin-top: 8px; }
  .list > :global(*) { flex: 1; }
  .preview { flex: 1 0 260px; min-width: 0; min-height: 0; height: 260px; }
  pre { margin: 0; padding: 12px 14px; overflow: auto; border: 1px solid var(--border); border-radius: 8px; background: var(--surface); font: 12px/1.6 var(--mono); white-space: pre-wrap; overflow-wrap: anywhere; }
  .progress { display: grid; gap: 10px; width: min(520px, 100%); margin: 8vh auto 0; }
  progress { width: 100%; height: 6px; appearance: none; overflow: hidden; border: 0; border-radius: 3px; background: var(--raised); }
  progress::-webkit-progress-bar { background: none; }
  progress::-webkit-progress-value { background: var(--accent); }
  progress::-moz-progress-bar { background: var(--accent); }
  /* Everything was sent, and nobody can say how long the rest takes. */
  progress:indeterminate { background: var(--accent); animation: wait 1.8s ease-in-out infinite; }
  @keyframes wait { 50% { opacity: 0.4; } }
  .buttons { display: flex; gap: 8px; }
  ul { margin: 0; padding: 0; list-style: none; font-size: 16px; font-weight: 500; line-height: 26px; }
</style>
