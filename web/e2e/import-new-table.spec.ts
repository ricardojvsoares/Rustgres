import type { Page } from "@playwright/test";
import { expect, test, type Backend } from "./fixtures";
import { button, cell, menuItem, treeItem } from "./helpers";
import { edit, ended, field, forget, gate, give, importButton, moveElsewhere, openImports, reviewButton, rows, screen, target } from "./importing";

const UNKNOWN = "The rows may have been saved or not";
const PEOPLE = "id,name,born\n1,Ann,1990-01-31\n2,Zoë,\n";

const tableName = (page: Page) => field(page, "Name of the new table");
const nameOf = (page: Page, column: string) => page.getByLabel(`Name for ${column}`, { exact: true });
const typeOf = (page: Page, column: string) => page.getByLabel(`Type for ${column}`, { exact: true });
const sql = (page: Page) => page.getByRole("region", { name: "SQL to run" });
const row = (page: Page, number: number) => rows(page).getByRole("row").filter({ has: page.getByRole("rowheader", { name: String(number), exact: true }) });
const settled = (page: Page) => expect(page.getByRole("region", { name: "Preview" })).toHaveAttribute("aria-busy", "false");

/** Opens the import screen from the menu of a schema. */
async function open(page: Page, schema = "public") {
  await button(page, "Refresh all schemas").click();
  await treeItem(page, schema).click({ button: "right" });
  await menuItem(page, "Import a file…").click();
  await expect(screen(page)).toBeVisible();
}

/** Opens it for a new table. */
async function start(page: Page, name = "people.csv", content = PEOPLE) {
  await open(page);
  await field(page, "Table").selectOption("New table…");
  await give(page, name, content);
  await settled(page);
}

async function run(page: Page) {
  await reviewButton(page).click();
  await importButton(page).click();
}

const columns = (backend: Backend, table: string) =>
  backend.sql(`select attname, format_type(atttypid, atttypmod) from pg_attribute where attrelid = '${table}'::regclass and attnum > 0 order by attnum`);

/** More rows than a preview shows, and then one that is unlike them. */
const late = (names: string, usual: string, last: string) => [names, ...Array.from({ length: 150 }, () => usual), last].join("\n");

test("a new table is created from the file", async ({ workspace: page, backend }) => {
  await start(page);
  await expect(page.getByRole("tab", { name: "Import into a new table" })).toBeVisible();
  await expect(tableName(page)).toHaveValue("people");
  await expect(screen(page).getByRole("radiogroup")).toHaveCount(0);
  await expect(field(page, "Skip invalid rows, and list them at the end")).toBeVisible();
  await expect(typeOf(page, "id")).toHaveValue("bigint");
  await expect(typeOf(page, "born")).toHaveValue("date");
  await expect(screen(page)).toContainText("Types are suggested from the first 2 rows.");
  await reviewButton(page).click();
  await expect(sql(page)).toContainText('CREATE TABLE "public"."people"');
  await expect(sql(page)).toContainText("INSERT INTO");
  await expect(screen(page)).toContainText("goes into the new table public.people.");
  expect(await backend.sql("select to_regclass('people')")).toEqual([[null]]);
  await importButton(page).click();
  // Nothing more is asked.
  await expect(ended(page, "public.people was created")).toBeFocused();
  await expect(screen(page)).toContainText("2 rows added");
  await expect(treeItem(page, "people")).toBeVisible();
  expect(await columns(backend, "people")).toEqual([["id", "bigint"], ["name", "text"], ["born", "date"]]);
  await button(page, "Open table").click();
  await expect(cell(page, "Zoë")).toBeVisible();
});

