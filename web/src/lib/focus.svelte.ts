import { ignoreHeldKey } from "./dialog";
import type { Tab } from "./tab.svelte";

/**
 * Gives the focus to the grid when what had it is gone or cannot be used for a while: the grid before this
 * one, or a button beside it. Who went on elsewhere meanwhile stays there.
 *
 * Call it in the component that holds the grid. `area` is its element, with the buttons.
 */
export function keepFocus(area: () => HTMLElement, tab: () => Tab) {
  let lost = false;
  /** With each of these, something there comes or goes. */
  const follow = ({ shown, running, exporting, table }: Tab) => void [shown?.grid, shown?.problem, running, exporting, table?.review];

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
