import type { Page } from "@playwright/test";
import { expect, test, type Backend } from "./fixtures";
import { button, cell, command, menuItem, treeItem } from "./helpers";
import { edit, ended, field, gate, give, importButton, openImport, openImports, reviewButton, rows, screen, target } from "./importing";

const PEOPLE = "create table people(id int primary key, name text not null, note text default 'none')";

async function start(page: Page, backend: Backend, sql = PEOPLE, table = "people") {
  await backend.sql(sql);
  await openImport(page, table);
}

const line = (page: Page, row: number) => rows(page).getByRole("row").nth(row);

test("a file is imported from the menu of a table", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await expect(reviewButton(page)).toBeDisabled();
  await expect(screen(page)).toContainText("Choose a file first.");
  await give(page, "people.csv", "id,Name,color\n1,Ann,red\n2,Zoë,\n");
  await expect(line(page, 2)).toContainText("Zoë");
  await expect(line(page, 2)).toContainText("NULL");
  await expect(target(page, "id")).toHaveValue("id");
  await expect(target(page, "Name")).toHaveValue("name");
  await expect(target(page, "color")).toHaveValue("");
  await expect(screen(page)).toContainText("Not imported from the file: color");
  await expect(screen(page)).toContainText("Left to the table's defaults: note");

  await reviewButton(page).click();
  const sql = page.getByRole("region", { name: "SQL to run" });
  await expect(sql).toContainText('INSERT INTO "public"."people" ("id", "name")');
  await expect(importButton(page)).toBeFocused();
  expect(await backend.sql("select count(*) from people")).toEqual([["0"]]);
  await importButton(page).click();
  await expect(screen(page).getByRole("heading", { name: "public.people has the rows of the file" })).toBeFocused();
  await expect(screen(page)).toContainText("2 rows added");
  expect(await backend.sql("select * from people order by id")).toEqual([["1", "Ann", "none"], ["2", "Zoë", "none"]]);
  await button(page, "Open table").click();
  await expect(cell(page, "Zoë")).toBeVisible();
});

test("the target is open from a schema and from the palette", async ({ workspace: page, backend }) => {
  await backend.sql(`${PEOPLE}; create schema sales; create table sales.orders(id int); create view sales.recent as select 1 as a`);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "sales").click({ button: "right" });
  await menuItem(page, "Import a file…").click();
  await expect(field(page, "Schema")).toHaveValue("sales");
  await expect(field(page, "Table").locator("option")).toHaveText(["Choose a table", "New table…", "orders"]);
  await give(page, "a.csv", "id\n1\n");
  await expect(line(page, 1)).toContainText("1");
  await expect(screen(page)).toContainText("Choose a table first.");
  await expect(target(page, "id")).toHaveCount(0);
  await field(page, "Table").selectOption("orders");
  await expect(target(page, "id")).toHaveValue("id");
  await expect(page.getByRole("tab", { name: "Import into orders" })).toBeVisible();

  await page.keyboard.press("Control+k");
  await page.keyboard.type("import a file");
  await page.keyboard.press("Enter");
  await expect(field(page, "Schema")).toHaveValue("public");
  await field(page, "Table").selectOption("people");
  // The menu of the same table shows this screen again.
  await treeItem(page, "people").click({ button: "right" });
  await menuItem(page, "Import a file…").click();
  await expect(page.getByRole("tab", { name: "Import into people" })).toHaveCount(1);
  // On a table, the palette starts with that table.
  await treeItem(page, "people").click();
  await page.keyboard.press("Control+k");
  await page.keyboard.type("import a file");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("tab", { name: "Import into people" })).toHaveAttribute("aria-selected", "true");
});

