<script lang="ts" module>
  type Component = typeof import("./Grid.svelte").default;
  /** Once the grid is here, it is drawn at once. Waiting again would leave each new result without one for a moment. */
  let Grid = $state.raw<Component>();
</script>

<script lang="ts">
  import { onMount, tick, type ComponentProps } from "svelte";
  import { errorText } from "../lib/api";
  import { Waiting } from "../lib/grid/waiting";
  import { load } from "../lib/load";
  import Failure from "./Failure.svelte";

  let { tab, result, table }: ComponentProps<Component> = $props();

  const waiting = new Waiting();
  /** Counts up to load the grid once more. */
  let attempt = $state(0);

  async function download(_attempt: number) {
    try {
      Grid = (await load(() => import("./Grid.svelte"))).default;
    } catch (e) {
      // The buttons do nothing while the page says so, and nothing old is done after another try.
      waiting.forget();
      if (result.grid === waiting.tools) result.grid = undefined;
      throw e;
    }
  }

  function tryAgain() {
    result.grid = waiting.tools;
    attempt++;
  }

  onMount(() => {
    if (!Grid) result.grid = waiting.tools;
    return () => {
      if (result.grid === waiting.tools) result.grid = undefined;
    };
  });

  // The grid puts its own tools there. It knows its size a moment later.
  $effect(() => {
    const { grid } = result;
    if (grid && grid !== waiting.tools) void tick().then(() => waiting.pass(grid));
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
      <button onclick={tryAgain}>Try again</button>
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
