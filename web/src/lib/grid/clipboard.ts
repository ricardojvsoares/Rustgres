import { asNewest, copiedElsewhere, write } from "../clipboard";

/**
 * Puts a text on the clipboard that is still on its way, or fails and leaves the clipboard as it was.
 * Returns false when a newer copy took its place.
 *
 * Browsers allow this only shortly after a key or a click, so they are asked at once.
 */
export function copyLater(text: Promise<string>): Promise<boolean> {
  return asNewest(async (isNewest) => {
    let left = false;
    const leave = () => (left = true);
    const other = (event: Event) => {
      if (copies(event as ClipboardEvent)) copiedElsewhere();
    };
    addEventListener("blur", leave);
    addEventListener("copy", other);
    addEventListener("cut", other);
    const ready = text
      .finally(() => {
        removeEventListener("blur", leave);
        removeEventListener("copy", other);
        removeEventListener("cut", other);
      })
      .then((text) => {
        if (!isNewest()) throw new Error("There is a newer copy.");
        // Another program may have copied something by now.
        if (left) throw new Error("Nothing was copied, because you left the window before the values were there. Copy again.");
        return text;
      });
    if (!navigator.clipboard || typeof ClipboardItem !== "function") return ready.then(write);
    const blob = ready.then((text) => new Blob([text], { type: "text/plain" }));
    // A browser that refuses at once does not look at it any more.
    blob.catch(() => {});
    // The text goes first, because its error says more than that of the clipboard.
    await Promise.all([ready, navigator.clipboard.write([new ClipboardItem({ "text/plain": blob })])]);
  });
}

/** Whether something gets on the clipboard with this event. The key alone does nothing when nothing is selected. */
function copies(event: ClipboardEvent): boolean {
  // The page did it itself, as the SQL editor does.
  if (event.defaultPrevented) return !!event.clipboardData?.types.length;
  const field = event.target as Partial<HTMLInputElement>;
  // In other fields and places the browser knows only what is selected, or nothing.
  if (typeof field.selectionStart !== "number") return event.type === "copy" && !!String(getSelection());
  if (field.type === "password" || (event.type === "cut" && field.readOnly)) return false;
  return field.selectionStart !== field.selectionEnd;
}