test("the name comes from the file until one is typed", async ({ workspace: page, backend }) => {
  await backend.sql("create table a(id int)");
  await open(page);
  await field(page, "Table").selectOption("New table…");
  await expect(tableName(page)).toBeFocused();
  await expect(tableName(page)).toHaveValue("");
  await expect(screen(page)).toContainText("Choose a file first.");
  await give(page, "My Orders-2024.csv", PEOPLE);
  await expect(tableName(page)).toHaveValue("my_orders_2024");
  // It is selected, so typing replaces it.
  expect(await tableName(page).evaluate((input: HTMLInputElement) => [input.selectionStart, input.selectionEnd])).toEqual([0, 14]);
  await give(page, "other.csv", PEOPLE);
  await expect(tableName(page)).toHaveValue("other");
  await field(page, "Table").selectOption("a");
  await expect(tableName(page)).toHaveCount(0);
  await field(page, "Table").selectOption("New table…");
  await expect(tableName(page)).toBeFocused();
  await page.keyboard.type("Mine");
  await expect(tableName(page)).toHaveValue("Mine");
  await give(page, "third.csv", PEOPLE);
  await settled(page);
  await expect(tableName(page)).toHaveValue("Mine");
  // Nor does another table or schema take it away, and an empty name is not filled again.
  await field(page, "Table").selectOption("a");
  await field(page, "Table").selectOption("New table…");
  await expect(tableName(page)).toHaveValue("Mine");
  await tableName(page).fill("");
  await expect(screen(page)).toContainText("The new table needs a name.");
  await expect(reviewButton(page)).toBeDisabled();
  await give(page, "fourth.csv", PEOPLE);
  await settled(page);
  await expect(tableName(page)).toHaveValue("");
});

test("the list starts at no table, also when there is none", async ({ workspace: page, backend }) => {
  await backend.sql("create schema sales");
  await open(page, "sales");
  await expect(field(page, "Table").locator("option")).toHaveText(["Choose a table", "New table…"]);
  await expect(field(page, "Table")).toHaveValue("");
  await expect(tableName(page)).toHaveCount(0);
  await give(page, "people.csv", PEOPLE);
  await expect(screen(page)).toContainText("Choose a table first.");
  await expect(reviewButton(page)).toBeDisabled();
  await field(page, "Table").selectOption("New table…");
  await nameOf(page, "id").fill("nr");
  // Another schema is another place for the same table.
  await field(page, "Schema").selectOption("public");
  await expect(tableName(page)).toHaveValue("people");
  await expect(nameOf(page, "id")).toHaveValue("nr");
  await field(page, "Schema").selectOption("sales");
  await run(page);
  await expect(ended(page, "sales.people was created")).toBeVisible();
  expect(await columns(backend, "sales.people")).toEqual([["nr", "bigint"], ["name", "text"], ["born", "date"]]);
});

test("names and types are chosen in the preview", async ({ workspace: page, backend }) => {
  await start(page, "a.csv", 'First Name,zip,extra\nAnn,01234,1\nBob,99999,2\n');
  await expect(nameOf(page, "First Name")).toHaveValue("First Name");
  await expect(typeOf(page, "zip")).toHaveValue("text");
  await expect(typeOf(page, "zip").locator("option")).toHaveText(
    ["Leave out", "boolean", "bigint", "numeric", "date", "timestamp", "timestamptz", "uuid", "jsonb", "text"]);
  await nameOf(page, "First Name").fill("first_name");
  await typeOf(page, "First Name").focus();
  await page.keyboard.press("Tab");
  await expect(nameOf(page, "zip")).toBeFocused();
  await typeOf(page, "extra").selectOption("Leave out");
  await expect(nameOf(page, "extra")).toBeDisabled();
  await expect(screen(page)).toContainText("Not imported from the file: extra");
  await run(page);
  await expect(ended(page, "public.a was created")).toBeVisible();
  expect(await columns(backend, "a")).toEqual([["first_name", "text"], ["zip", "text"]]);
  expect(await backend.sql("select * from a order by zip")).toEqual([["Ann", "01234"], ["Bob", "99999"]]);
});

test("without any column there is nothing to create", async ({ workspace: page }) => {
  await start(page, "a.csv", "id\n1\n");
  await typeOf(page, "id").selectOption("Leave out");
  await expect(screen(page)).toContainText("Choose at least one column.");
  await expect(reviewButton(page)).toBeDisabled();
  await typeOf(page, "id").selectOption("text");
  await expect(reviewButton(page)).toBeEnabled();
});

