import { ignoreHeldKey } from "./dialog";
import { focusEditor } from "./run.svelte";
import type { Tab } from "./tab.svelte";
import { tabs } from "./tabs.svelte";

/**
 * For a button that disables itself, as "Run" does. With `disabled` it would lose the focus, and the keyboard
 * would be back at the start of the page. So it keeps its place, and does nothing while it `rests`.
 */
export const resting = (rests: boolean, act: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => void) => ({
  "aria-disabled": rests || undefined,
  onclick: rests ? undefined : act,
});

/**
 * For a button that is gone or disabled once it was used: `back` gives the focus to what had it before.
 * When nothing had it, or that is gone, the grid gets it, or else the editor.
 */
export function wayBack() {
  let before: HTMLElement | null = null;
  return {
    onfocus: (event: FocusEvent) => void (before = event.relatedTarget as HTMLElement | null),
    back() {
      // A key that is still held was meant for the button.
      ignoreHeldKey();
      before?.focus();
      if (before && document.activeElement === before) return;
      const grid = tabs.active?.shown?.grid;
      if (grid) grid.focus();
      else focusEditor();
    },
  };
}

/**
 * Gives the focus to the grid when what had it is gone or cannot be used for a while: the grid before this
 * one, or a button beside it. Who went on elsewhere meanwhile stays there.
 *
 * Call it in the component that holds the grid. `area` is its element, with the buttons.
 */
export function keepFocus(area: () => HTMLElement, tab: () => Tab) {
  let lost = false;
  /** With each of these, something there comes or goes. */
  const follow = ({ shown, running, exporting }: Tab) => void [shown?.grid, shown?.problem, running, exporting];

  // This runs before the page changes, so what is about to go is still there.
  $effect.pre(() => {
    follow(tab());
    const now = document.activeElement;
    if (now !== document.body) lost = !!area()?.contains(now);
  });

  $effect(() => {
    follow(tab());
    const { shown } = tab();
    if (!shown?.grid || !lost || document.activeElement !== document.body) return;
    // A key that is still held was meant for the button.
    ignoreHeldKey();
    shown.grid.focus();
  });
}

/**
 * Gives the focus to the tab that is shown when what had it is gone: the content of the tab before, a tab that
 * was closed, or the connection form. Once a table that was switched to has its rows, they get it. The SQL
 * editor takes it by itself.
 */
export function followTab(active: () => Tab | undefined, count: () => number) {
  let before: Tab | undefined;
  /** The button of a table's tab, for as long as its rows are awaited. */
  let waiting: HTMLElement | null = null;

  $effect(() => {
    const tab = active();
    void count();
    const switched = before !== tab;
    before = tab;
    if (!tab || document.activeElement !== document.body) return;
    const button = document.getElementById(`tab-${tab.id}`);
    ignoreHeldKey();
    button?.focus();
    waiting = switched && tab.table ? button : null;
  });

  $effect(() => {
    const tab = active();
    const grid = tab?.table && tab.shown?.grid;
    if (!grid || !waiting) return;
    if (document.activeElement === waiting) grid.focus();
    waiting = null;
  });
}
