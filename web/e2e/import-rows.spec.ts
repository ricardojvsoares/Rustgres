import type { Page } from "@playwright/test";
import { expect, server, test, type Backend } from "./fixtures";
import { button, cell } from "./helpers";
import {
  ended, field, gate, give, importButton, openImport, pretend, reviewButton, rows, screen, target, targets, type Pretended,
} from "./importing";
import type { Affected } from "../src/lib/import/words";

// These need step 3 of importing. While the server does not have it, `pretend` answers in its place.
// With a server that has it, nothing is pretended, and the tests look into the database as well.

const PEOPLE = "create table people(id int primary key, name text not null, price numeric(6, 2))";
const SAVED = "public.people has the rows of the file";

/** Opens the screen. Returns whether the server does all of the work itself. */
async function start(page: Page, backend: Backend, sql: string, pretended: Pretended, affects?: Affected[]) {
  await targets(page, backend, affects);
  await backend.sql(sql);
  await openImport(page, "people");
  return pretend(page, backend, pretended);
}

const radio = (page: Page, name: string) => screen(page).getByRole("radio", { name });
const UPDATE = "Update those with the same key, and add the others";
const LEAVE = "Keep those with the same key, and add the others";
const REPLACE = "Delete them all first";
const KEEP = "Keep them, and add the rows of the file";

/** Presses "Review import", and returns what was asked for. */
async function review(page: Page) {
  const sent = page.waitForRequest((r) => r.method() === "POST" && /\/connections\/[^/]+\/imports$/.test(r.url()));
  await reviewButton(page).click();
  const body = (await sent).postDataJSON();
  await expect(importButton(page)).toBeEnabled();
  return body as { existing: object; skipInvalid: boolean };
}

test("replacing the rows asks for a confirmation that names the table", async ({ workspace: page, backend }) => {
  const real = await start(page, backend, `${PEOPLE}; insert into people values (7, 'old', 1), (8, 'older', 1)`, {
    sql: 'LOCK TABLE "public"."people" IN SHARE ROW EXCLUSIVE MODE;\nDELETE FROM "public"."people";\nINSERT INTO "public"."people"',
    outcome: { read: 1, inserted: 1, deleted: 2 },
  });
  await give(page, "people.csv", "id,name\n1,Ann\n");
  await expect(radio(page, "Keep them, and add the rows of the file")).toBeChecked();
  await radio(page, REPLACE).check();
  const { existing } = await review(page);
  expect(existing).toEqual({ rows: "replace" });
  await expect(screen(page)).toContainText("Every row that is there now is deleted first.");
  await expect(page.getByRole("region", { name: "SQL to run" })).toContainText('DELETE FROM "public"."people"');
  const question = page.getByRole("dialog", { name: "Replace all rows of people?" });
  await importButton(page).click();
  await expect(question).toContainText("Every row that is in public.people now is deleted, and the rows of people.csv take their place.");
  await expect(question).toContainText(`This is the database ${backend.database} on ${server.host}, the connection shop.`);
  // No other table refers to this one, or the server does not say so.
  await expect(question).not.toContainText(/refer|undefined/);
  await question.getByRole("button", { name: "Cancel" }).click();
  await expect(importButton(page)).toBeVisible();
  expect(await backend.sql("select count(*) from people")).toEqual([["2"]]);
  await importButton(page).click();
  await question.getByRole("button", { name: "Replace all rows" }).click();
  await expect(ended(page, SAVED)).toBeVisible();
  await expect(screen(page).getByRole("listitem")).toHaveText(["2 rows deleted", "1 row added"]);
  if (real) expect(await backend.sql("select id, name from people")).toEqual([["1", "Ann"]]);
  // The next file starts with the choice that deletes nothing.
  await button(page, "Import another file").click();
  await expect(radio(page, KEEP)).toBeChecked();
});

test("replacing the rows says what happens to other tables", async ({ workspace: page, backend }) => {
  const refers = (table: string, action: string) => `create table ${table}(id int primary key, person int default 1 references people on delete ${action})`;
  await start(
    page, backend,
    [PEOPLE, refers("invoices", "cascade"), refers("orders", "cascade"), refers("notes", "set null"), refers("marks", "set default")].join(";"), {},
    [
      { schema: "public", table: "invoices", action: "delete" },
      { schema: "public", table: "orders", action: "delete" },
      { schema: "public", table: "notes", action: "setNull" },
      { schema: "public", table: "marks", action: "setDefault" },
    ],
  );
  const effects = "Rows of public.invoices and public.orders that refer to the old rows are deleted too. "
    + "In public.notes the reference is set to NULL. In public.marks the reference is set to its default.";
  await give(page, "people.csv", "id,name\n1,Ann\n");
  await review(page);
  await expect(screen(page)).not.toContainText("refer");
  await button(page, "Back to the choices").click();
  await radio(page, REPLACE).check();
  await review(page);
  await expect(screen(page)).toContainText(`Every row that is there now is deleted first. ${effects}`);
  await importButton(page).click();
  await expect(page.getByRole("dialog")).toContainText(`take their place. ${effects} If anything goes wrong, the old rows stay.`);
});

