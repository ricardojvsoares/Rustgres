import type { Page } from "@playwright/test";
import { expect, server, type Backend } from "./fixtures";
import { button, menuItem, treeItem } from "./helpers";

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

/** The import is finished or not, and then nobody can ask any more how it ended. */
export async function forget(page: Page, finished: boolean) {
  let asked = 0;
  await page.route("**/imports/*/finish", async (route) => {
    if (!asked++) {
      if (finished) await route.fetch();
      return route.abort();
    }
    await route.fulfill({ status: 410, json: { error: { code: "import_ended", message: "This import has ended and cannot go on." } } });
  });
}

/** Points the connection of the page to something else, or changes it in another way. */
export async function edit(page: Page, change: () => Promise<unknown>) {
  await page.keyboard.press("Control+k");
  await page.keyboard.type("edit connection");
  await page.keyboard.press("Enter");
  await change();
  await page.getByRole("button", { name: /^Save/ }).click();
  await expect(screen(page)).toBeVisible();
}

/** Another window points the connection of the page to a database. The page does not hear of it. */
export async function moveElsewhere(backend: Backend, database: string) {
  const [mine] = await (await backend.api.get("/api/connections")).json();
  const data = { ...server, database, name: "shop", sslMode: "disable", caCert: null, readOnly: false, color: null };
  expect((await backend.api.put(`/api/connections/${mine.id}`, { data })).ok()).toBe(true);
}