test("every option refreshes the preview, and a guess never replaces a choice", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "people.csv", "id;name\n1;'a;b'\n2;-\n");
  await expect(field(page, "Delimiter")).toHaveValue(";");
  await expect(line(page, 1)).toContainText("The row has 3 values instead of 2.");
  await expect(screen(page)).toContainText("1 row does not fit, which would stop the import");
  await field(page, "Quote").selectOption("'");
  await expect(line(page, 1)).toContainText("a;b");
  await field(page, "Text that means NULL").fill("-");
  await expect(line(page, 2)).toContainText("NULL");
  await field(page, "The first row holds the names").uncheck();
  await expect(line(page, 0)).toContainText("column_1");
  await button(page, "Match the columns in order").click();
  await expect(target(page, "column_2")).toHaveValue("name");
  await field(page, "The first row holds the names").check();

  await field(page, "Delimiter").selectOption("Comma");
  await expect(line(page, 0)).toContainText("id;name");
  await field(page, "Encoding").selectOption("Windows-1252, Western European");
  await field(page, "Quote").selectOption('"');
  await expect(line(page, 1)).toContainText("1;'a;b'");
  await expect(field(page, "Delimiter")).toHaveValue(",");
  // The server refuses a text for NULL that holds the delimiter.
  await field(page, "Text that means NULL").fill("");
  await field(page, "Delimiter").selectOption("Other…");
  await screen(page).getByLabel("Other delimiter").fill("-");
  await expect(line(page, 1)).toContainText("1;'a;b'");
  await expect(rows(page).getByRole("row").nth(2).getByRole("cell")).toHaveCount(1);

  // The same file with corrections is read in the same way, and another kind of file is not.
  await give(page, "more.csv", "id-name\n7-x\n");
  await expect(target(page, "name")).toHaveValue("name");
  await give(page, "people.jsonl", '{"id": 8, "name": "é"}\n');
  await expect(line(page, 1)).toContainText("é");
  await expect(field(page, "Format")).toHaveValue("jsonl");
  await expect(field(page, "Delimiter")).toHaveCount(0);
});

test("a quote can follow a backslash", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "people.csv", 'id,name\n1,"a\\"b"\n');
  await expect(screen(page)).toContainText("cannot be read further than line 2");
  await expect(reviewButton(page)).toBeDisabled();
  await field(page, "A quote inside quotes").selectOption("Follows a backslash \\");
  await expect(line(page, 1)).toContainText('a"b');
  await field(page, "Quote").selectOption("None");
  await expect(line(page, 1)).toContainText('"a\\"b"');
});

test("an old answer does not replace a newer one", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "people.csv", "id;name\n1;x\n");
  await expect(target(page, "id")).toHaveValue("id");
  let go = () => {};
  const wait = new Promise<void>((done) => (go = done));
  await page.route("**/imports/preview", async (route) => {
    const { delimiter } = route.request().postDataJSON().format;
    if (delimiter === "|") await wait;
    await route.fallback().catch(() => {});
  });
  await field(page, "Delimiter").selectOption("Vertical bar");
  await field(page, "Delimiter").selectOption("Tab");
  await field(page, "Delimiter").selectOption("Semicolon");
  await expect(target(page, "name")).toHaveValue("name");
  go();
  await page.waitForTimeout(300);
  await expect(target(page, "name")).toHaveValue("name");
});

test("columns are chosen with the keyboard, and what is missing is said", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "people.csv", "id,name,note\n1,x,y\n");
  await expect(target(page, "note")).toHaveValue("note");
  await target(page, "name").focus();
  await page.keyboard.press("Home");
  await expect(target(page, "name")).toHaveValue("");
  await expect(screen(page)).toContainText("name needs a value and gets none, so nothing can be imported.");
  // The server says the same of the preview, and once is enough.
  await expect(page.getByRole("region", { name: "Preview" })).toHaveAttribute("aria-busy", "false");
  await expect(screen(page)).not.toContainText("Values were not checked");
  await expect(screen(page).getByText("name needs a value.", { exact: true })).toBeVisible();
  await expect(reviewButton(page)).toBeDisabled();
  await page.keyboard.press("Tab");
  await expect(target(page, "note")).toBeFocused();
  await page.keyboard.type("name");
  await expect(target(page, "note")).toHaveValue("name");
  await expect(screen(page)).not.toContainText("gets none");
  // Taking a column from another one leaves that one out.
  await target(page, "id").selectOption("name");
  await expect(target(page, "note")).toHaveValue("");
  await target(page, "id").selectOption("id");
  await target(page, "id").selectOption("");
  await expect(screen(page)).toContainText("Choose where at least one column goes.");
  await expect(reviewButton(page)).toBeDisabled();
});