test("a mark is always about the type that is shown", async ({ workspace: page }) => {
  await start(page, "a.csv", "id,name\n1,Ann\n2,Zoë\n");
  await typeOf(page, "name").selectOption("bigint");
  await expect(screen(page)).toContainText("2 rows do not fit, which would stop the import");
  await expect(row(page, 1).locator(".invalid")).toHaveCount(1);
  // The answer about the next type is on its way.
  const { open: go, opened } = gate();
  await page.route("**/imports/preview", async (route) => {
    await opened;
    await route.continue();
  });
  await typeOf(page, "name").selectOption("date");
  await expect(row(page, 1).locator(".invalid")).toHaveCount(0);
  go();
  await expect(row(page, 1).locator(".invalid")).toContainText("Dates must be written like 2024-01-31");
  await typeOf(page, "name").selectOption("text");
  await settled(page);
  await expect(row(page, 1).locator(".invalid")).toHaveCount(0);
  // Another name changes nothing about the values.
  await typeOf(page, "name").selectOption("bigint");
  await expect(row(page, 1).locator(".invalid")).toHaveCount(1);
  await nameOf(page, "name").fill("other");
  await settled(page);
  await expect(row(page, 1).locator(".invalid")).toHaveCount(1);
});

test("what was chosen stays when the file is read in another way", async ({ workspace: page }) => {
  await start(page, "a.csv", "id;name;n\n1;Ann;1\n");
  await typeOf(page, "id").selectOption("numeric");
  await nameOf(page, "name").fill("who");
  await field(page, "Text that means NULL").fill("-");
  await settled(page);
  await expect(typeOf(page, "id")).toHaveValue("numeric");
  await expect(nameOf(page, "name")).toHaveValue("who");
  await give(page, "b.csv", "id;name;n\nx;Bob;y\n");
  await settled(page);
  await expect(typeOf(page, "id")).toHaveValue("numeric");
  await expect(nameOf(page, "name")).toHaveValue("who");
  // Nobody chose this one, so it is as the file suggests it.
  await expect(typeOf(page, "n")).toHaveValue("text");
});

test("why the table cannot be created is said, and the values are checked anyway", async ({ workspace: page, backend }) => {
  await backend.sql("create table people(id int); create schema sales");
  await start(page, "people.csv", "id,name\n1,Ann\n");
  const reason = "The schema public has a table with the name people already.";
  await expect(screen(page)).toContainText(reason);
  await expect(screen(page)).not.toContainText("not checked");
  await typeOf(page, "name").selectOption("bigint");
  await expect(screen(page)).toContainText("1 row does not fit");
  await expect(screen(page)).toContainText(reason);
  // It is said once, also when the review is asked for all the same.
  await reviewButton(page).click();
  await expect(screen(page).getByRole("alert")).toContainText(reason);
  await expect(screen(page).getByText(reason)).toHaveCount(1);
  await tableName(page).fill("persons");
  await expect(screen(page).getByText(reason)).toHaveCount(0);
  await nameOf(page, "name").fill("ctid");
  await expect(screen(page)).toContainText("Every table of Postgres has a hidden column ctid already.");
  await nameOf(page, "name").fill("id");
  await expect(screen(page)).toContainText("The column id of the table was chosen twice.");
  await nameOf(page, "name").fill("");
  await expect(screen(page)).toContainText('The column for "name" needs a name.');
  await nameOf(page, "name").fill("name");
  await typeOf(page, "name").selectOption("text");
  await tableName(page).fill("people");
  await expect(screen(page).getByText(reason)).toHaveCount(1);
  // It is not said of the next name while that one is asked about.
  const { open: go, opened } = gate();
  await page.route("**/imports/preview", async (route) => {
    await opened;
    await route.continue();
  });
  await tableName(page).fill("persons");
  await expect(screen(page).getByText(reason)).toHaveCount(0);
  go();
  await settled(page);
  await tableName(page).fill("people");
  await expect(screen(page).getByText(reason)).toHaveCount(1);
  await field(page, "Schema").selectOption("sales");
  await settled(page);
  await expect(screen(page).getByText("already")).toHaveCount(0);
  await run(page);
  await expect(ended(page, "sales.people was created")).toBeVisible();
});

