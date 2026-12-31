import { api, ApiFail, errorText, request, wordless, type Cell } from "./api";
import { app, ask } from "./app.svelte";
import { load } from "./load";
import type { Result, Selected } from "./result.svelte";
import type { Tab } from "./tab.svelte";

/** What each format ends its files with. */
const EXTENSIONS = { csv: "csv", tsv: "tsv", json: "json", jsonl: "jsonl", markdown: "md", insert: "sql", copy: "sql" };
export type Format = keyof typeof EXTENSIONS;

export interface Choice {
  format: Format;
  /** The table that a script writes to. */
  table?: { schema: string; name: string };
  /** Only for CSV and TSV. */
  harmlessFormulas?: boolean;
}

/** What the panel is opened for. */
export interface ExportOf {
  tab: Tab;
  result: Result;
  format?: Format;
  /** Whether it starts with the selected cells, and not with all rows. */
  selection?: boolean;
  /** What was selected when it was opened. */
  part?: Selected;
}

/** How long to wait before asking again how an export ended: at first, at most, and after no answer. */
const FIRST_PAUSE = 25;
const LONGEST_PAUSE = 500;
const PAUSE_AFTER_FAILURE = 1_000;
/** How often without an answer that makes sense. */
const ASK_TIMES = 5;
/** How often without any, which is about a minute. After sleep the network takes a while to come back. */
const ASK_TIMES_OFFLINE = 60;

/** The most that the server takes back of rows that only the browser holds: `EXPORT_BODY_LIMIT` in `http/tabs.rs`. */
const BODY_LIMIT = 64 * 1024 * 1024;
const TOO_LARGE =
  "These rows are too large to export this way. Only this page has them and must send them back, but Rustgres takes at most 64 MB, "
  + "and a proxy in front of it often less. Read them with a single SELECT, which has no such limit, or with fewer columns.";

const GONE = "This result is closed, and not all of the selected rows are here any more. Choose “All rows” to read them again.";

/** With the name of the whole, a part could be taken for it later. */
const nameOf = (tab: Tab, part?: Selected) => `${tab.object?.name ?? tab.title}${part ? "-selection" : ""}`;
/** The name that the file gets, without what no file name can hold: `attachment` in `http/tabs.rs`. */
const fileOf = (tab: Tab, format: Format, part?: Selected) => `${nameOf(tab, part).replace(/[\p{Cc}"\\/:*?<>|%]/gu, "_")}.${EXTENSIONS[format]}`;

let openings = 0;

/**
 * Opens the panel, once its code is here. Who has gone on with something else by then gets a message
 * instead, because a key would act in the panel that was meant for what lies behind it.
 */
export async function openExportPanel(
  of: Omit<ExportOf, "part">,
  wentOn = nextAct(),
  otherwise = "The panel for the export was not opened, because you went on with something else while it was loading.",
) {
  const part = of.result.grid?.selected();
  // The menu of a cell can outlive the rows that it was opened for. All rows are not what was asked for.
  if (of.selection && !part) throw new Error("Nothing was exported, because nothing is selected any more. Select the rows again.");
  const mine = ++openings;
  await load(() => import("../components/ExportPanel.svelte"));
  if (!wentOn.aborted) app.exportPanel = { ...of, part };
  // Or the user has just asked for it once more.
  else if (mine === openings) tell(otherwise);
}

/** Exports the result on screen, without the panel unless there is something to decide. */
export async function exportResult(tab: Tab, format: Format) {
  const result = tab.shown;
  if (!result || tab.running || tab.exporting) return;
  const wentOn = nextAct();
  const openPanel = (why: string) =>
    openExportPanel({ tab, result, format }, wentOn, `${fileOf(tab, format)} was not exported. ${why}`);
  const missing = incomplete(result);
  if (missing && result.expired) return openPanel(missing.text);
  if (missing && !(await ask({ title: "Export an incomplete result?", text: missing.text, confirm: "Export anyway" }))) return;

  const stop = new AbortController();
  tab.exporting = true;
  tab.stopExport = () => stop.abort();
  let save: () => Promise<void>;
  try {
    save = await prepare(tab, result, { format }, { signal: stop.signal });
  } catch (e) {
    if (stop.signal.aborted) return;
    if (!result.expired) throw e;
    return openPanel(errorText(e));
  } finally {
    tab.exporting = false;
    tab.stopExport = undefined;
  }
  await save();
}

/**
 * Has the server check an export, of everything or a part. What this returns saves the file, and tells the
 * user when that did not end well.
 */
export async function prepare(
  tab: Tab,
  result: Result,
  choice: Choice,
  { part, signal }: { part?: Selected; signal?: AbortSignal } = {},
): Promise<() => Promise<void>> {
  const name = nameOf(tab, part);
  const file = fileOf(tab, choice.format, part);
  if (result.onServer) {
    try {
      await tab.settled();
      const path = `/tabs/${tab.id}/results/${result.resultId}/exports`;
      const { first, rows, columns } = part ?? {};
      const body = { ...choice, name, part: part && { first, rows, columns } };
      const { key } = await api<{ key: string }>("POST", path, body, { signal });
      return () => download(tab, key, file);
    } catch (e) {
      if (!(e instanceof ApiFail && (e.code === "expired" || e.pg?.kind === "connection"))) throw e;
      result.expired = true;
      // Otherwise all that was asked for is here, and nothing has to be decided.
      if (incomplete(result, part)) throw e;
    }
  }
  const { styles } = result;
  const places = part?.columns ?? [...result.columns.keys()];
  const columns = places.map((place) => result.columns[place]!);
  const held = part ? selectedRows(result, part) : result.held();
  if (!held) throw new Error(GONE);
  const rows = held.map((row) => places.map((place) => row[place]!));
  const body = { ...choice, name, columns, styles, rows };
  // The server would hang up in the middle of a larger one, which looks as if it were gone.
  if (new Blob([JSON.stringify(body)]).size > BODY_LIMIT) throw new Error(TOO_LARGE);
  const reply = await request("POST", "/export", body, { signal }).catch((e) => {
    throw e instanceof ApiFail && e.status === 413 ? new Error(TOO_LARGE) : e;
  });
  const blob = await reply.blob().catch((e) => {
    throw signal?.aborted ? e : wordless(reply.status);
  });
  return async () => saveBlob(blob, file);
}

