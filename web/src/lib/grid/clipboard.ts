import { asNewest, copiedElsewhere, write } from "../clipboard";
import { fromTsv, plainBreaks } from "./text";

/**
 * Puts a text on the clipboard that is still on its way, or fails and leaves the clipboard as it was.
 * Returns false when a newer copy took its place, or else whether it is still the newest one, at any time.
 *
 * Browsers allow this only shortly after a key or a click, so they are asked at once.
 */
export function copyLater(text: Promise<string>): ReturnType<typeof asNewest> {
  return asNewest(async (isNewest) => {
    let left = false;
    const leave = () => (left = true);
    addEventListener("blur", leave);
    addEventListener("copy", notice);
    addEventListener("cut", notice);
    const ready = text
      .finally(() => {
        removeEventListener("blur", leave);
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

/** Hears what the user copies or cuts elsewhere in the page. From the first copy on, it listens for good. */
function notice(event: ClipboardEvent) {
  if (copies(event)) copiedElsewhere();
}

/** The most characters that a paste may have. */
export const MOST_PASTED = 4_000_000;

export type Copied = readonly (readonly (string | null)[])[];

/** The cells that were copied last, for as long as nothing else is copied in this page. */
let own: { isNewest: () => boolean; text: string; cells: Copied } | undefined;

/** Keeps the cells of a copy, because its text does not say everything about them. */
export function remember(isNewest: () => boolean, text: string, cells: Copied) {
  own = text.length > MOST_PASTED ? undefined : { isNewest, text: plainBreaks(text), cells };
}

/** The cells of a pasted text. When it is that of the last copy, they are the copied ones. */
export function cellsOf(text: string): Copied {
  return own?.isNewest() && own.text === plainBreaks(text) ? own.cells : fromTsv(text);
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
