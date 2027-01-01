<script lang="ts">
  import { onMount, tick } from "svelte";
  import { app, report } from "../lib/app.svelte";
  import { ignoreHeldKey } from "../lib/dialog";
  import { resting } from "../lib/focus.svelte";
  import type { Table } from "../lib/table.svelte";
  import Failure from "./Failure.svelte";
  import Icon from "./Icon.svelte";

  let { table }: { table: Table } = $props();

  /** As many as are drawn without a wait. */
  const PART = 200;
  /** Longer statements show their start first. */
  const LONG = 20_000;

  const all = $derived(table.review ?? []);
  let part = $state(0);
  const first = $derived(part * PART);
  const shown = $derived(all.slice(first, first + PART).map((text, i) => ({ text, index: first + i, long: text.length > LONG })));
  /** The long statements that are shown in full, by their number. */
  let opened = $state.raw<ReadonlySet<number>>(new Set());

  const number = (value: number) => value.toLocaleString("en");
  const counts = $derived(
    Object.entries(table.kinds).flatMap(([kind, count]) => (count ? [`${number(count)} ${kind}`] : [])).join(", "),
  );
  /** What nobody knows stays open, whatever a later attempt says. */
  const open = $derived(
    [
      table.failed && "An earlier attempt is still open.",
      table.unsure?.message,
      table.couldRepeat && "Look into the table before you apply again. Otherwise the new rows could be there twice.",
    ].filter(Boolean).join(" "),
  );

  const connection = $derived(app.connections.find(({ id }) => id === table.connectionId)?.name);

  let list: HTMLElement;
  let apply: HTMLButtonElement;
  let reload = $state<HTMLButtonElement>();

  // A key that is still held opened the review, and nobody has read it yet. Neither does "Apply" get a key that
  // was meant for something else, and where a key does no harm the page is not left without the focus.
  onMount(() => {
    ignoreHeldKey();
    if (!table.late) apply.focus();
    else if (document.activeElement === document.body) list.focus();
  });

  // Enter must not apply again what may be saved. Who went on elsewhere stays there. A question gives the
  // focus back when it is closed.
  $effect(() => {
    if (!table.unsure || table.applying || app.question) return;
    const now = document.activeElement;
    if (reload && (now === apply || now === document.body)) reload.focus();
  });

  $effect(() => {
    const index = table.failed?.index ?? -1;
    if (index < 0) return;
    part = Math.floor(index / PART);
    void tick().then(() => list?.querySelector(".failed")?.scrollIntoView({ block: "nearest" }));
  });

  function start() {
    ignoreHeldKey();
    report(table.apply());
  }

  function turn(to: number) {
    part = to;
    list.scrollTop = 0;
  }

  /** The start of a long statement, without half a character at its end. */
  const startOf = (statement: string) => statement.slice(0, LONG).replace(/[\uD800-\uDBFF]$/, "");

  function toggle(index: number) {
    const next = new Set(opened);
    if (!next.delete(index)) next.add(index);
    opened = next;
  }
</script>

<section aria-label="Review">
  <header>
    <h2>Review {table.countText} <small class="muted">{counts}</small></h2>
    <span class="space"></span>
    <button {...resting(table.applying, () => (table.review = null))}>Back to rows</button>
    <button bind:this={apply} class={{ primary: !table.unsure }} {...resting(table.applying || !!table.held, start)}>
      {table.applying ? "Applying…" : "Apply"}
    </button>
    {#if table.unsure}
      <button bind:this={reload} class="primary" {...resting(table.applying, () => report(table.reload()))}><Icon name="refresh" />Reload rows</button>
    {/if}
  </header>
  <p class="muted">These statements run in one transaction. If one fails, none of them takes effect. This is {table.place}, the connection {connection}.</p>
  <p class="held" role="status">{table.held}</p>
  {#if !table.applying}
    {#if table.failed}<Failure text={table.failed.message} error={table.failed.error?.pg} connectionId={table.connectionId} />{/if}
    {#if table.unsure}<Failure text={open} error={table.unsure.pg} />{/if}
  {/if}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div bind:this={list} class="statements" role="group" aria-label="SQL to run" tabindex="0">
    <ol start={first + 1}>
      {#each shown as { text, index, long } (index)}
        <li class={{ failed: table.failed?.index === index }}>
          <code>{long && !opened.has(index) ? `${startOf(text)}…` : `${text};`}</code>
          {#if long}
            <button class="quiet" aria-expanded={opened.has(index)} onclick={() => toggle(index)}>
              {opened.has(index) ? "Show only the start" : `Show all ${number(text.length)} characters`}
            </button>
          {/if}
        </li>
      {/each}
    </ol>
  </div>
  {#if all.length > PART}
    <nav aria-label="Statements">
      <span class="muted numeric">{number(first + 1)} to {number(first + shown.length)} of {number(all.length)}</span>
      <button {...resting(part === 0, () => turn(part - 1))}>Previous</button>
      <button {...resting(first + PART >= all.length, () => turn(part + 1))}>Next</button>
    </nav>
  {/if}
</section>

<style>
  section { display: flex; flex-direction: column; height: 100%; min-height: 0; padding: 12px 16px; }
  section > :global(*) { flex: none; }
  header { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  small { margin-left: 4px; font-size: 12px; font-weight: 400; letter-spacing: 0; }
  .space { flex: 1; }
  p { margin: 4px 0 12px; }
  .held:empty { margin: 0; }
  section > .statements { flex: 1; min-height: 80px; margin-top: 12px; overflow: auto; }
  ol { margin: 0; padding: 0; list-style: none; }
  li { padding: 6px 10px; border-left: 2px solid var(--border); }
  li + li { margin-top: 4px; }
  li.failed { border-color: var(--danger); background: var(--removed); }
  li button { min-height: 24px; margin-left: -8px; padding: 0 8px; font-size: 12px; }
  code { display: block; font: 12px/1.6 var(--mono); white-space: pre-wrap; overflow-wrap: anywhere; }
  nav { display: flex; align-items: center; justify-content: flex-end; gap: 8px; padding-top: 8px; font-size: 12px; }
</style>
