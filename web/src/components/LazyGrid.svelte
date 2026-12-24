<script lang="ts" module>
  type Component = typeof import("./Grid.svelte").default;
  /** Once the grid is here, it is drawn at once: waiting again, even for a moment, would lose the focus. */
  let Grid = $state.raw<Component>();
</script>

<script lang="ts">
  import type { ComponentProps } from "svelte";
  import { errorText } from "../lib/api";
  import { load } from "../lib/load";
  import Failure from "./Failure.svelte";

  let { tab, result, table }: ComponentProps<Component> = $props();

  /** Counts up to load the grid once more. */
  let attempt = $state(0);
  async function download(_attempt: number) {
    Grid = (await load(() => import("./Grid.svelte"))).default;
  }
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
