import type { Page } from "@playwright/test";
import { expect, type Backend } from "./fixtures";
import { button, menuItem, treeItem } from "./helpers";
import type { Affected } from "../src/lib/import/words";

/** What `GET …/imports/target` answers, read from the database by hand. */
const TARGET = (schema: string, table: string) => `
  with t as (select * from pg_class where relnamespace = '${schema}'::regnamespace and relname = '${table}')
  select json_build_object(
    'columns', (select json_agg(json_build_object(
        'name', attname, 'typeName', format_type(atttypid, atttypmod),
        'writable', attgenerated = '' and attidentity <> 'a',
        'required', attnotnull and not atthasdef and attidentity = '') order by attnum)
      from pg_attribute a, t where attrelid = t.oid and attnum > 0 and not attisdropped),
    'keys', (select coalesce(json_agg(json_build_object('name', i.relname, 'primary', indisprimary, 'columns',
        (select json_agg(attname order by n) from unnest(indkey) with ordinality k(num, n)
          join pg_attribute on attrelid = indrelid and attnum = num and n <= indnkeyatts)) order by indisprimary desc), '[]')
      from pg_index x join pg_class i on i.oid = indexrelid, t
      where indrelid = t.oid and indisunique and indisvalid and indimmediate and indpred is null and indexprs is null),
    'reason', (select case when relkind in ('r', 'p') then null else 'Rows cannot be imported into a view.' end from t))::text`;

/** Whether the server has step 3 of importing. Then nothing is answered in its place. */
export async function hasRowsStep(backend: Backend) {
  const reply = await backend.api.get("/api/connections/none/imports/target?schema=a&table=b");
  // This is what every unknown route says.
  return (await reply.json()).error.message !== "Not found.";
}

/** Answers for the columns of a table while the server cannot. Without `affects`, it is left out as an older server would. */
export async function targets(page: Page, backend: Backend, affects?: Affected[]) {
  if (await hasRowsStep(backend)) return;
  await page.route("**/imports/target?*", async (route) => {
    const { pathname, searchParams: query } = new URL(route.request().url());
    const script = TARGET(query.get("schema")!, query.get("table")!);
    try {
      // In a session of its own, because the test may be using the one of `backend.sql` now.
      const reply = await backend.api.post("/api/tabs/targets/run", { data: { connectionId: pathname.split("/")[3], script } });
      const row = (await reply.text()).split("\n").find((line) => line.startsWith("["))!;
      await route.fulfill({ json: { ...JSON.parse(JSON.parse(row)[0]), affects } });
    } catch {
      // The test has ended, and its database is gone. Otherwise the screen says that this failed.
      await route.abort().catch(() => {});
    }
  });
}

export const screen = (page: Page) => page.getByRole("region", { name: "Import", exact: true });
/** A choice above the preview. */
export const field = (page: Page, name: string) => {
  const [select, text, box] = (["combobox", "textbox", "checkbox"] as const).map((role) => screen(page).getByRole(role, { name, exact: true }));
  return select!.or(text!).or(box!);
};
export const rows = (page: Page) => page.getByRole("table", { name: "First rows of the file" });
export const target = (page: Page, column: string) => page.getByLabel(`Column for ${column}`, { exact: true });
export const reviewButton = (page: Page) => button(page, "Review import");
export const importButton = (page: Page) => button(page, "Import");

/** Opens the import screen from the menu of a table. */
export async function openImport(page: Page, table: string) {
  await button(page, "Refresh all schemas").click();
  await treeItem(page, table).click({ button: "right" });
  await menuItem(page, "Import a file…").click();
  await expect(screen(page)).toBeVisible();
}

export const give = (page: Page, name: string, content: string | Buffer) =>
  screen(page).locator("input[type=file]").setInputFiles({ name, mimeType: "", buffer: Buffer.from(content) });

/** How many imports the server holds open. Each has a connection with a transaction, and nothing else here has one. */
export const openImports = (backend: Backend) =>
  backend.sql(`select count(*) from pg_stat_activity
    where datname = current_database() and pid <> pg_backend_pid() and xact_start is not null and backend_type = 'client backend'`)
    .then(([row]) => Number(row![0]));

/** Gives a file and presses "Import". What happens then is up to the test. */
export async function begin(page: Page, name: string, content: string | Buffer) {
  await give(page, name, content);
  await reviewButton(page).click();
  await importButton(page).click();
}

export const ended = (page: Page, name: string) => screen(page).getByRole("heading", { name });

/** Something that others wait for until it is opened. */
export function gate() {
  let open = () => {};
  const opened = new Promise<void>((done) => (open = done));
  return { open, opened };
}

interface Problem { row: number; line: number; column: string | null; message: string }
/** What a server with step 3 of importing would answer. */
export interface Pretended {
  sql?: string;
  /** What differs from an outcome without any rows. */
  outcome?: object;
  failure?: { code: string; message: string; problems: { rows: number; first: Problem[] } };
  warnings?: { row: number; column: string; kind: string; message: string }[];
  reason?: string;
}

const NOTHING = { read: 0, inserted: 0, updated: 0, kept: 0, deleted: 0, invalid: { rows: 0, first: [] }, unexpected: [] };

/**
 * Answers in place of a server without step 3 of importing, as its plan describes it. Returns whether
 * the server has it, and then does nothing.
 */
export async function pretend(page: Page, backend: Backend, pretended: Pretended) {
  if (await hasRowsStep(backend)) return true;
  await page.route("**/imports/preview", async (route) => {
    const { into } = route.request().postDataJSON();
    const response = await route.fetch();
    if (!into || !response.ok()) return route.fulfill({ response });
    const sent = new Set(into.columns.map(({ from }: { from: string }) => from));
    const warnings = (pretended.warnings ?? []).filter(({ column }) => sent.has(column));
    await route.fulfill({ json: { ...(await response.json()), warnings, reason: pretended.reason ?? null } });
  });
  await page.route(/\/api\/connections\/[^/]+\/imports$/, (route) => route.fulfill({ json: { id: "pretended", sql: pretended.sql ?? "INSERT" } }));
  await page.route("**/imports/pretended/chunks/*", (route) => route.fulfill({ json: { rows: 1 } }));
  await page.route("**/imports/pretended", (route) => route.fulfill({ status: 204 }));
  await page.route("**/imports/pretended/finish", (route) => {
    const { failure } = pretended;
    if (!failure) return route.fulfill({ json: { ...NOTHING, ...pretended.outcome } });
    return route.fulfill({ status: 422, json: { error: { code: failure.code, message: failure.message }, problems: failure.problems } });
  });
  return false;
}