test("a new table with very many columns stays usable", async ({ workspace: page, backend }) => {
  test.setTimeout(90_000);
  const names = Array.from({ length: 1600 }, (_, i) => `c${i}`);
  // A row of this many numbers is longer than Postgres allows.
  const values = (last: string) => names.map((_, i) => (i === 1500 ? last : "a")).join();
  await start(page, "wide.csv", late(names.join(), values("1"), values("x")));
  expect(await rows(page).locator("td").count()).toBeLessThan(3000);
  await typeOf(page, "c3").focus();
  for (let i = 0; i < 40; i++) await page.keyboard.press("Tab");
  await expect(typeOf(page, "c23")).toBeFocused();
  await nameOf(page, "c23").fill("another");
  await expect(nameOf(page, "c23")).toHaveValue("another");
  await run(page);
  await expect(ended(page, "Nothing was imported")).toBeVisible();
  await button(page, "Back to the choices").click();
  // It is far to the right.
  await expect(typeOf(page, "c1500")).toBeFocused();
  await expect(typeOf(page, "c1500")).toBeInViewport();
  await typeOf(page, "c1500").selectOption("text");
  await run(page);
  await expect(ended(page, "public.wide was created")).toBeVisible();
  expect(await backend.sql("select count(another), count(c1599), max(c1500) from wide")).toEqual([["151", "151", "x"]]);
});

test("later values that do not fit lead back to their type", async ({ workspace: page, backend }) => {
  await start(page, "a.csv", `${late("id,amount,code", "1,5,7", "2,n/a,7")}\n3,5,007\n`);
  await expect(screen(page)).toContainText("Types are suggested from the first 100 rows.");
  await tableName(page).fill("sums");
  await nameOf(page, "amount").fill("total");
  await run(page);
  await expect(ended(page, "Nothing was imported")).toBeVisible();
  await expect(screen(page)).toContainText("Whole numbers must be written like 1234 here, without zeros or a plus sign at the start, or import the column as text.");
  await expect(screen(page)).toContainText("Go back to choose another type for amount, code, or to skip invalid rows.");
  expect(await backend.sql("select to_regclass('sums')")).toEqual([[null]]);
  await button(page, "Back to the choices").click();
  await expect(typeOf(page, "amount")).toBeFocused();
  await expect(tableName(page)).toHaveValue("sums");
  await expect(nameOf(page, "amount")).toHaveValue("total");
  const note = screen(page).getByText("The last import stopped at values that do not fit");
  await expect(note.getByRole("button")).toHaveText(["amount", "code"]);
  await typeOf(page, "amount").selectOption("text");
  await expect(note.getByRole("button")).toHaveText(["code"]);
  // It is about the import that stopped, not about a review.
  await reviewButton(page).click();
  await button(page, "Back to the choices").click();
  await expect(reviewButton(page)).toBeFocused();
  await note.getByRole("button", { name: "code" }).click();
  await expect(typeOf(page, "code")).toBeFocused();
  await typeOf(page, "code").selectOption("text");
  await expect(note).toHaveCount(0);
  await run(page);
  await expect(ended(page, "public.sums was created")).toBeVisible();
  expect(await columns(backend, "sums")).toEqual([["id", "bigint"], ["total", "text"], ["code", "text"]]);
  expect(await backend.sql("select total, code from sums where id > 1 order by id")).toEqual([["n/a", "7"], ["5", "007"]]);
});

test("another file is added to the table that exists now", async ({ workspace: page, backend }) => {
  await start(page, "first.csv");
  await tableName(page).fill("people");
  await typeOf(page, "born").selectOption("text");
  await run(page);
  await expect(ended(page, "public.people was created")).toBeVisible();
  await button(page, "Import another file").click();
  await expect(page.getByRole("tab", { name: "Import into people" })).toBeVisible();
  await expect(field(page, "Table").locator("option:checked")).toHaveText("people");
  await expect(screen(page).getByRole("radio", { name: "Keep them, and add the rows of the file" })).toBeChecked();
  await give(page, "more.csv", "id,name\n3,Eve\n");
  await expect(target(page, "id")).toHaveValue("id");
  await reviewButton(page).click();
  await expect(sql(page)).not.toContainText("CREATE");
  await expect(screen(page)).toContainText("goes into public.people.");
  await importButton(page).click();
  await expect(ended(page, "public.people has the rows of the file")).toBeVisible();
  expect(await backend.sql("select count(*) from people")).toEqual([["3"]]);
  // The next new table starts afresh. The menu of the table that was created finds this screen.
  await treeItem(page, "people").click({ button: "right" });
  await menuItem(page, "Import a file…").click();
  await expect(page.getByRole("tab", { name: "Import into people" })).toHaveCount(1);
  await button(page, "Import another file").click();
  await field(page, "Table").selectOption("New table…");
  await give(page, "third.csv", PEOPLE);
  await expect(tableName(page)).toHaveValue("third");
  await expect(typeOf(page, "born")).toHaveValue("date");
});

