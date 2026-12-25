<script lang="ts" module>
  type Component = typeof import("./Grid.svelte").default;
  /** Once the grid is here, it is drawn at once. Waiting again would leave each new result without one for a moment. */
  let Grid = $state.raw<Component>();

  /** Whether the grid was downloaded. What needs it cannot be used before. */
  export const gridIsHere = () => !!Grid;

  export async function downloadGrid() {
    Grid = (await load(() => import("./Grid.svelte"))).default;
  }
</script>

<script lang="ts">
  import type { ComponentProps } from "svelte";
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
  // "Try again" takes the focus and goes away with it.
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
      <button onclick={() => attempt++}>Try again</button>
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