/**
 * Lets the browser download a file, and asks the server how it ended. The browser cannot tell: behind
 * some proxies a part of a file looks like the whole.
 */
async function download(tab: Tab, key: string, file: string) {
  tab.exporting = true;
  try {
    saveLink(`/api/tabs/${tab.id}/exports/${key}/file`);
    const { error } = await end(tab, `/tabs/${tab.id}/exports/${key}`);
    if (error) tell(`${file} is incomplete: ${error}\nIf the browser kept the file, delete it.`);
  } catch (e) {
    tell(`${file} may be incomplete, because Rustgres did not say how the export ended: ${errorText(e)}\nExport it again to be sure.`);
  } finally {
    tab.exporting = false;
  }
}

/**
 * Asks again and again how an export ended. The server answers at once: a request that waited would take
 * one more of the six connections that browsers open to it, and three exports would use them all.
 */
async function end(tab: Tab, path: string): Promise<{ error: string | null }> {
  let pause = FIRST_PAUSE;
  for (let failures = 0, offline = 0; ; ) {
    await new Promise((resolve) => setTimeout(resolve, pause));
    try {
      const ended = await api<{ error: string | null } | null | undefined>("GET", path);
      if (ended?.error !== undefined) return ended;
      if (ended !== null) throw wordless(200);
      failures = offline = 0;
      pause = Math.min(2 * pause, LONGEST_PAUSE);
    } catch (e) {
      // The server forgets the exports of a tab with the tab.
      if (tab.closed) throw new Error("Its tab was closed.");
      // What Rustgres itself says is final.
      if (!(e instanceof ApiFail)) throw e;
      const patience = e.code === "offline" ? ++offline < ASK_TIMES_OFFLINE : e.code === "unknown" && ++failures < ASK_TIMES;
      if (!patience) throw e;
      pause = PAUSE_AFTER_FAILURE;
    }
  }
}

/**
 * What an export lacks, or `null` when it is known to have everything: because Postgres holds the rows, or
 * because all of them are here. `rows` can still be exported, and `again` says whether reading them again
 * could help. A selection is never read again, because its rows could be others by then.
 */
export function incomplete(result: Result, part?: Selected): { text: string; rows: number; again: boolean } | null {
  if (result.onServer) return null;
  if (part) {
    const rows = selectedRows(result, part);
    if (!rows) return { text: GONE, rows: 0, again: false };
    const text = cutOff(rows.map((row) => part.columns.map((column) => row[column]!)));
    return text ? { text, rows: rows.length, again: false } : null;
  }
  const { end, broken, total } = result;
  const held = result.held();
  const rows = held.length;
  const [first, are, were] = rows === 1 ? ["first row", "is", "was"] : [`first ${rows.toLocaleString("en")} rows`, "are", "were"];
  const texts: string[] = [];
  if (end !== "all" && rows !== total) {
    if (broken) texts.push(`${broken} ${rows ? `Only the ${first} ${are} here.` : "None of them is here."}`);
    else if (end === "firstPage") {
      texts.push(`Only the ${first} ${were} loaded, because other statements follow this one. Run it alone to export every row.`);
    } else if (end === "discarded") {
      texts.push(`Only the ${first} ${were} kept, because this statement cannot be read in pages.`);
    } else if (end === "more") {
      texts.push(`This result is closed. ${rows ? `Only its ${first} ${are} still here.` : "The page has none of its first rows any more."}`);
    } else texts.push(`The page cannot tell whether these are all rows. ${rows ? `Only the ${first} ${are} here.` : "None is here."}`);
  }
  const cut = cutOff(held);
  if (cut) texts.push(cut);
  return texts.length ? { text: texts.join(" "), rows, again: end !== "discarded" } : null;
}

/** The selected rows, when the browser holds all of them. */
function selectedRows(result: Result, { first, rows }: Selected): Cell[][] | null {
  const found: Cell[][] = [];
  for (let i = first; i < first + rows; i++) {
    const row = result.row(i);
    if (!row) return null;
    found.push(row);
  }
  return found;
}

/** Says how many values of these rows are here only in part. */
function cutOff(rows: Cell[][]): string | undefined {
  const short = rows.flat().filter((cell) => cell !== null && typeof cell === "object").length;
  if (!short) return undefined;
  const values = short === 1 ? "1 long value was" : `${short.toLocaleString("en")} long values were`;
  return `${values} loaded only in part, and would be cut off in the file.`;
}

/** Aborted as soon as the user presses a key or clicks. A key that is still held is not a new one. */
function nextAct(): AbortSignal {
  const act = new AbortController();
  const went = (event: Event) => (event as KeyboardEvent).repeat || act.abort();
  for (const type of ["keydown", "pointerdown"]) addEventListener(type, went, { capture: true, signal: act.signal });
  return act.signal;
}

/** Adds to a message that is still there, because that can be about another file. */
function tell(text: string) {
  app.fileNotice = app.fileNotice ? `${app.fileNotice}\n\n${text}` : text;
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
