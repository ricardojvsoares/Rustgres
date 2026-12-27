/** The newest copy. An older one whose text is still on its way then does nothing. */
let newest = {};

/** Counts something as the newest copy that this module did not make. */
export const copiedElsewhere = () => void (newest = {});

/**
 * Does the work of a copy, which can ask whether it is still the newest one. Returns that question, which goes on
 * telling it, or false when a newer one took its place.
 */
export async function asNewest(work: (isNewest: () => boolean) => Promise<void>): Promise<false | (() => boolean)> {
  const before = newest;
  const mine = {};
  newest = mine;
  const isNewest = () => newest === mine;
  try {
    await work(isNewest);
    return isNewest;
  } catch (e) {
    // What the newer copy says is what counts.
    if (!isNewest()) return false;
    // This one copied nothing, so one that still waits is the newest again.
    newest = before;
    throw e;
  }
}

/** Puts a text on the clipboard, or fails and leaves the clipboard as it was. */
export const copyText = (text: string) => asNewest(() => write(text));

export async function write(text: string) {
  // The clipboard interface exists only on localhost and over HTTPS.
  if (navigator.clipboard) return navigator.clipboard.writeText(text);
  let given = false;
  const give = (event: ClipboardEvent) => {
    // A text field would turn every line ending into LF.
    event.clipboardData!.setData("text/plain", text);
    // Then the browser, and the SQL editor when it has the focus, leave that text there.
    event.preventDefault();
    // It is no copy of the user, which would count as a newer one.
    event.stopPropagation();
    given = true;
  };
  // This tells the browser that there is something to copy, also when nothing is selected.
  const offer = (event: Event) => event.preventDefault();
  document.addEventListener("copy", give, true);
  document.addEventListener("beforecopy", offer, true);
  let allowed: boolean;
  try {
    allowed = isTyping() ? document.execCommand("copy") : withSelection(() => document.execCommand("copy"));
  } finally {
    document.removeEventListener("copy", give, true);
    document.removeEventListener("beforecopy", offer, true);
  }
  if (!allowed || !given) {
    throw new Error("Nothing was copied, because the browser refused it. Without HTTPS, it allows copying only shortly after a key or a click.");
  }
}

/** Whether the user is in a text, which must keep the focus and the selection. */
const isTyping = () => !!document.activeElement?.matches("input, textarea, [contenteditable=true]");

/** Some browsers copy only when something is selected. */
function withSelection(work: () => boolean): boolean {
  const focused = document.activeElement as HTMLElement | null;
  const area = document.createElement("textarea");
  area.value = " ";
  // Nothing outside an open dialog can be selected.
  (document.querySelector("dialog:modal") ?? document.body).append(area);
  area.select();
  try {
    return work();
  } finally {
    area.remove();
    focused?.focus();
  }
}