test("a file without valid rows creates the table, and says so", async ({ workspace: page, backend }) => {
  await start(page, "a.csv", "id,name\n1,Ann\n");
  await typeOf(page, "name").selectOption("date");
  await field(page, "Skip invalid rows, and list them at the end").check();
  await run(page);
  await expect(ended(page, "public.a was created")).toBeVisible();
  await expect(screen(page)).toContainText("0 rows added");
  await expect(screen(page)).toContainText("1 invalid row skipped");
  expect(await columns(backend, "a")).toEqual([["id", "bigint"], ["name", "date"]]);
});

test("a name that is taken meanwhile", async ({ workspace: page, backend }) => {
  await start(page);
  await reviewButton(page).click();
  await expect(importButton(page)).toBeEnabled();
  await backend.sql("create view people as select 1 as a");
  await importButton(page).click();
  await expect(ended(page, "Nothing was imported")).toBeVisible();
  await expect(screen(page)).toContainText("got the name people after this import began");
  await button(page, "Back to the choices").click();
  await expect(screen(page)).toContainText("The schema public has a view with the name people already.");
  await tableName(page).fill("persons");
  await run(page);
  await expect(ended(page, "public.persons was created")).toBeVisible();
});

test("an end that nobody knows leads to a look for the table", async ({ workspace: page }) => {
  await start(page);
  await forget(page, true);
  await run(page);
  await expect(ended(page, UNKNOWN)).toBeFocused();
  // Somebody else may have made a table with this name.
  await expect(screen(page)).toContainText(
    "Look whether the table exists and has the rows of the file. The import creates it together with its rows.");
  await expect(screen(page)).not.toContainText("Look into the table");
  await expect(button(page, "Open table")).toHaveCount(0);
  // The explorer looked by itself.
  await expect(treeItem(page, "people")).toBeVisible();
  await button(page, "Look for the table").click();
  await expect(cell(page, "Zoë")).toBeVisible();
  // Importing it again cannot double the rows.
  await page.getByRole("tab", { name: "Import into a new table" }).click();
  await button(page, "Back to the choices").click();
  await expect(screen(page)).toContainText("The schema public has a table with the name people already.");
});

test("a look for a table that is not there says so", async ({ workspace: page, backend }) => {
  await start(page);
  await forget(page, false);
  await run(page);
  await expect(ended(page, UNKNOWN)).toBeFocused();
  await button(page, "Look for the table").click();
  await expect(screen(page).getByText("There is no table public.people at the moment.")).toBeVisible();
  await expect(button(page, "Look for the table")).toBeFocused();
  await backend.sql("create table people(id text); insert into people values ('late')");
  await button(page, "Look for the table").click();
  await expect(cell(page, "late")).toBeVisible();
});

test("a look whose answer comes late does not take the user away from another tab", async ({ workspace: page }) => {
  await start(page);
  await forget(page, true);
  await run(page);
  await expect(ended(page, UNKNOWN)).toBeFocused();
  await expect(treeItem(page, "people")).toBeVisible();
  const { open: go, opened } = gate();
  await page.route("**/catalog/objects?schema=public", async (route) => {
    await opened;
    await route.continue();
  });
  // Before it asks, it reads the connection, and it does not ask when the user has left by then.
  const asked = page.waitForRequest("**/catalog/objects?schema=public");
  await button(page, "Look for the table").click();
  await asked;
  await page.getByRole("tab", { name: "query1" }).click();
  const answered = page.waitForResponse("**/catalog/objects?schema=public");
  go();
  await answered;
  await page.waitForTimeout(300);
  await expect(page.getByRole("tab", { name: "query1" })).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("tab", { name: "people", exact: true })).toHaveCount(0);
});

