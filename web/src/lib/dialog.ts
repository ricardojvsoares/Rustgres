import { flushSync } from "svelte";

/**
 * Closes a dialog so that the page knows at once.
 *
 * The browser hides a dialog first and sends its close event later. Keys can come in between, and
 * would act as if the dialog were still open. `closed` runs once, whatever closed the dialog.
 */
export function closing(dialog: () => HTMLDialogElement | undefined, closed: () => void) {
  let told = false;
  const tell = () => {
    if (told) return;
    told = true;
    closed();
  };
  const close = () => {
    // This also puts the focus back, which nothing can do while the dialog is open.
    dialog()?.close();
    tell();
    // Take the dialog off the page, so that the next one starts afresh.
    flushSync();
  };
  const events = {
    onclose: tell,
    oncancel: (event: Event) => {
      event.preventDefault();
      close();
    },
  };
  return { close, events };
}
