<script lang="ts">
  import { report } from "../lib/app.svelte";
  import { copyText } from "../lib/clipboard";
  import { openMenu } from "../lib/menu.svelte";
  import { saved, type SavedQuery } from "../lib/saved.svelte";
  import Empty from "./Empty.svelte";
  import Icon from "./Icon.svelte";

  let q = $state("");
  let closed = $state<Record<string, boolean>>({});

  $effect(() => report(saved.load()));

  const found = $derived.by(() => {
    const words = q.toLowerCase().split(/\s+/).filter(Boolean);
    return saved.list.filter((query) => {
      const text = `${query.name} ${query.folder} ${query.sql}`.toLowerCase();
      return words.every((word) => text.includes(word));
    });
  });

  /** Favourites come first, then the folders, then what is in none. */
  const groups = $derived.by(() => {
    const byFolder = Map.groupBy(found.filter((query) => !query.favorite), (query) => query.folder);
    const folders = [...byFolder].sort(([a], [b]) => (a === "" ? 1 : b === "" ? -1 : a.localeCompare(b)));
    const favorites = found.filter((query) => query.favorite);
    return [
      ...(favorites.length ? [{ key: "*", title: "Favourites", list: favorites }] : []),
      ...folders.map(([folder, list]) => ({ key: `/${folder}`, title: folder || (folders.length > 1 || favorites.length ? "Other" : "Queries"), list })),
    ];
  });

  function actions(event: MouseEvent, query: SavedQuery) {
    event.preventDefault();
    openMenu({ x: event.clientX, y: event.clientY }, query.name, [
      { label: "Open", icon: "open", run: () => void saved.open(query) },
      { label: "Run", icon: "play", run: () => saved.run(query) },
      { label: "Copy SQL", icon: "copy", run: () => report(copyText(query.sql)) },
      null,
      { label: "Edit…", icon: "edit", run: () => saved.edit(query) },
      { label: query.favorite ? "Remove from favourites" : "Add to favourites", icon: "star", run: () => report(saved.favor(query)) },
      null,
      { label: "Delete…", icon: "trash", danger: true, run: () => report(saved.remove(query)) },
    ], query.folder);
  }
</script>

<section aria-label="Saved queries">
  <div class="head">
    <input type="search" aria-label="Search saved queries" placeholder="Search saved queries…" bind:value={q} />
  </div>
  {#if !saved.list.length}
    {#if !saved.loading}
      <Empty icon="save" title="No saved queries yet">Save the query in the editor to find it here.</Empty>
    {/if}
  {:else if !found.length}
    <p class="muted note">No matches</p>
  {:else}
    <div class="scroll">
      {#each groups as group (group.key)}
        <h3>
          <button class="quiet" aria-expanded={!closed[group.key]} onclick={() => (closed[group.key] = !closed[group.key])}>
            <span class={["chevron", { open: !closed[group.key] }]}><Icon name="chevron" /></span>
            {group.title}<span class="muted" aria-hidden="true">{group.list.length}</span>
          </button>
        </h3>
        {#if !closed[group.key]}
          <ul>
            {#each group.list as query (query.id)}
              <li oncontextmenu={(event) => actions(event, query)}>
                <button class="quiet query" onclick={() => saved.open(query)}>
                  <span>{query.name}</span>
                  <code class="muted">{query.sql.replace(/\s+/g, " ").slice(0, 120)}</code>
                </button>
                <button
                  class={["icon", { favorite: query.favorite }]}
                  aria-label={query.favorite ? "Remove from favourites" : "Add to favourites"}
                  onclick={() => report(saved.favor(query))}
                >
                  <Icon name="star" filled={query.favorite} />
                </button>
                <button class="icon" aria-label="More for {query.name}" aria-haspopup="menu" onclick={(event) => actions(event, query)}>⋯</button>
              </li>
            {/each}
          </ul>
        {/if}
      {/each}
    </div>
  {/if}
</section>

<style>
  section { display: grid; grid-template-rows: auto minmax(0, 1fr); min-height: 0; }
  .head { padding: 0 10px 8px; }
  input { border-color: var(--border) !important; }
  .note { padding: 8px 14px; }
  .scroll { padding: 0 6px 8px; overflow: auto; scrollbar-width: thin; }
  h3 { margin-top: 4px; font-size: 12px; }
  h3 button { width: 100%; justify-content: flex-start; min-height: 26px; padding: 0 6px; font-weight: 600; }
  h3 .muted { font-weight: 400; }
  .chevron { display: grid; color: var(--muted); }
  .chevron :global(svg) { width: 11px; transition: transform var(--quick); }
  .chevron.open :global(svg) { transform: rotate(90deg); }
  ul { margin: 0; padding: 0; list-style: none; }
  li { display: flex; align-items: center; border-radius: 6px; }
  li:hover { background: var(--raised); }
  .query { display: grid; flex: 1; justify-content: stretch; gap: 1px; min-width: 0; padding: 5px 4px 5px 24px; text-align: left; }
  .query:hover { background: transparent !important; }
  .query > * { overflow: hidden; text-overflow: ellipsis; }
  code { font: 11px/16px var(--mono); }
  li .icon { width: 26px; min-height: 26px; }
  li:not(:hover, :focus-within) .icon:not(.favorite) { opacity: 0; }
  .favorite { color: var(--clay) !important; }
</style>