test("the choices still work after another tab was shown", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "people.csv", "id,name\n1,x\n");
  await expect(target(page, "name")).toHaveValue("name");
  await page.getByRole("tab", { name: "query1" }).click();
  await expect(screen(page)).toHaveCount(0);
  await page.getByRole("tab", { name: "Import into people" }).click();
  await expect(target(page, "name")).toHaveValue("name");
  await target(page, "name").selectOption("");
  await expect(screen(page)).toContainText("name needs a value and gets none");
  await give(page, "people.csv", "note,color\ny,red\n");
  await expect(target(page, "note")).toHaveValue("note");
  await expect(screen(page)).toContainText("Not imported from the file: color");
});

test("a whole import works with the keyboard alone", async ({ workspace: page, backend }) => {
  await backend.sql(PEOPLE);
  await page.keyboard.press("Control+k");
  await page.keyboard.type("import a file");
  await page.keyboard.press("Enter");
  await give(page, "people.csv", "id,name\n1,x\n");
  const reach = async (name: string) => {
    for (let i = 0; i < 40; i++) {
      await page.keyboard.press("Tab");
      const focused = page.locator(":focus");
      const label = await focused.evaluate((element) => element.getAttribute("aria-label") ?? (element as HTMLInputElement).labels?.[0]?.textContent ?? element.textContent);
      if (label?.trim().startsWith(name)) return;
    }
    throw new Error(`${name} cannot be reached`);
  };
  await screen(page).locator("header").evaluate((element) => (element.tabIndex = -1, element.focus()));
  await reach("Table");
  await page.keyboard.type("people");
  await expect(reviewButton(page)).toBeEnabled();
  await page.keyboard.press("Shift+Tab");
  await screen(page).locator("header").evaluate((element) => element.focus());
  await reach("Review import");
  await page.keyboard.press("Enter");
  await expect(importButton(page)).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(screen(page)).toContainText("1 row added");
});

test("a change after the review needs a new one", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "people.csv", "id,name,note\n1,x,y\n");
  await reviewButton(page).click();
  await expect(importButton(page)).toBeEnabled();
  expect(await openImports(backend)).toBe(1);
  await button(page, "Back to the choices").click();
  await expect.poll(() => openImports(backend)).toBe(0);
  await expect(reviewButton(page)).toBeFocused();
  await expect(importButton(page)).toHaveCount(0);
  await target(page, "note").selectOption("");
  await reviewButton(page).click();
  await expect(page.getByRole("region", { name: "SQL to run" })).toContainText('"people" ("id", "name")');
  // Closing the tab undoes it as well, without a question.
  await page.getByRole("button", { name: "Close Import into people" }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect.poll(() => openImports(backend)).toBe(0);
});

test("a review whose answer comes too late leaves nothing open", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "people.csv", "id,name\n1,x\n");
  let go = () => {};
  const wait = new Promise<void>((done) => (go = done));
  await page.route("**/imports", async (route) => {
    const response = await route.fetch();
    await wait;
    await route.fulfill({ response });
  });
  await reviewButton(page).click();
  await expect.poll(() => openImports(backend)).toBe(1);
  await button(page, "Back to the choices").click();
  go();
  await expect.poll(() => openImports(backend)).toBe(0);
  await expect(reviewButton(page)).toBeVisible();
});