test("what is confirmed behind a question is what was reviewed", async ({ workspace: page, backend }) => {
  await start(page, backend, PEOPLE, {});
  await give(page, "people.csv", "id,name\n1,Ann\n");
  await radio(page, REPLACE).check();
  await review(page);
  const sent: string[] = [];
  page.on("request", (request) => /chunks|finish/.test(request.url()) && sent.push(request.url()));
  await importButton(page).click();
  const question = page.getByRole("dialog", { name: "Replace all rows of people?" });
  await expect(question).toBeVisible();
  // Nobody can reach the page behind the question. If something does all the same, nothing may run.
  await page.locator(".import").evaluate((element) => {
    const dataTransfer = new DataTransfer();
    dataTransfer.items.add(new File(["id,name\n2,Bob\n"], "other.csv"));
    element.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer }));
  });
  await expect(page.locator(".import")).toContainText("other.csv");
  await question.getByRole("button", { name: "Replace all rows" }).click();
  await expect(rows(page)).toContainText("Bob");
  await expect(reviewButton(page)).toBeEnabled();
  expect(sent).toEqual([]);
});

test("another database behind the connection starts with the choice that deletes nothing", async ({ workspace: page, backend }) => {
  await start(page, backend, PEOPLE, {});
  await radio(page, REPLACE).check();
  await page.keyboard.press("Control+k");
  await page.keyboard.type("edit connection");
  await page.keyboard.press("Enter");
  await page.getByLabel("Database").fill("postgres");
  await page.getByRole("button", { name: /^Save/ }).click();
  await expect(radio(page, KEEP)).toBeChecked();
});

test("a trigger that skips every row of a replacement is not called an empty file", async ({ workspace: page, backend }) => {
  const real = await start(page, backend, PEOPLE, { outcome: { read: 2 } });
  test.skip(real, "The server refuses this itself.");
  await give(page, "people.csv", "id,name\n1,Ann\n2,Bob\n");
  await radio(page, REPLACE).check();
  await review(page);
  await importButton(page).click();
  await page.getByRole("dialog").getByRole("button", { name: "Replace all rows" }).click();
  await expect(screen(page)).toContainText("2 rows of the file were skipped by a trigger or rule of the table.");
  await expect(screen(page)).not.toContainText("The file has no rows");
});

test("a replacement by invalid rows only says that nothing was deleted", async ({ workspace: page, backend }) => {
  const message = 'invalid input syntax for type integer: "x"';
  const real = await start(page, backend, `${PEOPLE}; insert into people values (7, 'old', 1)`, {
    outcome: { read: 1, invalid: { rows: 1, first: [{ row: 1, line: 2, column: "id", message }] } },
  });
  await give(page, "people.csv", "id,name\nx,Ann\n");
  await radio(page, REPLACE).check();
  await field(page, "Skip invalid rows, and list them at the end").check();
  await review(page);
  await importButton(page).click();
  await page.getByRole("dialog").getByRole("button", { name: "Replace all rows" }).click();
  await expect(screen(page)).toContainText("No row of the file is valid, so the table was left as it was.");
  await expect(page.getByRole("region", { name: "Invalid rows" })).toContainText(message);
  if (real) expect(await backend.sql("select count(*) from people")).toEqual([["1"]]);
});

test("warnings about one table are not shown for another", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; create table texts(id text, name text)`, {
    warnings: [{ row: 1, column: "id", kind: "invalid", message: 'invalid input syntax for type integer: "x"' }],
  });
  await give(page, "people.csv", "id,name\nx,Ann\n");
  await expect(screen(page)).toContainText("1 row does not fit");
  const { open, opened } = gate();
  await page.route("**/imports/preview", async (route) => {
    await opened;
    await route.fallback().catch(() => {});
  });
  await field(page, "Table").selectOption("texts");
  await expect(target(page, "id")).toHaveValue("id");
  await expect(screen(page)).not.toContainText("does not fit", { timeout: 1_000 });
  open();
});

test("a file without rows does not empty the table", async ({ workspace: page, backend }) => {
  const real = await start(page, backend, `${PEOPLE}; insert into people values (7, 'old', 1)`, { outcome: {} });
  await give(page, "people.csv", "id,name\n");
  await radio(page, REPLACE).check();
  await review(page);
  await importButton(page).click();
  await page.getByRole("dialog").getByRole("button", { name: "Replace all rows" }).click();
  await expect(screen(page)).toContainText("The file has no rows to write, so the table was left as it was.");
  if (real) expect(await backend.sql("select count(*) from people")).toEqual([["1"]]);
});

test("another table starts with the choice that deletes nothing", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; create table other(id int)`, {});
  await radio(page, REPLACE).check();
  await field(page, "Table").selectOption("other");
  await expect(radio(page, "Keep them, and add the rows of the file")).toBeChecked();
});