test("a long name that the server shortens still leads back", async ({ workspace: page }) => {
  const long = "long ".repeat(120).trim();
  await start(page, "a.csv", late(`id,${long}`, "1,5", "2,n/a"));
  await expect(screen(page)).toContainText("is longer than 63 bytes, and Postgres would cut it.");
  await nameOf(page, long).fill("short");
  await run(page);
  await button(page, "Back to the choices").click();
  await expect(typeOf(page, long)).toBeFocused();
});

test("no sentence claims that the new table exists", async ({ workspace: page, backend }) => {
  await start(page);
  const { open: go, opened } = gate();
  await page.route("**/imports/*/chunks/*", async (route) => {
    await opened;
    await route.continue().catch(() => {});
  });
  await run(page);
  await expect(screen(page)).toContainText("people.csv into the new table public.people");
  await expect(screen(page)).toContainText("The table appears with all its rows at once, at the end.");
  await page.keyboard.press("Control+k");
  await page.keyboard.type("delete connection");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog")).toContainText("It also stops the import into the new table people.");
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Close Import into a new table" }).click();
  const question = page.getByRole("dialog", { name: "Stop the import into the new table people?" });
  await expect(question).toContainText("and the table is not created");
  await page.keyboard.press("Escape");
  await screen(page).getByRole("button", { name: /^Cancel/ }).click();
  await expect(ended(page, "The import was cancelled")).toBeVisible();
  await expect(screen(page)).toContainText("The table public.people was not created.");
  go();
  await expect.poll(() => openImports(backend)).toBe(0);
  expect(await backend.sql("select to_regclass('people')")).toEqual([[null]]);
});

test("while Postgres writes, the wait is for the name", async ({ workspace: page, backend }) => {
  await start(page);
  await reviewButton(page).click();
  await expect(importButton(page)).toBeEnabled();
  const connectionId = await backend.connect({ name: "other" });
  const script = "begin; create table people(id int); select pg_sleep(60)";
  void backend.api.post("/api/tabs/other/run", { data: { connectionId, script } }).catch(() => {});
  await expect.poll(() => backend.sql("select count(*) from pg_stat_activity where datname = current_database() and wait_event = 'PgSleep'")).toEqual([["1"]]);
  await importButton(page).click();
  await expect(screen(page)).toContainText("Postgres waits when somebody else is creating something with the same name.");
  await backend.api.post("/api/tabs/other/cancel");
  await expect(ended(page, "public.people was created")).toBeVisible();
});

test("a tab closed too late says that the table was created", async ({ workspace: page, backend }) => {
  await start(page);
  let asked = 0;
  const { open: go, opened } = gate();
  await page.route("**/imports/*/finish", async (route) => {
    if (asked++) return route.continue();
    const response = await route.fetch();
    await opened;
    await route.fulfill({ response }).catch(() => {});
  });
  await run(page);
  await expect.poll(() => backend.sql("select to_regclass('people')")).toEqual([["people"]]);
  await page.getByRole("button", { name: "Close Import into a new table" }).click();
  await page.getByRole("button", { name: "Stop the import" }).click();
  await expect(page.getByText(/^It was too late to stop the import into .*people\. Its rows were saved\.$/)).toBeVisible();
  // The explorer is of use to those who did not want this.
  await expect(treeItem(page, "people")).toBeVisible();
  go();
});

test("a tab closed without an answer says that nobody knows of the table", async ({ workspace: page }) => {
  await start(page);
  await page.route("**/imports/*/finish", (route) => route.abort());
  await page.route(/\/api\/imports\/[^/]+$/, (route) =>
    route.fulfill({ status: 401, json: { error: { code: "login_required", message: "Log in first." } } }));
  await run(page);
  await page.getByRole("button", { name: "Close Import into a new table" }).click();
  await page.getByRole("button", { name: "Stop the import" }).click();
  await expect(page.getByText("Nobody can tell whether the new table people was created. Look before you import the file again.")).toBeVisible();
});

