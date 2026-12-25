import { api, request } from "./api";
import { app, ask } from "./app.svelte";
import { newId } from "./ids";
import type { Result } from "./result.svelte";
import type { Tab } from "./tab.svelte";

export type Format = "csv" | "json";

/** Saves the result on screen as a file. */
export async function exportResult(tab: Tab, format: Format) {
  const result = tab.shown;
  if (!result || tab.running || tab.exporting) return;
  const name = tab.object?.name ?? tab.title;
  if (!result.canOpenCells) {
    const missing = incomplete(result);
    if (missing && !(await ask({ title: "Export an incomplete result?", text: missing, confirm: "Export anyway" }))) return;
    const rows = result.held().map((row) => row.slice(0, result.columns.length));
    const file = await request("POST", "/export", { format, name, columns: result.columns, rows });
    return saveBlob(await file.blob(), `${name}.${format}`);
  }
  const key = newId();
  tab.exporting = true;
  try {
    saveLink(`/api/tabs/${tab.id}/results/${result.resultId}/export?${new URLSearchParams({ format, name, key })}`);
    const end = await api<{ rows: number; error: string | null } | null>("GET", `/tabs/${tab.id}/exports/${key}`);
    if (end?.error) app.notice = `The export is incomplete: ${end.error}`;
  } finally {
    tab.exporting = false;
  }
}

/** What an export of rows held by the browser would lack, or `null`. */
function incomplete(result: Result): string | null {
  const rows = result.held();
  const count = rows.length.toLocaleString("en");
  if (result.end === "firstPage") {
    return `Only the first ${count} rows were loaded, because other statements follow this one. Run it alone to export every row.`;
  }
  if (result.end === "discarded") {
    return `Only the first ${count} rows were kept, because this statement cannot be read in pages.`;
  }
  if (result.expired) return `This result is closed. Only the first ${count} rows are still available. Run it again to export every row.`;
  const short = rows.flat().filter((cell) => cell !== null && typeof cell === "object").length;
  if (short) return `${short.toLocaleString("en")} long values were loaded only in part, and would be cut off in the file.`;
  return null;
}

/** Lets the browser download a file straight from the server. */
function saveLink(href: string, name = "") {
  const link = document.createElement("a");
  link.href = href;
  link.download = name;
  link.click();
}

function saveBlob(blob: Blob, name: string) {
  const url = URL.createObjectURL(blob);
  saveLink(url, name);
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}
