<script lang="ts">
  import { api, errorText } from "../lib/api";
  import { history as past } from "../lib/history.svelte";
  import { duration, rowCount, when } from "../lib/time";
  import { app } from "../lib/app.svelte";
  import type { CatalogObject } from "../lib/catalog.svelte";
  import { commands } from "../lib/commands";
  import { closing } from "../lib/dialog";
  import { openPast } from "../lib/run.svelte";
  import { shortcutText } from "../lib/shortcut";
  import { tabs } from "../lib/tabs.svelte";

  let { mode }: { mode: "commands" | "history" | "tables" } = $props();

  interface Item {
    id: string;
    title: string;
    note?: string;
    shortcut?: string;
    disabled?: boolean;
    code?: boolean;
    choose: () => void;
  }

  const labels = { commands: "Search commands", history: "Search history", tables: "Search tables" };
  const uid = $props.id();
  let dialog: HTMLDialogElement;
  let list: HTMLUListElement;
  let q = $state("");
  let active = $state(0);
  let loaded = $state.raw<Item[] | null>(null);
  let error = $state<string | null>(null);

  $effect(() => dialog.showModal());

  // svelte-ignore state_referenced_locally
  const all = mode === "commands" ? commands().map((command) => ({
    ...command,
    // Follows what happens meanwhile. The order stays, so that nothing moves under the cursor.
    get disabled() { return !command.enabled(); },
    last: !command.enabled(),
    choose: command.run,
  })) : [];

  /** Titles that start with the text come first, then words that do, then the rest. */
  function rank(title: string, words: string[]): number {
    const text = title.toLowerCase();
    if (!words.every((word) => text.includes(word))) return -1;
    const first = words[0] ?? "";
    return text.startsWith(first) ? 0 : text.includes(` ${first}`) ? 1 : 2;
  }

  const items: Item[] = $derived.by(() => {
    if (mode !== "commands") return loaded ?? [];
    const words = q.toLowerCase().split(/\s+/).filter(Boolean);
    return all
      .map((item) => ({ item, order: rank(item.title, words) + (item.last ? 10 : 0), found: rank(item.title, words) >= 0 }))
      .filter(({ found }) => found)
      .sort((a, b) => a.order - b.order)
      .map(({ item }) => item);
  });

  $effect(() => {
    if (mode === "commands") return;
    const text = q.trim();
    let current = true;
    const timer = setTimeout(async () => {
      try {
        const found = mode === "history" ? await history(text) : await objects(text);
        if (current) [loaded, active, error] = [found, 0, null];
      } catch (e) {
        if (current) error = errorText(e);
      }
    }, loaded ? 120 : 0);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  });

  async function history(text: string): Promise<Item[]> {
    const found = await past.load({ connectionId: app.connectionId, q: text });
    return found.map(({ id, sql, ms, rows, rowsPartial, error, at, masked }) => ({
      id: String(id),
      title: sql.replace(/\s+/g, " ").slice(0, 300),
      note: `${when(at)} · ${error ?? [duration(ms), rows !== null && rowCount(rows, rowsPartial)].filter(Boolean).join(" · ")}`,
      code: true,
      choose: () => void openPast({ sql, masked }),
    }));
  }

  async function objects(text: string): Promise<Item[]> {
    if (!text) return [];
    const query = new URLSearchParams({ q: text });
    const found = await api<CatalogObject[]>("GET", `/connections/${app.connectionId}/catalog/search?${query}`);
    return found.map((object) => ({
      id: `${object.kind}-${object.oid}`,
      title: object.name,
      note: `${object.kind} in ${object.schema}`,
      choose: () => tabs.openObject(object),
    }));
  }

  const { close, events } = closing(() => dialog, () => (app.palette = null));

  function choose(item: Item | undefined) {
    if (!item || item.disabled) return;
    // Close first, so that the focus is back before the command moves it.
    close();
    item.choose();
  }

  function keys(event: KeyboardEvent) {
    const step = { ArrowDown: 1, ArrowUp: -1, PageDown: 10, PageUp: -10 }[event.key];
    if (step) {
      active = Math.max(0, Math.min(items.length - 1, active + step));
      list.children[active]?.scrollIntoView({ block: "nearest" });
    } else if (event.key === "Enter") choose(items[active]);
    else return;
    event.preventDefault();
  }
</script>

<dialog
  bind:this={dialog}
  aria-label={labels[mode]}
  {...events}
  onclick={(event) => event.target === dialog && close()}
>
  <input
    type="text"
    role="combobox"
    aria-label={labels[mode]}
    aria-expanded="true"
    aria-controls="{uid}-list"
    aria-activedescendant={items.length ? `${uid}-${active}` : undefined}
    placeholder={labels[mode]}
    autocomplete="off"
    spellcheck="false"
    bind:value={q}
    oninput={() => (active = 0)}
    onkeydown={keys}
  />
  {#if error}
    <p class="error">{error}</p>
  {:else if !items.length && (mode === "commands" || (loaded && (q || mode === "history")))}
    <p class="muted">No matches</p>
  {/if}
  <ul bind:this={list} id="{uid}-list" role="listbox" aria-label={labels[mode]}>
    {#each items as item, i (item.id)}
      <!-- The text field handles the keys. -->
      <!-- svelte-ignore a11y_click_events_have_key_events -->
      <li
        id="{uid}-{i}"
        role="option"
        aria-selected={i === active}
        aria-disabled={item.disabled}
        class={{ active: i === active, disabled: item.disabled }}
        onpointermove={() => (active = i)}
        onclick={() => choose(item)}
      >
        <span class={["title", { code: item.code }]}>{item.title}</span>
        {#if item.note}<span class="muted note">{item.note}</span>{/if}
        {#if item.shortcut}<kbd>{shortcutText(item.shortcut)}</kbd>{/if}
      </li>
    {/each}
  </ul>
</dialog>

<style>
  dialog { width: min(640px, 92vw); max-height: min(480px, 80vh); margin-top: 10vh; padding: 0; overflow: hidden; }
  dialog[open] { display: grid; grid-template-rows: auto auto minmax(0, 1fr); }
  input { height: 44px; padding: 0 16px !important; border: 0 !important; border-bottom: 1px solid var(--border) !important; border-radius: 0 !important; background: transparent !important; font-size: 15px !important; }
  input:focus-visible { outline: none; }
  p { padding: 12px 16px; }
  ul { grid-row: 3; margin: 0; padding: 6px; overflow-y: auto; list-style: none; }
  li { display: flex; align-items: center; gap: 12px; min-height: 32px; padding: 4px 12px; border-radius: 7px; cursor: pointer; }
  .active { background: var(--selected); color: var(--on-selected); }
  .active .muted { color: inherit; }
  .disabled { color: var(--muted); cursor: default; }
  .title { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .code { font: 12px var(--mono); }
  .note { flex: none; max-width: 45%; overflow: hidden; font-size: 12px; text-overflow: ellipsis; white-space: nowrap; }
  kbd { white-space: nowrap; }
</style>