test("another database behind the connection keeps the draft, and is not where to look", async ({ workspace: page, backend }) => {
  await start(page);
  await tableName(page).fill("persons");
  await typeOf(page, "id").selectOption("text");
  await reviewButton(page).click();
  await expect(importButton(page)).toBeEnabled();
  await edit(page, () => page.getByLabel("Database").fill("postgres"));
  await expect(screen(page).getByRole("alert")).toContainText("the import has to be reviewed again");
  await expect(tableName(page)).toHaveValue("persons");
  await expect(typeOf(page, "id")).toHaveValue("text");
  await edit(page, () => page.getByLabel("Database").fill(backend.database));
  await settled(page);
  await forget(page, true);
  await run(page);
  await expect(ended(page, UNKNOWN)).toBeVisible();
  await edit(page, () => page.getByLabel("Database").fill("postgres"));
  await button(page, "Look for the table").click();
  await expect(page.getByText("The connection goes to another database now")).toBeVisible();
  await expect(screen(page)).not.toContainText("There is no table");
});

test("in a narrow window the way back shows the whole type", async ({ workspace: page }) => {
  await start(page, "a.csv", late("id,name,country,amount,more", "1,Ann,PT,5,x", "2,Ann,PT,n/a,x"));
  await page.setViewportSize({ width: 420, height: 800 });
  await run(page);
  await button(page, "Back to the choices").click();
  await expect(typeOf(page, "amount")).toBeFocused();
  await expect(typeOf(page, "amount")).toBeInViewport({ ratio: 1 });
});

for (const [what, table] of [["a new table", "New table…"], ["a table", "people"]] as const) {
  test(`after an import into ${what}, "Open table" opens nothing of another database`, async ({ workspace: page, backend }) => {
    if (table === "people") await backend.sql("create table people(id bigint, name text, born date)");
    await open(page);
    await field(page, "Table").selectOption(table);
    await give(page, "people.csv", PEOPLE);
    await run(page);
    await expect(button(page, "Open table")).toBeVisible();
    const opened = page.getByRole("tab", { name: "people", exact: true });
    const elsewhere = page.getByText("The connection goes to another database now, and the import went to the one before.");
    await moveElsewhere(backend, "postgres");
    await button(page, "Open table").click();
    await expect(elsewhere).toBeVisible();
    await expect(opened).toHaveCount(0);
    // This window changes it itself.
    await edit(page, () => page.getByLabel("Database").fill("template1"));
    await button(page, "Open table").click();
    await expect(elsewhere).toBeVisible();
    await expect(opened).toHaveCount(0);
    await moveElsewhere(backend, backend.database);
    await button(page, "Open table").click();
    await expect(cell(page, "Zoë")).toBeVisible();
  });
}

test("a look for the table notices that another window changed the connection", async ({ workspace: page, backend }) => {
  await start(page);
  await forget(page, true);
  await run(page);
  await expect(ended(page, UNKNOWN)).toBeVisible();
  await moveElsewhere(backend, "postgres");
  await button(page, "Look for the table").click();
  await expect(page.getByText("The connection goes to another database now, and the import went to the one before.")).toBeVisible();
  await expect(screen(page)).not.toContainText("There is no table");
  await moveElsewhere(backend, backend.database);
  await button(page, "Look for the table").click();
  await expect(cell(page, "Zoë")).toBeVisible();
});

test("a look for the table does not take a view for it", async ({ workspace: page, backend }) => {
  await start(page);
  await forget(page, false);
  await run(page);
  await expect(ended(page, UNKNOWN)).toBeVisible();
  await backend.sql("create view people as select 1 as a");
  await button(page, "Look for the table").click();
  await expect(screen(page)).toContainText("There is no table public.people at the moment.");
  await expect(page.getByRole("tab", { name: "people", exact: true })).toHaveCount(0);
});