test("a changed connection needs a new review", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "people.csv", "id,name\n1,x\n");
  await reviewButton(page).click();
  await expect(importButton(page)).toBeEnabled();
  await page.keyboard.press("Control+k");
  await page.keyboard.type("edit connection");
  await page.keyboard.press("Enter");
  await page.getByLabel("Read-only").check();
  await page.getByRole("button", { name: /^Save/ }).click();
  await expect(screen(page).getByText("The connection was changed")).toBeVisible();
  await expect(screen(page).getByText("This connection is read-only.")).toBeVisible();
  await expect(reviewButton(page)).toBeDisabled();
  await expect.poll(() => openImports(backend)).toBe(0);
});

test("what cannot be a target says why", async ({ workspace: page, backend }) => {
  await backend.sql(`${PEOPLE}; create view everyone as select * from people`);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "Views").click();
  await treeItem(page, "everyone").click({ button: "right" });
  await expect(menuItem(page, "Import a file…")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await treeItem(page, "everyone").click();
  await page.keyboard.press("Control+k");
  await page.keyboard.type("import a file");
  await page.keyboard.press("Enter");
  await expect(screen(page).getByRole("alert")).toContainText("Rows cannot be imported into a view.");
  await give(page, "people.csv", "id\n1\n");
  await expect(line(page, 1)).toContainText("1");
  await expect(reviewButton(page)).toBeDisabled();
});

test("an empty file, a wrong byte and another encoding", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "people.csv", "");
  await expect(screen(page).getByRole("alert")).toContainText("The file is empty, so there is nothing to import.");
  await give(page, "people.csv", "id,name\n");
  await expect(screen(page)).toContainText("The file has no rows, only names.");
  await give(page, "people.csv", Buffer.from("id,name\n1,Zo\xeb\n", "latin1"));
  await expect(screen(page).getByRole("alert")).toContainText("Line 2, byte 13: this is not UTF-8 text.");
  await expect(reviewButton(page)).toBeDisabled();
  await button(page, "Read it as Windows-1252, Western European").click();
  await expect(line(page, 1)).toContainText("Zoë");
  // A choice is not guessed again, though UTF-8 would fit the next file.
  await give(page, "people.csv", "id,name\n1,Zoë\n");
  await expect(line(page, 1)).toContainText("ZoÃ«");
  await field(page, "Encoding").selectOption("UTF-8");
  await expect(line(page, 1)).toContainText("Zoë");
});

test("UTF-16 is recognised and arrives as it is", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "people.csv", Buffer.from("\ufeffid\tname\r\n1\t日本😀\r\n", "utf16le"));
  await expect(field(page, "Encoding")).toHaveValue("utf-16le");
  await expect(field(page, "Delimiter")).toHaveValue("\t");
  await reviewButton(page).click();
  await importButton(page).click();
  await expect(screen(page)).toContainText("1 row added");
  expect(await backend.sql("select id, name from people")).toEqual([["1", "日本😀"]]);
});

test("a file with very many columns stays usable", async ({ workspace: page, backend }) => {
  const names = Array.from({ length: 1000 }, (_, i) => `c${i}`);
  await start(page, backend, `create table wide(${names.map((name) => `${name} int`).join(", ")})`, "wide");
  await give(page, "wide.csv", [names, ...Array.from({ length: 120 }, () => names.map((_, i) => i))].map((row) => row.join()).join("\n"));
  await expect(target(page, "c0")).toHaveValue("c0");
  // Far fewer cells than the hundred thousand of the file.
  expect(await rows(page).locator("td").count()).toBeLessThan(3000);
  await target(page, "c3").focus();
  for (let i = 0; i < 20; i++) await page.keyboard.press("Tab");
  await expect(target(page, "c23")).toBeFocused();
  await reviewButton(page).click();
  await importButton(page).click();
  await expect(screen(page)).toContainText("120 rows added");
  expect(await backend.sql("select sum(c999), count(*) from wide")).toEqual([["119880", "120"]]);
});