test("rows with the same key are updated", async ({ workspace: page, backend }) => {
  const real = await start(page, backend, `${PEOPLE}; alter table people add unique (name, price); insert into people values (1, 'old', 1), (2, 'same', 2)`, {
    sql: 'INSERT INTO "public"."people" ON CONFLICT ("id") DO UPDATE',
    outcome: { read: 2, inserted: 1, updated: 1 },
  });
  await give(page, "people.csv", "id,name\n1,new\n3,Eve\n");
  await radio(page, UPDATE).check();
  await expect(field(page, "Key").locator("option")).toHaveText(["id (primary key)", "name, price"]);
  // The file has no price, so this key cannot be compared.
  await field(page, "Key").selectOption("name, price");
  await expect(screen(page)).toContainText("Rows cannot be matched without price.");
  await expect(reviewButton(page)).toBeDisabled();
  await field(page, "Key").selectOption("id (primary key)");
  await target(page, "name").selectOption("");
  await expect(screen(page)).toContainText("There is nothing to update besides the key.");
  await target(page, "name").selectOption("name");
  const { existing } = await review(page);
  expect(existing).toEqual({ rows: "match", key: ["id"], update: true });
  await expect(page.getByRole("region", { name: "SQL to run" })).toContainText("DO UPDATE");
  await importButton(page).click();
  await expect(screen(page).getByRole("listitem")).toHaveText(["1 row added", "1 row updated"]);
  if (real) expect(await backend.sql("select id, name from people order by id")).toEqual([["1", "new"], ["2", "same"], ["3", "Eve"]]);
});

test("rows with the same key are left as they are", async ({ workspace: page, backend }) => {
  const real = await start(page, backend, `${PEOPLE}; insert into people values (1, 'old', 1)`, { outcome: { read: 2, inserted: 1, kept: 1 } });
  await give(page, "people.csv", "id,name\n1,new\n3,Eve\n");
  await radio(page, LEAVE).check();
  expect((await review(page)).existing).toEqual({ rows: "match", key: ["id"], update: false });
  await importButton(page).click();
  await expect(screen(page).getByRole("listitem")).toHaveText(["1 row added", "1 row left as it was"]);
  if (real) expect(await backend.sql("select id, name from people order by id")).toEqual([["1", "old"], ["3", "Eve"]]);
});

test("without a key, rows cannot be matched", async ({ workspace: page, backend }) => {
  await start(page, backend, "create table people(id int, name text)", {});
  await give(page, "people.csv", "id,name\n1,Ann\n");
  await expect(screen(page)).toContainText("Rows can be matched only in a table with a primary key or a unique constraint.");
  await expect(radio(page, UPDATE)).toBeDisabled();
  await expect(radio(page, LEAVE)).toBeDisabled();
  await expect(radio(page, REPLACE)).toBeEnabled();
});

test("a key that is twice in the file is listed", async ({ workspace: page, backend }) => {
  const real = await start(page, backend, PEOPLE, {
    failure: {
      code: "repeated_keys", message: "1 row repeats a key, so nothing was imported.",
      problems: { rows: 1, first: [{ row: 2, line: 3, column: "id", message: "The same key is in line 2." }] },
    },
  });
  await give(page, "people.csv", "id,name\n1,Ann\n01,Bob\n");
  await radio(page, LEAVE).check();
  await review(page);
  await importButton(page).click();
  await expect(ended(page, "Nothing was imported")).toBeVisible();
  await expect(page.getByRole("region", { name: "Rows that repeat a key" }).getByRole("row").nth(1)).toContainText("3");
  // Skipping invalid rows would not help.
  await expect(screen(page)).not.toContainText("skip invalid rows");
  if (real) expect(await backend.sql("select count(*) from people")).toEqual([["0"]]);
});

