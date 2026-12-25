<script lang="ts" module>
  type Component = typeof import("./Grid.svelte").default;
  /** Once the grid is here, it is drawn at once. Waiting again would leave each new result without one for a moment. */
  let Grid = $state.raw<Component>();

  /** Whether the grid was downloaded. What needs it cannot be used before. */
  export const gridIsHere = () => !!Grid;

  /** Known only in a build. */
  const file = document.querySelector<HTMLMetaElement>("meta[name=grid]")?.content;

  export async function downloadGrid() {
    const part = await load(async () => {
      // Some browsers remember an import that failed until the page is reloaded, but never a fetch.
      if (file) {
        const reply = await fetch(file);
        if (!reply.ok) throw new Error(reply.statusText);
        await reply.arrayBuffer();
      }
      return import("./Grid.svelte");
    });
    Grid = part.default;
  }
</script>

<script lang="ts">
  import { untrack, type ComponentProps } from "svelte";
  import { errorText } from "../lib/api";
  import { restoreCursor } from "../lib/dialog";
  import { load } from "../lib/load";
  import Failure from "./Failure.svelte";

  let { tab, result, table }: ComponentProps<Component> = $props();

  /** Counts up to load the grid once more. */
  let attempt = $state(0);
  const download = (_attempt: number) => downloadGrid();

  /** Where the focus was when the rows came. */
  const before = document.activeElement as HTMLElement | null;
  /** "Try again" goes away when it is pressed. When it is back, so is the focus. */
  function keepFocus(button: HTMLButtonElement) {
    if (untrack(() => attempt) && document.activeElement === document.body) button.focus();
  }
  // When the grid came instead, the focus goes back to where it was before.
  $effect(() => {
    if (!Grid || !attempt || document.activeElement !== document.body) return;
    before?.focus();
    restoreCursor();
  });
</script>

<!-- One element in every case, because the parent gives it the place between the bars. -->
{#if Grid}
  <Grid {tab} {result} {table} />
{:else}
  <div class="wait">
    {#await download(attempt)}
      <p class="muted">Loading…</p>
    {:catch error}
      <Failure {tab} text={errorText(error)} />
      <button {@attach keepFocus} onclick={() => attempt++}>Try again</button>
    {/await}
  </div>
{/if}

<style>
  .wait { padding: 16px; overflow: auto; }
  /* The download is mostly too short to read about it. */
  p { animation: late 0.3s step-end backwards; }
  @keyframes late { from { opacity: 0; } }
  button { margin-top: 8px; }
</style>
