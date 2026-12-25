import { EditorView } from "@codemirror/view";
import { flushSync } from "svelte";

/**
 * Keeps a key that is held down from acting on whatever has the focus now, until a key is pressed
 * anew. It was meant for what had the focus before.
 */
export function ignoreHeldKey() {
  const stop = (event: KeyboardEvent) => {
    if (!event.repeat) return removeEventListener("keydown", stop, true);
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  addEventListener("keydown", stop, true);
}

/**
 * Puts the cursor back into the editor, when the editor has the focus again.
 *
 * The browser gives back the focus only. After a text field of the dialog the cursor is still outside
 * of the editor, and what is typed there is lost. The editor corrects that a little later, but not at
 * all when the dialog was open for a moment only.
 */
function restoreCursor() {
  const { activeElement } = document;
  if (activeElement instanceof HTMLElement && activeElement.isContentEditable) EditorView.findFromDOM(activeElement)?.focus();
}

/**
 * Closes a dialog so that the page knows at once.
 *
 * The browser hides a dialog first and sends its close event later. Keys can come in between, and
 * would act as if the dialog were still open. `closed` runs once, whatever closed the dialog.
 *
 * Call it before the dialog is shown: a key that opened it must not choose anything in it.
 */
export function closing(dialog: () => HTMLDialogElement | undefined, closed: () => void) {
  let told = false;
  ignoreHeldKey();
  const tell = () => {
    if (told) return;
    told = true;
    restoreCursor();
    closed();
  };
  const close = () => {
    // This also puts the focus back, which nothing can do while the dialog is open.
    dialog()?.close();
    ignoreHeldKey();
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
