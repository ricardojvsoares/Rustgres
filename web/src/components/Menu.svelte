<script lang="ts">
  import { shortcutText } from "../lib/commands";
  import { menu, type MenuItem, type OpenMenu } from "../lib/menu.svelte";
  import Icon from "./Icon.svelte";

  let { open }: { open: OpenMenu } = $props();

  const EDGE = 8;
  let box: HTMLDivElement;
  /** Where the focus was, which is where it returns. */
  const before = document.activeElement as HTMLElement | null;
  let place = $state({ left: 0, top: 0 });

  const items = () => [...box.querySelectorAll<HTMLElement>("[role=menuitem]")];

  $effect(() => {
    // Near an edge, the menu moves back into view.
    const { offsetWidth: width, offsetHeight: height } = box;
    place = {
      left: Math.max(EDGE, Math.min(open.x, innerWidth - width - EDGE)),
      top: Math.max(EDGE, Math.min(open.y, innerHeight - height - EDGE)),
    };
    items()[0]?.focus();
  });

  function close() {
    menu.open = null;
    before?.focus();
  }

  function choose(item: MenuItem) {
    if (item.disabled) return;
    // Close first, so that the action can move the focus.
    close();
    item.run();
  }

  function keys(event: KeyboardEvent) {
    const all = items();
    const at = all.indexOf(document.activeElement as HTMLElement);
    const { key } = event;
    if (key === "ArrowDown") all[(at + 1) % all.length]?.focus();
    else if (key === "ArrowUp") all[(at - 1 + all.length) % all.length]?.focus();
    else if (key === "Home") all[0]?.focus();
    else if (key === "End") all.at(-1)?.focus();
    else if (key === "Escape" || key === "Tab") close();
    else if (key.length === 1 && key !== " " && !event.ctrlKey && !event.metaKey && !event.altKey) {
      // Typing a letter goes to the next item that starts with it.
      const order = [...all.slice(at + 1), ...all.slice(0, at + 1)];
      order.find((item) => item.textContent!.trim().toLowerCase().startsWith(key.toLowerCase()))?.focus();
    } else return;
    event.preventDefault();
    event.stopPropagation();
  }
</script>

<svelte:window
  onpointerdowncapture={(event) => !box.contains(event.target as Node) && (menu.open = null)}
  onresize={close}
  onblur={close}
/>

<div
  bind:this={box}
  class="menu"
  role="menu"
  tabindex="-1"
  aria-label={open.title}
  style:left="{place.left}px"
  style:top="{place.top}px"
  onkeydown={keys}
  oncontextmenu={(event) => event.preventDefault()}
>
  <div class="title" role="presentation">
    <strong>{open.title}</strong>{#if open.note}<span class="muted">{open.note}</span>{/if}
  </div>
  {#each open.entries as item, i (i)}
    {#if item}
      <button
        role="menuitem"
        tabindex="-1"
        class={{ destructive: item.danger }}
        aria-disabled={item.disabled}
        aria-keyshortcuts={item.shortcut?.replace("Ctrl", "Control")}
        onclick={() => choose(item)}
        onpointerenter={(event) => event.currentTarget.focus()}
      >
        {#if item.icon}<Icon name={item.icon} />{:else}<span class="gap"></span>{/if}
        <span class="label">{item.label}</span>
        {#if item.shortcut}<span class="muted keys" aria-hidden="true">{shortcutText(item.shortcut)}</span>{/if}
      </button>
    {:else}
      <div role="separator"></div>
    {/if}
  {/each}
</div>

<style>
  .menu { position: fixed; z-index: 30; display: grid; min-width: 216px; max-width: 340px; max-height: calc(100vh - 16px); padding: 5px; overflow-y: auto; border: 1px solid var(--border); border-radius: 10px; background: var(--popover); box-shadow: var(--shadow); animation: appear var(--quick); }
  @keyframes appear { from { opacity: 0; } }
  .title { display: flex; align-items: baseline; justify-content: space-between; gap: 12px; padding: 5px 9px 7px; font-size: 12px; }
  .title strong { overflow: hidden; font-weight: 600; text-overflow: ellipsis; white-space: nowrap; }
  button { justify-content: flex-start; gap: 9px; min-height: 28px; padding: 0 9px; border: 0; border-radius: 6px; background: transparent; font-weight: 400; }
  button :global(svg) { color: var(--muted); }
  button:focus { outline: none; background: var(--selected); color: var(--on-selected); }
  button:focus :global(svg), button:focus .muted { color: inherit; }
  button[aria-disabled="true"] { opacity: 0.5; cursor: default; }
  .destructive, .destructive :global(svg) { color: var(--danger-text); }
  .destructive:focus { background: var(--danger-soft); color: var(--danger-text); }
  .gap { width: 16px; }
  .label { flex: 1; text-align: left; }
  .keys { font-size: 12px; }
  [role="separator"] { height: 1px; margin: 5px 9px; background: var(--border); }
</style>
