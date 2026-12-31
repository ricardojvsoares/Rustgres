<script lang="ts">
  import { shortcutText } from "../lib/shortcut";

  interface Props {
    /** The current text, or `null` for NULL. */
    value: string | null;
    /** Text typed to start editing, which replaces the value. */
    typed?: string;
    /** Whether the value goes into all selected cells, however it is kept. */
    all?: boolean;
    left: number;
    top: number;
    width: number;
    height: number;
    /** `value` is `undefined` when nothing changed. For `all` cells it is also given when nobody touched it. */
    done: (value: string | null | undefined, to: "down" | "right" | "left" | "stay" | "elsewhere", all: boolean) => void;
  }
  let { value, typed, all = false, left, top, width, height, done }: Props = $props();

  let area: HTMLTextAreaElement;
  // svelte-ignore state_referenced_locally
  let text = $state(typed ?? value ?? "");
  // svelte-ignore state_referenced_locally
  let touched = typed !== undefined;
  let closed = false;
  const large = $derived(text.includes("\n") || text.length > 60);

  $effect(() => {
    area.focus();
    if (typed === undefined) area.select();
    else area.setSelectionRange(text.length, text.length);
  });

  function finish(keep: boolean, to: Parameters<Props["done"]>[1], everywhere = all) {
    if (closed) return;
    closed = true;
    // An untouched NULL stays NULL. A text that was typed and erased is empty.
    const result = !touched ? value : value?.includes("\r\n") ? text.replace(/\r?\n/g, "\r\n") : text;
    done(keep && (everywhere || result !== value) ? result : undefined, to, everywhere);
  }

  function keys(event: KeyboardEvent) {
    event.stopPropagation();
    if (event.isComposing) return;
    if (event.key === "Escape") finish(false, "stay");
    else if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) finish(true, "stay", true);
    else if (event.key === "Enter" && !event.shiftKey) finish(true, "down");
    else if (event.key === "Tab") finish(true, event.shiftKey ? "left" : "right");
    else return;
    event.preventDefault();
  }
</script>

<textarea
  bind:this={area}
  bind:value={text}
  class={{ large }}
  aria-label={all ? "Value for all selected cells" : "Edit value"}
  title="Enter {all ? "sets all selected cells" : `keeps the value, ${shortcutText("Ctrl+Enter")} sets all selected cells`}, Shift+Enter starts a new line, Esc cancels"
  placeholder={value === null ? "NULL" : ""}
  spellcheck="false"
  rows="1"
  style:left="{left}px"
  style:top="{top}px"
  style:height={large ? undefined : `${height}px`}
  style:width="{large ? Math.max(width, 420) : Math.max(width, 120)}px"
  oninput={() => (touched = true)}
  onkeydown={keys}
  onblur={(event) => finish(touched, event.relatedTarget ? "elsewhere" : "stay")}
  onpointerdown={(event) => event.stopPropagation()}
></textarea>

<style>
  textarea { position: absolute; z-index: 1; min-height: 0; padding: 2px 8px; border: 2px solid var(--accent); border-radius: 4px; background: var(--bg); font: 12px/20px var(--mono); resize: none; overflow: hidden; }
  textarea.large { height: 150px; overflow: auto; box-shadow: var(--shadow); }
  textarea:focus { outline: none; }
</style>