test("a table of the old schema cannot be chosen for the new one", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; create table pets(id int); create schema sales; create table sales.people(id int, name text)`);
  await give(page, "people.csv", "id,name\n1,x\n");
  const { open, opened } = gate();
  await page.route("**/catalog/objects?schema=sales", async (route) => {
    await opened;
    await route.continue();
  });
  await field(page, "Schema").selectOption("sales");
  const options = field(page, "Table").locator("option");
  await expect(options).toHaveText(["Reading…", "New table…"]);
  // The list of the first schema is asked for later, but arrives first. Then the second one is chosen again.
  await field(page, "Schema").selectOption("public");
  await expect(options).toHaveText(["Choose a table", "New table…", "people", "pets"]);
  open();
  await page.waitForTimeout(300);
  await expect(options).toHaveText(["Choose a table", "New table…", "people", "pets"]);
  await field(page, "Schema").selectOption("sales");
  await expect(options).toHaveText(["Choose a table", "New table…", "people"]);
  await expect(reviewButton(page)).toBeDisabled();
  await field(page, "Table").selectOption("people");
  await reviewButton(page).click();
  await expect(page.getByRole("region", { name: "SQL to run" })).toContainText('INSERT INTO "sales"."people"');
});

test("a late answer about the old connection changes nothing", async ({ workspace: page, backend }) => {
  await backend.sql("create table people(old text); create table gone(id int)");
  await button(page, "Refresh all schemas").click();
  await expect(treeItem(page, "gone")).toBeVisible();
  // The first answer to each question is given, but arrives only at the end.
  const { open, opened } = gate();
  let given = 0;
  for (const url of ["**/imports/target?*", "**/catalog/objects?schema=public"]) {
    let asked = 0;
    await page.route(url, async (route) => {
      if (asked++) return route.continue();
      const response = await route.fetch();
      given++;
      await opened;
      await route.fulfill({ response });
    });
  }
  await treeItem(page, "people").click({ button: "right" });
  await menuItem(page, "Import a file…").click();
  await expect.poll(() => given).toBe(2);
  await give(page, "people.csv", "fresh,old\n1,2\n");
  await backend.sql("alter table people rename old to fresh; drop table gone");
  await edit(page, () => page.getByLabel("Read-only").check());
  await edit(page, () => page.getByLabel("Read-only").uncheck());
  await expect(target(page, "fresh")).toHaveValue("fresh");
  const tables = field(page, "Table").locator("option");
  await expect(tables).toHaveText(["Choose a table", "New table…", "people"]);
  open();
  await page.waitForTimeout(500);
  await expect(target(page, "fresh")).toHaveValue("fresh");
  await expect(target(page, "old")).toHaveValue("");
  await expect(tables).toHaveText(["Choose a table", "New table…", "people"]);
});

test("another database behind the connection has its own tables", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "people.csv", "id,name\n1,x\n");
  await expect(target(page, "id")).toHaveValue("id");
  await edit(page, () => page.getByLabel("Database").fill("postgres"));
  await expect(field(page, "Table").locator("option")).toHaveText(["Choose a table", "New table…"]);
  await expect(screen(page)).toContainText("Choose a table first.");
  await expect(target(page, "id")).toHaveCount(0);
});

test("a byte order mark counts more than a choice for another file", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "a.csv", Buffer.from("id,name\n1,Zo\xeb\n", "latin1"));
  await button(page, "Read it as Windows-1252, Western European").click();
  await expect(line(page, 1)).toContainText("Zoë");
  await give(page, "b.csv", "\ufeffid,name\n1,Zoë é\n");
  await expect(line(page, 1)).toContainText("Zoë é");
  await expect(target(page, "id")).toHaveValue("id");
  await expect(field(page, "Encoding")).toHaveValue("utf-8");
  // For this file the choice of the user counts.
  await field(page, "Encoding").selectOption("Windows-1252, Western European");
  await expect(line(page, 1)).toContainText("ZoÃ«");
  // Also when the mark is wrong, and the file could not even be opened as it says.
  await give(page, "c.csv", Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from("id,name\n1,Zo\xeb\n", "latin1")]));
  await button(page, "Read it as Windows-1252, Western European").click();
  await expect(line(page, 1)).toContainText("Zoë");
  await expect(target(page, "id")).toHaveValue("id");
});

test("columns without names are matched anew in the next file", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "a.csv", "1,Ann\n");
  await field(page, "The first row holds the names").uncheck();
  await button(page, "Match the columns in order").click();
  await expect(target(page, "column_2")).toHaveValue("name");
  await target(page, "column_1").selectOption("note");
  // The same file may have been corrected.
  await give(page, "a.csv", "2,Bob\n");
  await expect(line(page, 1)).toContainText("Bob");
  await expect(target(page, "column_1")).toHaveValue("note");
  await give(page, "b.csv", "Eve,3\n");
  await expect(line(page, 1)).toContainText("Eve");
  await expect(target(page, "column_1")).toHaveValue("");
  await expect(target(page, "column_2")).toHaveValue("");
  await expect(reviewButton(page)).toBeDisabled();
  // Names mean the same in every file.
  await field(page, "The first row holds the names").check();
  await give(page, "c.csv", "id,who\n4,Kim\n");
  await target(page, "who").selectOption("name");
  await give(page, "d.csv", "id,who\n5,Lea\n");
  await expect(line(page, 1)).toContainText("Lea");
  await expect(target(page, "who")).toHaveValue("name");
});

test("columns are matched in order only once they are those of the file", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "a.csv", "1;Ann\n2;Bob\n");
  await expect(line(page, 1)).toContainText("Bob");
  const inOrder = button(page, "Match the columns in order");
  let answer = () => {};
  const hold = async () => {
    const held = new Promise<void>((done) => (answer = done));
    await page.route("**/imports/preview", async (route) => {
      await held;
      await route.continue();
    });
  };
  // The names on screen are still the values of the first row.
  await hold();
  await field(page, "The first row holds the names").uncheck();
  await expect(inOrder).toBeDisabled();
  answer();
  await expect(inOrder).toBeEnabled();
  await page.unroute("**/imports/preview");
  // And now there is still one column too few.
  await field(page, "Delimiter").selectOption("Comma");
  await expect(target(page, "column_1")).toBeVisible();
  await expect(target(page, "column_2")).toHaveCount(0);
  await expect(inOrder).toBeEnabled();
  await hold();
  await field(page, "Delimiter").selectOption("Semicolon");
  await expect(inOrder).toBeDisabled();
  answer();
  await inOrder.click();
  await expect(target(page, "column_1")).toHaveValue("id");
  await expect(target(page, "column_2")).toHaveValue("name");
});

test("a first row that is too long for the preview is not called no rows", async ({ workspace: page, backend }) => {
  test.setTimeout(60_000);
  await start(page, backend);
  await give(page, "people.csv", `id,name\n1,"${"x".repeat(9_000_000)}"\n`);
  const preview = page.getByRole("region", { name: "Preview" });
  await expect(preview).toContainText("No row ends in the first 8.4 MB of the file, so none can be shown.", { timeout: 30_000 });
  await expect(preview).not.toContainText("The file has no rows");
  await reviewButton(page).click();
  await importButton(page).click();
  await expect(screen(page)).toContainText("1 row added", { timeout: 30_000 });
  expect(await backend.sql("select length(name) from people")).toEqual([["9000000"]]);
});

test("a preview that is too long for one request reads less", async ({ workspace: page, backend }) => {
  test.setTimeout(60_000);
  await start(page, backend);
  // Each of these is written as six characters in JSON.
  await give(page, "people.csv", `id,name\n${Array.from({ length: 40 }, (_, i) => `${i},${"\u0001".repeat(300_000)}`).join("\n")}\n`);
  await expect(rows(page).getByRole("row")).toHaveCount(7, { timeout: 30_000 });
  await expect(page.getByRole("region", { name: "Preview" })).toHaveAttribute("aria-busy", "false");
  await expect(screen(page).getByRole("alert")).toHaveCount(0);
  await expect(reviewButton(page)).toBeEnabled();

  // A proxy may take less than Rustgres does.
  await page.route("**/imports/preview", (route) =>
    route.request().postDataBuffer()!.length > 1_000_000 ? route.fulfill({ status: 413, body: "too large" }) : route.fallback());
  await give(page, "people.csv", `id,name\n${"1,xxxxxxxxxx\n".repeat(5)}2,"${"x".repeat(1_500_000)}"\n`);
  await expect(rows(page).getByRole("row")).toHaveCount(6);
  await expect(reviewButton(page)).toBeEnabled();
});

test("the focus stays when the column that has it is scrolled away", async ({ workspace: page, backend }) => {
  const names = Array.from({ length: 300 }, (_, i) => `c${i}`);
  await start(page, backend, `create table wide(${names.map((name) => `${name} int`).join()})`, "wide");
  await give(page, "wide.csv", `${names.join()}\n${names.map((_, i) => i).join()}\n`);
  await target(page, "c0").focus();
  const preview = page.getByRole("region", { name: "Preview" });
  await preview.evaluate((element) => (element.scrollLeft = 20_000));
  await expect(target(page, "c0")).toHaveCount(0);
  await expect(preview).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(page.locator(":focus")).toHaveAttribute("aria-label", /^Column for c1\d\d$/);
});

test("a window that becomes narrow loses no file and no choice", async ({ workspace: page, backend }) => {
  await start(page, backend);
  const wide = page.getByRole("separator", { name: "Tree width" });
  await give(page, "people.csv", "id,name\n1,Ann\n");
  await target(page, "name").selectOption("");
  const chooser = page.waitForEvent("filechooser");
  await button(page, "Choose another file…").click();
  const files = await chooser;
  await page.setViewportSize({ width: 420, height: 800 });
  await expect(wide).toHaveCount(0);
  await expect(screen(page)).toContainText("people.csv");
  await expect(target(page, "name")).toHaveValue("");
  // The dialog of the system was open all the time.
  await files.setFiles({ name: "more.csv", mimeType: "", buffer: Buffer.from("id,name\n2,Bob\n") });
  await expect(screen(page)).toContainText("more.csv");
  await expect(rows(page)).toContainText("Bob");
});

test("an import can go on after a logout that failed", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await page.route("**/logout", (route) => route.fulfill({ status: 500, json: { error: { code: "internal", message: "disk full", pg: null } } }));
  await give(page, "a.csv", "id,name\n1,Ann\n");
  await expect(line(page, 1)).toContainText("Ann");
  const refuse = async () => {
    await command(page, "Log out");
    await expect(page.getByRole("alert").filter({ hasText: "disk full" })).toBeVisible();
    await button(page, "Dismiss").first().click();
  };
  await refuse();
  await give(page, "a.csv", "id,name\n2,Bob\n");
  await expect(line(page, 1)).toContainText("Bob");

  // Nothing is held for a user who is about to leave, but the choices stay.
  await reviewButton(page).click();
  await expect(importButton(page)).toBeVisible();
  await expect.poll(() => openImports(backend)).toBe(1);
  await refuse();
  await expect(screen(page)).toContainText("The import has to be reviewed again, because it was stopped to log out.");
  await expect.poll(() => openImports(backend)).toBe(0);
  await expect(target(page, "name")).toHaveValue("name");
  await reviewButton(page).click();
  await importButton(page).click();
  await expect(ended(page, "public.people has the rows of the file")).toBeVisible();
});
