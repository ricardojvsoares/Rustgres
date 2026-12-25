import { app } from "./app.svelte";
import type { Tab } from "./tab.svelte";
import { tabs } from "./tabs.svelte";

/** Where a file would be dropped now. */
let over: HTMLElement | null = null;

function mark(place: HTMLElement | null) {
  if (place === over) return;
  over?.removeAttribute("data-dropping");
  place?.setAttribute("data-dropping", "");
  over = place;
}

/** The id of a tab that takes files. An element with it as `data-takes-files` is a place to drop them. */
export const takesFiles = (tab: Tab) => (tab.table || tab.view?.kind === "import" ? tab.id : undefined);

/**
 * Follows a file that is dragged over the page.
 *
 * Without this, the browser would leave the page to show the file. Only tables and the import screen
 * take one. The editor has always read dropped files into its text, and does that itself.
 */
export function dragFile(event: DragEvent) {
  const { dataTransfer: data, target } = event;
  if (!data?.types.includes("Files")) return;
  const at = target instanceof Element ? target : null;
  if (event.type === "dragleave") {
    // Between two elements the next event follows at once.
    if (!event.relatedTarget) mark(null);
    return;
  }
  const editor = !!at?.closest(".cm-editor");
  const place = at?.closest<HTMLElement>("[data-takes-files]") ?? null;
  event.preventDefault();
  if (event.type === "dragover") {
    data.dropEffect = place || editor ? "copy" : "none";
    mark(place);
    return;
  }
  mark(null);
  if (!place || event.type !== "drop") return;
  const tab = tabs.list.find((tab) => tab.id === place.dataset.takesFiles);
  if (data.files.length !== 1) app.notice = "Drop one file at a time.";
  // It looks like a file, but cannot be read as one.
  else if (data.items[0]?.webkitGetAsEntry()?.isDirectory) app.notice = "That is a folder. Drop a file.";
  else if (tab) take(tab, data.files[0]!);
}

function take(tab: Tab, file: File) {
  if (tab.object) tabs.openImport(tab.object.schema, tab.object, file);
  else if (tab.importing?.take(file)) tabs.select(tab);
  else app.notice = "This tab is still busy with another file.";
}