test("a list of tables that cannot be read is not in the way of a new table, and can be tried again", async ({ workspace: page, backend }) => {
  await backend.sql("create schema sales; create table sales.orders(id int)");
  await start(page);
  let fails = true;
  await page.route("**/catalog/objects?schema=sales", (route) => (fails ? route.fulfill({ status: 502, body: "bad" }) : route.continue()));
  await field(page, "Schema").selectOption("sales");
  const problem = screen(page).getByRole("alert");
  await expect(problem).toContainText("The list of tables cannot be read.");
  await expect(tableName(page)).toHaveValue("people");
  await expect(reviewButton(page)).toBeEnabled();
  await button(page, "Read it again").click();
  await expect(problem).toContainText("The list of tables cannot be read.");
  fails = false;
  await button(page, "Read it again").press("Enter");
  await expect(problem).toHaveCount(0);
  await expect(field(page, "Table")).toBeFocused();
  await expect(field(page, "Table").locator("option")).toHaveText(["Choose a table", "New table…", "orders"]);
  await expect(tableName(page)).toHaveValue("people");
  // Nor does it matter before anything is chosen.
  fails = true;
  await field(page, "Table").selectOption("orders");
  await field(page, "Schema").selectOption("public");
  await field(page, "Schema").selectOption("sales");
  await expect(problem).toContainText("The list of tables cannot be read.");
  await expect(screen(page)).toContainText("Choose a table first.");
  await field(page, "Table").selectOption("New table…");
  await run(page);
  await expect(ended(page, "sales.people was created")).toBeVisible();
});

test("without a row of names, another file starts with fresh suggestions", async ({ workspace: page }) => {
  await start(page, "a.csv", "1,x\n2,y\n");
  const names = field(page, "The first row holds the names");
  await names.uncheck();
  await nameOf(page, "column_1").fill("customer");
  await typeOf(page, "column_1").selectOption("text");
  await typeOf(page, "column_2").selectOption("Leave out");
  // The same file, corrected.
  await give(page, "a.csv", "1,x\n3,z\n");
  await settled(page);
  await expect(nameOf(page, "column_1")).toHaveValue("customer");
  await expect(typeOf(page, "column_1")).toHaveValue("text");
  await expect(typeOf(page, "column_2")).toHaveValue("");
  await give(page, "b.csv", "2020-01-01,5\n");
  await settled(page);
  await expect(nameOf(page, "column_1")).toHaveValue("column_1");
  await expect(typeOf(page, "column_1")).toHaveValue("date");
  await expect(typeOf(page, "column_2")).toHaveValue("bigint");
  // Also when the files are changed while the names are read from the first row.
  await nameOf(page, "column_1").fill("day");
  await names.check();
  await give(page, "c.csv", "1,x\n");
  await names.uncheck();
  await settled(page);
  await expect(nameOf(page, "column_1")).toHaveValue("column_1");
  // Real names mean the same in every file.
  await names.check();
  await give(page, "d.csv", "id,name\n1,x\n");
  await nameOf(page, "id").fill("nr");
  await give(page, "e.csv", "name,id\nx,1\n");
  await settled(page);
  await expect(nameOf(page, "id")).toHaveValue("nr");
});

test("what stopped one file is not said of another", async ({ workspace: page }) => {
  await start(page, "a.csv", late("id,amount", "1,5", "2,n/a"));
  await run(page);
  await button(page, "Back to the choices").click();
  const note = screen(page).getByText("The last import stopped at values that do not fit");
  await expect(note).toBeVisible();
  await give(page, "b.csv", "id,amount\n1,5\n");
  await settled(page);
  await expect(typeOf(page, "amount")).toHaveValue("bigint");
  await expect(note).toHaveCount(0);
});

test("a table whose connection was deleted elsewhere is not opened, nor one that is asked for from another tab", async ({ workspace: page, backend }) => {
  const errors: Error[] = [];
  page.on("pageerror", (error) => errors.push(error));
  await start(page);
  await run(page);
  const { open: go, opened } = gate();
  await page.route("**/api/connections", async (route) => {
    await opened;
    await route.continue();
  });
  await button(page, "Open table").click();
  await page.getByRole("tab", { name: "query1" }).click();
  const answered = page.waitForResponse("**/api/connections");
  go();
  await answered;
  await page.waitForTimeout(300);
  await expect(page.getByRole("tab", { name: "query1" })).toHaveAttribute("aria-selected", "true");
  await page.getByRole("tab", { name: "Import into people" }).click();
  const [mine] = await (await backend.api.get("/api/connections")).json();
  await backend.api.delete(`/api/connections/${mine.id}`);
  await button(page, "Open table").click();
  await expect(page.getByText("The connection was deleted.")).toBeVisible();
  await expect(page.getByRole("tab", { name: "people", exact: true })).toHaveCount(0);
  expect(errors).toEqual([]);
});
