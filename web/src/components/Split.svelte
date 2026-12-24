<script lang="ts">
  import type { Snippet } from "svelte";

  interface Props {
    /** "row" puts the panes side by side. */
    direction: "row" | "column";
    label: string;
    /** The first pane's share, from 0 to 1, or its width in pixels when above 1. */
    size: number;
    min?: number;
    resized: (size: number) => void;
    /** Leaves only the second pane, which stays what it is. */
    alone?: boolean;
    first: Snippet;
    second: Snippet;
  }
  let { direction, label, size, min = 80, resized, alone = false, first, second }: Props = $props();

  let box: HTMLDivElement;
  const row = $derived(direction === "row");
  const track = $derived(size > 1 ? `${size}px` : `${size * 100}%`);

  function place(pixels: number) {
    const total = row ? box.clientWidth : box.clientHeight;
    const kept = Math.round(Math.max(min, Math.min(total - min, pixels)));
    resized(size > 1 ? kept : kept / total);
  }

  function drag(event: PointerEvent) {
    if (!(event.currentTarget as HTMLElement).hasPointerCapture(event.pointerId)) return;
    const { left, top } = box.getBoundingClientRect();
    place(row ? event.clientX - left : event.clientY - top);
  }

  function nudge(event: KeyboardEvent) {
    const step = { ArrowLeft: -20, ArrowUp: -20, ArrowRight: 20, ArrowDown: 20 }[event.key];
    if (!step) return;
    event.preventDefault();
    place((row ? box.firstElementChild!.clientWidth : box.firstElementChild!.clientHeight) + step);
  }
</script>

<div class={["split", alone ? "alone" : direction]} bind:this={box} style:--size={track} style:--min="{min}px">
  {#if !alone}
    <div class="pane">{@render first()}</div>
    <!-- A focusable separator is the standard control for resizing panes. -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
    <div
      role="separator"
      tabindex="0"
      aria-label={label}
      aria-orientation={row ? "vertical" : "horizontal"}
      aria-valuenow={Math.round(size > 1 ? size : size * 100)}
      onpointerdown={(event) => {
        event.preventDefault();
        event.currentTarget.setPointerCapture(event.pointerId);
      }}
      onpointermove={drag}
      onkeydown={nudge}
    ></div>
  {/if}
  <div class="pane">{@render second()}</div>
</div>

<style>
  .split { display: grid; height: 100%; min-width: 0; min-height: 0; }
  .row { grid-template-columns: clamp(var(--min), var(--size), 100% - var(--min)) 1px minmax(0, 1fr); }
  .column { grid-template-rows: clamp(var(--min), var(--size), 100% - var(--min)) 1px minmax(0, 1fr); }
  .alone { grid-template: minmax(0, 1fr) / minmax(0, 1fr); }
  .pane { min-width: 0; min-height: 0; overflow: hidden; }
  [role="separator"] { position: relative; z-index: 1; background: var(--border); touch-action: none; }
  /* A wider area than the line is easier to grab. */
  [role="separator"]::after { content: ""; position: absolute; inset: 0 -4px; }
  .column > [role="separator"]::after { inset: -4px 0; }
  .row > [role="separator"] { cursor: col-resize; }
  .column > [role="separator"] { cursor: row-resize; }
  [role="separator"]:hover { background: var(--field); }
</style>