test("invalid rows are skipped when asked, and listed", async ({ workspace: page, backend }) => {
  const message = 'invalid input syntax for type integer: "x"';
  const real = await start(page, backend, PEOPLE, {
    warnings: [{ row: 2, column: "id", kind: "invalid", message }],
    outcome: { read: 3, inserted: 1, invalid: { rows: 2, first: [{ row: 2, line: 3, column: "id", message }, { row: 3, line: 4, column: null, message: "The row has 3 values instead of 2." }] } },
  });
  await give(page, "people.csv", "id,name\n1,Ann\nx,Bob\n3,Eve,more\n");
  await expect(screen(page)).toContainText("2 rows do not fit, which would stop the import");
  await field(page, "Skip invalid rows, and list them at the end").check();
  await expect(screen(page)).toContainText("2 rows do not fit and would be skipped");
  expect((await review(page)).skipInvalid).toBe(true);
  await expect(screen(page)).toContainText("Invalid rows are skipped and listed.");
  await importButton(page).click();
  await expect(screen(page).getByRole("listitem")).toHaveText(["1 row added", "2 invalid rows skipped"]);
  const list = page.getByRole("region", { name: "Invalid rows" }).getByRole("row");
  await expect(list.nth(1).getByRole("cell")).toHaveText(["2", "3", "id", message]);
  await expect(list.nth(2).getByRole("cell")).toHaveText(["3", "4", "whole row", "The row has 3 values instead of 2."]);
  if (real) expect(await backend.sql("select id from people")).toEqual([["1"]]);
});

test("the preview marks each value that does not fit, for the columns that are chosen", async ({ workspace: page, backend }) => {
  await start(page, backend, PEOPLE, {
    warnings: [
      { row: 1, column: "price", kind: "changed", message: "Will be rounded to 12.35." },
      { row: 2, column: "name", kind: "invalid", message: "This column does not allow NULL." },
      { row: 2, column: "id", kind: "invalid", message: 'invalid input syntax for type integer: "x"' },
    ],
  });
  await give(page, "people.csv", "id,name,price\n1,Ann,12.345\nx,,1\n");
  const row = (number: number) => rows(page).getByRole("row").nth(number);
  await expect(row(1).getByRole("cell").last()).toHaveAccessibleName(/12\.345 \(Will be rounded to 12\.35\.\)/);
  await expect(row(2)).toContainText("(This column does not allow NULL.)");
  // Two values of one row.
  const note = screen(page).getByText("1 row does not fit, which would stop the import. 1 value would be changed");
  await expect(note).toBeVisible();
  await note.click();
  const list = page.getByRole("region", { name: "What does not fit" }).getByRole("row");
  await expect(list).toHaveCount(4);
  await expect(list.nth(1)).toContainText("Will be rounded to 12.35.");
  // What was said about the old choice is gone at once, not only when the next answer is there.
  const { open, opened } = gate();
  await page.route("**/imports/preview", async (route) => {
    await opened;
    await route.fallback();
  });
  await target(page, "price").selectOption("");
  await expect(screen(page)).not.toContainText("would be changed");
  await expect(row(1)).not.toContainText("rounded");
  open();
  await expect(page.getByRole("region", { name: "Preview" })).toHaveAttribute("aria-busy", "false");
  await expect(screen(page)).toContainText("1 row does not fit");
});

test("a preview without warnings says why", async ({ workspace: page, backend }) => {
  const real = await start(page, backend, PEOPLE, { reason: "This role cannot create temporary tables." });
  test.skip(real, "The user of these tests has every right.");
  await give(page, "people.csv", "id,name\n1,Ann\n");
  await expect(screen(page)).toContainText("Values were not checked yet: This role cannot create temporary tables.");
  await expect(reviewButton(page)).toBeEnabled();
});

test("the table is opened with its new rows", async ({ workspace: page, backend }) => {
  const real = await start(page, backend, `${PEOPLE}; insert into people values (1, 'old', 1)`, { outcome: { read: 1, updated: 1 } });
  test.skip(!real, "Only a real import changes the rows.");
  await give(page, "people.csv", "id,name\n1,new\n");
  await radio(page, UPDATE).check();
  await review(page);
  await importButton(page).click();
  await button(page, "Open table").click();
  await expect(cell(page, "new")).toBeVisible();
});

test("the screen fits a narrow window, with the button for the next step on top", async ({ workspace: page, backend }) => {
  await start(page, backend, PEOPLE, {
    warnings: [{ row: 1, column: "price", kind: "changed", message: "Will be rounded to 12.35." }],
  });
  await page.setViewportSize({ width: 420, height: 800 });
  // Until the page knows that the window is narrow.
  await expect(page.getByRole("separator", { name: "Tree width" })).toHaveCount(0);
  await give(page, "people.csv", "id,name,price\n1,Ann,12.345\n");
  await expect(rows(page)).toContainText("Will be rounded to 12.35.");
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(420);
  const top = async (name: string) => (await screen(page).getByRole(name === "File" ? "group" : "button", { name, exact: true }).boundingBox())!.y;
  expect(await top("Review import")).toBeLessThan(await top("File"));
});
