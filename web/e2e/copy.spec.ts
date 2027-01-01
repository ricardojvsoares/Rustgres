import { readFile } from "node:fs/promises";
import type { Page } from "@playwright/test";
import { expect, HELD, PASSWORD, test as base, type Backend } from "./fixtures";
import { button, cell, cells, editor, menuItem, run, status, treeItem } from "./helpers";

// What is copied is complete, or nothing is.

const grid = (page: Page) => page.getByRole("grid");
const alert = (page: Page) => page.getByRole("alert");
const rowHeader = (page: Page, name: string) => page.getByRole("rowheader", { name, exact: true });

/** Windows changes line breaks on the clipboard. */
const copied = (page: Page) => page.evaluate(async () => (await navigator.clipboard.readText()).replaceAll("\r\n", "\n"));

/** The first megabyte of long values comes in full. One of these alone is more. */
const LONG = 1_100_000;
/** A number and then the same letter again and again, as the queries write it. */
const long = (n: number | string, size: number) => `${n}${"é".repeat(size)}`;

/** The clipboard may be read, and holds "before". */
const test = base.extend<{ clipboard: void }>({
  clipboard: [
    async ({ context, workspace: page }, use) => {
      await context.grantPermissions(["clipboard-read", "clipboard-write"]);
      await page.evaluate(() => navigator.clipboard.writeText("before"));
      await use();
    },
    { auto: true },
  ],
});

/** Goes to the last cell. */
async function goToEnd(page: Page, rows: number) {
  await cells(page).first().click();
  await page.keyboard.press("Control+End");
  await expect(page.locator(`[role=row][aria-rowindex="${rows + 1}"] .active`)).toBeVisible();
}

/** Selects every cell of the result, and gives the focus to the grid. */
async function selectAll(page: Page, rows: number) {
  await goToEnd(page, rows);
  await page.keyboard.press("Control+Shift+Home");
}

/** Holds the answers of this address until `go` is called. */
async function hold(page: Page, address: string | RegExp) {
  let go = () => {};
  const open = new Promise<void>((done) => (go = done));
  await page.route(address, async (route) => {
    await open;
    await route.continue().catch(() => {});
  });
  const asked = page.waitForRequest(address);
  return { asked, go };
}

/** Holds the values that a copy asks for. */
const holdValues = (page: Page) => hold(page, "**/cells");

async function command(page: Page, name: string) {
  await page.keyboard.press("Control+k");
  await page.keyboard.type(name);
  await page.keyboard.press("Enter");
}

/** Opens a table with 2,000 rows, and selects all of them. Those in the middle are not here yet. */
async function selectMany(page: Page, backend: Backend) {
  await backend.sql("create table many(id int primary key, name text); insert into many select g, 'name ' || g from generate_series(1, 2000) g");
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "many").click();
  await expect(cell(page, "name 1")).toBeVisible();
  await selectAll(page, 2000);
}

const NOTES = `create table notes(id int primary key, body text, tags text);
  insert into notes select g, case when g < 4 then g || repeat('é', ${LONG}) else 'short ' || g end, null from generate_series(1, 5) g`;

async function openNotes(page: Page, backend: Backend) {
  await backend.sql(NOTES);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "notes").click();
  await expect(cell(page, "short 5")).toBeVisible();
}

test("long values are copied in full, alone, together, and across pages", async ({ workspace: page }) => {
  await run(page, `select g as n, case when g % 5 = 0 then g || repeat('é', 6000) else '' end as body, null as nothing from generate_series(1, 1200) g`);
  await goToEnd(page, 1200);
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.press("Control+c");
  await expect.poll(async () => (await copied(page)) === long(1200, 6000)).toBe(true);
  await selectAll(page, 1200);
  await page.keyboard.press("Control+c");
  const all = Array.from({ length: 1200 }, (_, i) => `${i + 1}\t${(i + 1) % 5 ? '""' : long(i + 1, 6000)}\t`).join("\n");
  await expect.poll(async () => (await copied(page)) === all).toBe(true);
  await expect(alert(page)).toHaveCount(0);
});

test("a copy is what was on screen at the press, whatever is changed while it waits", async ({ workspace: page, backend }) => {
  await openNotes(page, backend);
  await cell(page, "short 4").click();
  await page.keyboard.type("staged");
  await page.keyboard.press("Enter");
  await button(page, "Add row").click();
  await page.keyboard.type("9");
  await page.keyboard.press("Enter");
  await rowHeader(page, "new").click();
  await rowHeader(page, "5").click({ modifiers: ["Shift"] });
  const { asked, go } = await holdValues(page);
  await page.keyboard.press("Control+c");
  await asked;
  await cell(page, "staged").click();
  await page.keyboard.type("later");
  await page.keyboard.press("Enter");
  await button(page, "Add row").click();
  await expect(rowHeader(page, "new")).toHaveCount(2);
  go();
  const rows = ["9\t\t", ...[1, 2, 3].map((n) => `${n}\t${long(n, LONG)}\t`), "4\tstaged\t", "5\tshort 5\t"].join("\n");
  await expect.poll(async () => (await copied(page)) === rows).toBe(true);
  await expect(alert(page)).toHaveCount(0);
});

test("what is typed while the rows are on their way is not in the copy", async ({ workspace: page, backend }) => {
  await selectMany(page, backend);
  const { asked, go } = await hold(page, /\/rows\?/);
  await page.keyboard.press("Control+c");
  await asked;
  await cell(page, "name 2").click();
  await page.keyboard.type("later");
  await page.keyboard.press("Enter");
  await expect(cell(page, "later")).toBeVisible();
  go();
  const all = Array.from({ length: 2000 }, (_, i) => `${i + 1}\tname ${i + 1}`).join("\n");
  await expect.poll(async () => (await copied(page)) === all).toBe(true);
  await expect(alert(page)).toHaveCount(0);
});

test("rows that move while others are on their way are not copied", async ({ workspace: page, backend }) => {
  await selectMany(page, backend);
  const { asked, go } = await hold(page, /\/rows\?/);
  await page.keyboard.press("Control+c");
  await asked;
  await button(page, "Add row").click();
  await expect(rowHeader(page, "new")).toBeVisible();
  go();
  await expect(alert(page)).toContainText("Nothing was copied, because the rows changed meanwhile.");
  expect(await copied(page)).toBe("before");
});

for (const how of ["Stop", "Escape"]) {
  test(`a copy that waits is shown, and ends with ${how}`, async ({ workspace: page }) => {
    await run(page, `select g as n, repeat('x', ${LONG}) as body from generate_series(1, 700) g`);
    await cells(page).nth(1).click();
    const { asked, go } = await holdValues(page);
    await page.keyboard.press("Control+c");
    await asked;
    await expect(status(page)).toContainText("Loading…");
    if (how === "Stop") await button(page, "Stop").click();
    else await page.keyboard.press("Escape");
    // The answer is still on its way.
    await expect(alert(page)).toContainText("Nothing was copied, because it was stopped.");
    await expect(status(page)).not.toContainText("Loading…");
    go();
    await page.unroute("**/cells");
    expect(await copied(page)).toBe("before");
    // The result is as good as before.
    await cells(page).first().click();
    await page.keyboard.press("Control+End");
    await expect(cell(page, "700")).toBeVisible();
    await cells(page).nth(1).click();
    await page.keyboard.press("Control+c");
    await expect.poll(async () => (await copied(page)) === "x".repeat(LONG)).toBe(true);
  });
}

for (const what of ["values", "rows"] as const) {
  test(`Escape ends a copy at once, before it is shown that it waits for ${what}`, async ({ workspace: page, backend }) => {
    if (what === "rows") await selectMany(page, backend);
    else {
      await openNotes(page, backend);
      await selectAll(page, 5);
    }
    let cancelled = 0;
    page.on("request", (request) => void (request.url().endsWith("/cancel") && cancelled++));
    const { asked, go } = await hold(page, what === "rows" ? /\/rows\?/ : "**/cells");
    await page.keyboard.press("Control+c");
    await asked;
    await page.keyboard.press("Escape");
    // Rows that are on their way still arrive. Stopping Postgres would close the result.
    if (what === "rows") go();
    await expect(alert(page)).toHaveText("Nothing was copied, because it was stopped.");
    await expect(grid(page)).toBeFocused();
    go();
    await page.unrouteAll({ behavior: "wait" });
    expect(await copied(page)).toBe("before");
    expect(cancelled).toBe(0);
    await page.keyboard.press("Control+c");
    await expect.poll(async () => (await copied(page)).split("\n").length).toBe(what === "rows" ? 2000 : 5);
  });

  test(`closing the tab ends a copy that waits for ${what}, and says so`, async ({ workspace: page, backend }) => {
    if (what === "rows") await selectMany(page, backend);
    else {
      await openNotes(page, backend);
      await selectAll(page, 5);
    }
    const { asked, go } = await hold(page, what === "rows" ? /\/rows\?/ : "**/cells");
    await page.keyboard.press("Control+c");
    await asked;
    const closed = page.waitForResponse((response) => response.request().method() === "DELETE");
    await page.keyboard.press("Alt+w");
    await closed;
    go();
    await expect(alert(page)).toHaveText("Nothing was copied, because the tab was closed.");
    await page.unrouteAll({ behavior: "wait" });
    await page.waitForTimeout(300);
    await expect(alert(page)).toHaveText("Nothing was copied, because the tab was closed.");
    expect(await copied(page)).toBe("before");
  });
}

test("Escape in the grid still does nothing when no copy waits", async ({ workspace: page, backend }) => {
  await selectMany(page, backend);
  await goToEnd(page, 2000);
  let cancelled = 0;
  page.on("request", (request) => void (request.url().endsWith("/cancel") && cancelled++));
  // The rows in the middle are asked for by scrolling.
  const { asked, go } = await hold(page, /\/rows\?/);
  await grid(page).evaluate((box) => (box.scrollTop = box.scrollHeight / 2));
  await asked;
  await page.keyboard.press("Escape");
  go();
  await expect(cell(page, "name 1000")).toBeVisible();
  await expect(alert(page)).toHaveCount(0);
  expect(cancelled).toBe(0);
});

test("deleting the connection ends a copy that waits, and says so", async ({ workspace: page, backend }) => {
  await openNotes(page, backend);
  await selectAll(page, 5);
  const { asked, go } = await holdValues(page);
  await page.keyboard.press("Control+c");
  await asked;
  await command(page, "delete connection");
  await page.getByRole("dialog").getByRole("button", { name: /^Delete/ }).click();
  await expect(alert(page)).toHaveText("Nothing was copied, because the tab was closed.");
  go();
  await page.unrouteAll({ behavior: "wait" });
  await page.waitForTimeout(300);
  await expect(alert(page)).toHaveText("Nothing was copied, because the tab was closed.");
  expect(await copied(page)).toBe("before");
});

test("rows that arrive for a closed tab say nothing", async ({ workspace: page, backend }) => {
  await selectMany(page, backend);
  await goToEnd(page, 2000);
  const { asked, go } = await hold(page, /\/rows\?/);
  await grid(page).evaluate((box) => (box.scrollTop = box.scrollHeight / 2));
  await asked;
  const closed = page.waitForResponse((response) => response.request().method() === "DELETE");
  await page.keyboard.press("Alt+w");
  await closed;
  go();
  await page.unrouteAll({ behavior: "wait" });
  await page.waitForTimeout(300);
  await expect(alert(page)).toHaveCount(0);
});

test("INSERT says which column it leaves out, when the rows get other values there", async ({ workspace: page, backend }) => {
  await backend.sql(`create table always(id int primary key generated always as identity, a int, twice int generated always as (a * 2) stored);
    insert into always(a) values (5), (6);
    create table given(id int primary key generated by default as identity, a int, twice int generated always as (a * 2) stored); insert into given(a) values (7)`);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "always").click();
  await selectAll(page, 2);
  await command(page, "copy as insert");
  const said = page.getByText('Copied without "id". Postgres gives the new rows numbers of its own.');
  await expect(said).toBeVisible();
  expect(await copied(page)).toBe('INSERT INTO "public"."always" ("a") VALUES\n(5),\n(6);\n');
  await expect(alert(page)).toHaveCount(0);
  await expect(page.getByRole("status").filter({ has: said })).toHaveCount(1);
  await expect(grid(page)).toBeFocused();
  // It goes with the button, which gives the focus back, and with the next copy.
  await button(page, "Dismiss").click();
  await expect(said).toHaveCount(0);
  await expect(grid(page)).toBeFocused();
  await command(page, "copy as insert");
  await expect(said).toBeVisible();
  await command(page, "copy as csv");
  await expect.poll(() => copied(page)).toBe("id,a,twice\n1,5,10\n2,6,12\n");
  await expect(said).toHaveCount(0);

  // Nobody asked for the column here.
  await cells(page).nth(1).click();
  await command(page, "copy as insert");
  await expect.poll(() => copied(page)).toBe('INSERT INTO "public"."always" ("a") VALUES\n(5);\n');
  await expect(said).toHaveCount(0);

  // This one is in the text, and the computed one comes out the same.
  await treeItem(page, "given").click();
  await expect(cell(page, "7")).toBeVisible();
  await selectAll(page, 1);
  await command(page, "copy as insert");
  await expect.poll(() => copied(page)).toBe('INSERT INTO "public"."given" ("id", "a") VALUES\n(1, 7);\n');
  await expect(page.getByText("Copied without")).toHaveCount(0);
});

test("the remark about a copy is dismissed alone, and is gone after the next login", async ({ workspace: page, backend }) => {
  await backend.sql("create table always(id int primary key generated always as identity, a int); insert into always(a) values (5)");
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "always").click();
  await cell(page, "5").click();
  await page.keyboard.press("Shift+Home");
  await command(page, "copy as insert");
  const remark = page.getByRole("status", { name: "Remark" });
  await expect(remark).toContainText('Copied without "id".');
  // A copy that fails leaves the clipboard as it was, so the remark is still true.
  await page.route("**/api/export", (route) => route.abort());
  await command(page, "copy as csv");
  await expect(alert(page)).toContainText("Rustgres is not answering.");
  await expect(remark).toContainText('Copied without "id".');
  await remark.getByRole("button", { name: "Dismiss" }).click();
  await expect(remark).toHaveText("");
  await expect(alert(page)).toContainText("Rustgres is not answering.");
  await alert(page).getByRole("button", { name: "Dismiss" }).click();
  await expect(alert(page)).toHaveCount(0);
  await expect(grid(page)).toBeFocused();

  await page.unroute("**/api/export");
  await command(page, "copy as insert");
  await expect(remark).toContainText('Copied without "id".');
  await command(page, "log out");
  await expect(page.getByLabel("Password")).toBeVisible();
  await expect(page.getByText("Copied without")).toHaveCount(0);
  // The page stays the same one, or it would forget everything.
  await page.getByLabel("Password").fill(PASSWORD);
  await button(page, "Log in").click();
  await expect(button(page, "Refresh all schemas")).toBeVisible();
  await expect(remark).toHaveCount(1);
  await expect(remark).toHaveText("");
});

test("files and copies are offered side by side, with the same names for their formats", async ({ workspace: page, backend }) => {
  await openNotes(page, backend);
  await cells(page).first().click();
  const offered = async (what: string) => {
    await page.keyboard.press("Control+k");
    await page.keyboard.type(what);
    const options = page.getByRole("listbox").getByRole("option");
    await expect(options.first()).toBeVisible();
    const names = await options.allInnerTexts();
    await page.keyboard.press("Escape");
    return names.map((name) => name.trim());
  };
  expect(await offered("csv")).toEqual(expect.arrayContaining(["Export CSV", "Copy as CSV"]));
  expect(await offered("json")).toEqual(expect.arrayContaining(["Export JSON", "Copy as JSON"]));
  await button(page, "Export…").click();
  for (const name of ["CSV", "JSON", "INSERT"]) await expect(page.getByRole("radio", { name, exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await cells(page).first().click({ button: "right" });
  for (const name of ["CSV", "JSON", "INSERT"]) await expect(menuItem(page, `Copy as ${name}`)).toBeVisible();
});

test("a copy that a newer one replaced says nothing about its columns", async ({ workspace: page, backend }) => {
  await backend.sql(`create table always(id int generated always as identity, body text); insert into always(body) values (repeat('x', ${LONG}))`);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "always").click();
  await selectAll(page, 1);
  const { asked, go } = await holdValues(page);
  await command(page, "copy as insert");
  await asked;
  await cell(page, "1").click();
  await page.keyboard.press("Control+c");
  await expect.poll(() => copied(page)).toBe("1");
  const written = page.waitForResponse("**/api/export");
  go();
  await (await written).finished();
  await page.waitForTimeout(300);
  expect(await copied(page)).toBe("1");
  await expect(page.getByText("Copied without")).toHaveCount(0);
  await expect(alert(page)).toHaveCount(0);
});

test("a row that is added while an INSERT waits does not change what is in it", async ({ workspace: page, backend }) => {
  await backend.sql(`create table two(id int primary key, body text, tags text); insert into two values (1, repeat('x', ${LONG}), null), (2, 'short', null)`);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "two").click();
  await expect(cell(page, "short")).toBeVisible();
  await button(page, "Add row").click();
  await page.keyboard.type("9");
  await page.keyboard.press("Enter");
  await selectAll(page, 3);
  const { asked, go } = await holdValues(page);
  await command(page, "copy as insert");
  await asked;
  await button(page, "Add row").click();
  await expect(rowHeader(page, "new")).toHaveCount(2);
  go();
  await expect.poll(() => copied(page)).toMatch(/;\n$/);
  // Only what has no value yet in a new row is left to Postgres.
  const rows = (await copied(page)).split("\n").filter((line) => line.startsWith("("));
  expect(rows.map((row) => row.replace(/x+/, "x").slice(0, -1))).toEqual(["(9, DEFAULT, DEFAULT)", "(1, 'x', NULL)", "(2, 'short', NULL)"]);
});

test("a copy ends with the result that it waits for", async ({ workspace: page }) => {
  const query = `select g as n, repeat('x', ${LONG}) as body from generate_series(1, 2) g`;
  await run(page, query);
  await cells(page).nth(1).click();
  const { asked, go } = await holdValues(page);
  await page.keyboard.press("Control+c");
  await asked;
  await run(page, "select 'new' as a");
  go();
  await expect(alert(page)).toContainText("This result is closed.");
  expect(await copied(page)).toBe("before");
});

test("a long value of a closed result is not copied in part", async ({ workspace: page }) => {
  await run(page, `create table t(a text); insert into t select repeat('x', ${LONG}) returning a, 'y' as b`);
  await expect(cell(page, "y")).toBeVisible();
  for (const keys of [["Home"], ["Shift+End"]]) {
    await cell(page, "y").click();
    for (const key of keys) await page.keyboard.press(key);
    if (keys[0] === "Shift+End") await page.keyboard.press("Shift+ArrowLeft");
    await page.keyboard.press("Control+c");
    await expect(alert(page)).toContainText("Nothing was copied, because the result is closed");
    await button(page, "Dismiss").click();
  }
  expect(await copied(page)).toBe("before");
  await cell(page, "y").click();
  await page.keyboard.press("Control+c");
  await expect.poll(() => copied(page)).toBe("y");
});

test("rows that do not arrive are not copied as empty ones", async ({ workspace: page }) => {
  await run(page, "select g as n from generate_series(1, 2000) g");
  // Only the page in the middle, which nobody has looked at, comes without its rows.
  await page.route(/\/rows\?offset=500$/, (route) => route.fulfill({ contentType: "application/x-ndjson", body: '{"type":"tx","state":"auto"}\n' }));
  await selectAll(page, 2000);
  await page.keyboard.press("Control+c");
  await expect(alert(page)).toContainText("Nothing was copied, because some of the selected rows could not be loaded.");
  expect(await copied(page)).toBe("before");
});

/** What a proxy with HTTP/1.0 makes of an answer that breaks off: it ends as if that were all. */
const CUT: Record<string, (whole: string) => string> = {
  half: (whole) => whole.slice(0, whole.length / 2),
  "nothing at all": () => "",
};

for (const [what, address, format] of [
  ["a CSV text", "**/api/export", "copy as csv"],
  ["long values", "**/cells", "copy selected cells"],
  ["a page of rows", /\/rows\?offset=500$/, "copy selected cells"],
] as const) {
  test(`nothing is copied when the end of ${what} is missing`, async ({ workspace: page }) => {
    await run(page, `select g as n, repeat('x', case when g = 1 then ${LONG} else 1 end) as body from generate_series(1, 1200) g`);
    await selectAll(page, 1200);
    for (const cut of Object.values(CUT)) {
      await page.route(address, async (route) => {
        const response = await route.fetch();
        const { "content-length": _, "content-encoding": __, ...headers } = response.headers();
        await route.fulfill({ status: 200, headers, body: cut(await response.text()) });
      });
      await command(page, format);
      await expect(alert(page)).toHaveText("The answer of Rustgres broke off, or something else answered in its place.");
      expect((await copied(page)).slice(0, 100)).toBe("before");
      await page.unroute(address);
      await button(page, "Dismiss").click();
    }
    await command(page, format);
    await expect.poll(async () => (await copied(page)).trim().split("\n").length).toBe(format === "copy as csv" ? 1201 : 1200);
    await expect(alert(page)).toHaveCount(0);
  });
}

test("a query that was stopped before its first row does not count as one without rows", async ({ workspace: page }) => {
  await editor(page).fill("select g as late, pg_sleep(5) from generate_series(1, 3) g");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("columnheader", { name: /^late/ })).toBeVisible();
  await button(page, "Stop").click();
  // The message about the statement is there a moment before the end of the run.
  await expect(page.getByText("The statement was cancelled.").first()).toBeVisible();
  await expect(status(page)).not.toContainText("Running");
  await page.getByRole("tab", { name: /^Result/ }).click();
  await command(page, "copy as csv");
  await expect(alert(page)).toHaveText("Nothing was copied. The query was stopped before all of its rows were here.");
  expect(await copied(page)).toBe("before");
});

test("too much is not copied, and nothing is read for it", async ({ workspace: page }) => {
  let asked = 0;
  page.on("request", (request) => void (request.url().endsWith("/cells") && asked++));
  await run(page, `select repeat('x', ${LONG}) as body from generate_series(1, 10) g`);
  await selectAll(page, 10);
  await page.keyboard.press("Control+c");
  await expect(alert(page)).toContainText("Copy up to 10 MB at a time, or export the selection.");
  await run(page, "select g as n, repeat('x', 10300) as body from generate_series(1, 703) g");
  // The first 101 values of each page come in full.
  await selectAll(page, 703);
  await page.keyboard.press("Control+c");
  await expect(alert(page)).toContainText("Copy up to 500 long values at a time, or export the selection.");
  expect(asked).toBe(0);
  expect(await copied(page)).toBe("before");
  for (let i = 0; i < 102; i++) await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("Control+c");
  await expect.poll(async () => (await copied(page)).split("\n").length).toBe(601);
  expect(asked).toBe(1);
});

test("the names that JSON repeats count too, and short values as much as long ones", async ({ workspace: page }) => {
  let asked = 0;
  page.on("request", (request) => void (/\/(cells|export)$/.test(request.url()) && asked++));
  const names = Array.from({ length: 200 }, (_, i) => `null as ${"n".repeat(55)}_${i}`);
  await run(page, `select ${names.join()} from generate_series(1, 1000)`);
  await selectAll(page, 1000);
  await command(page, "copy as json");
  await expect(alert(page)).toContainText("Copy up to 10 MB at a time, or export the selection.");
  expect(asked).toBe(0);
  await command(page, "copy as csv");
  await expect.poll(async () => (await copied(page)).split("\n").length).toBe(1002);

  await run(page, "select repeat('x', 4000) as a, repeat('y', 4000) as b from generate_series(1, 1400) g");
  await selectAll(page, 1400);
  asked = 0;
  await page.keyboard.press("Control+c");
  await expect(alert(page)).toContainText("Copy up to 10 MB at a time, or export the selection.");
  expect(asked).toBe(0);
});

test("a result without rows gives its names, as its file does", async ({ workspace: page, backend }) => {
  await run(page, 'select 1 as a, 2 as "b,c" where false');
  await grid(page).focus();
  await command(page, "copy as csv");
  await expect.poll(() => copied(page)).toBe('a,"b,c"\n');
  await command(page, "copy as json");
  await expect.poll(() => copied(page)).toBe("[\n]\n");
  await expect(alert(page)).toHaveCount(0);
  await command(page, "copy selected cells");
  await expect(alert(page)).toContainText("There are no rows to copy.");
  expect(await copied(page)).toBe("[\n]\n");

  // These have some, which are not here yet.
  await backend.hold();
  await editor(page).fill(`select g as late, ${HELD} from generate_series(1, 3) g`);
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("columnheader", { name: /^late/ })).toBeVisible();
  await command(page, "copy as csv");
  await expect(alert(page)).toContainText("Nothing was copied, because no rows are here yet.");
  expect(await copied(page)).toBe("[\n]\n");
});

test("a result without columns has nothing to copy, whichever way is chosen", async ({ workspace: page }) => {
  const errors: Error[] = [];
  page.on("pageerror", (error) => errors.push(error));
  await run(page, "select from generate_series(1, 3)");
  await expect(rowHeader(page, "3")).toBeVisible();
  let asked = 0;
  page.on("request", (request) => void (/\/(cells|export)$/.test(request.url()) && asked++));
  const refused = async () => {
    await expect(alert(page)).toContainText("There are no columns to copy.");
    await button(page, "Dismiss").click();
    await expect(alert(page)).toHaveCount(0);
  };
  await grid(page).focus();
  await page.keyboard.press("Control+c");
  await refused();
  for (const name of ["copy selected cells", "copy selected rows", "copy as csv", "copy as json"]) {
    await command(page, name);
    await refused();
  }
  expect(asked).toBe(0);
  expect(await copied(page)).toBe("before");

  // There is no cell that a menu or a value could be about.
  await grid(page).focus();
  await page.keyboard.press("Shift+F10");
  await page.keyboard.press("Space");
  await page.keyboard.press("Control+End");
  await expect(page.getByRole("menu")).toHaveCount(0);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(alert(page)).toHaveCount(0);
  expect(errors).toEqual([]);
});

test("the name of a single cell is copied when it is asked for", async ({ workspace: page }) => {
  await run(page, `select 'x' as "a"`);
  await cell(page, "x").click({ button: "right" });
  await menuItem(page, "Copy row with headers").click();
  await expect.poll(() => copied(page)).toBe("a\nx");
});

test("CSV and JSON are the text of the exported file", async ({ workspace: page }) => {
  const odd = `'say "hi", ' || chr(9) || chr(10) || 'é'`;
  await run(page, `select g as n, ${odd} as a, repeat('é', 6000) || g as a, null::int as nothing, '' as empty, g = 1 as yes, 'NaN'::float8 as f, '{"k": [1.0]}'::jsonb as j
    from generate_series(1, 300) g`);
  for (const format of ["CSV", "JSON"]) {
    const waiting = page.waitForEvent("download");
    await command(page, `export ${format}`);
    const file = (await readFile(await (await waiting).path(), "utf8")).replaceAll("\r\n", "\n");
    await selectAll(page, 300);
    await cells(page).first().click({ button: "right" });
    await menuItem(page, `Copy as ${format}`).click();
    await expect.poll(async () => (await copied(page)) === file, format).toBe(true);
  }
  await expect(alert(page)).toHaveCount(0);
});

test("CSV and JSON have the selected cells, staged values and new rows", async ({ workspace: page, backend }) => {
  await openNotes(page, backend);
  await cell(page, "short 4").click();
  await page.keyboard.type('a "b", c');
  await page.keyboard.press("Enter");
  await button(page, "Add row").click();
  await page.keyboard.type("9");
  await page.keyboard.press("Enter");
  await cell(page, "4").click();
  await cell(page, 'a "b", c').click({ modifiers: ["Shift"] });
  await command(page, "copy as csv");
  await expect.poll(() => copied(page)).toBe('id,body\n4,"a ""b"", c"\n');
  await expect(grid(page)).toBeFocused();
  await rowHeader(page, "new").click();
  // With the keyboard only.
  await page.keyboard.press("Shift+F10");
  await expect(menuItem(page, "Copy cells")).toBeFocused();
  for (let i = 0; i < 4; i++) await page.keyboard.press("ArrowDown");
  await expect(menuItem(page, "Copy as JSON")).toBeFocused();
  await page.keyboard.press("Enter");
  await expect.poll(() => copied(page)).toBe('[\n{"id":9,"body":null,"tags":null}\n]\n');
  await expect(grid(page)).toBeFocused();
});

const ALL = `create table kinds(id int generated always as identity primary key, s serial, n numeric, twice numeric generated always as (n * 2) stored,
    word text default 'by default', "Odd "" name" text, day date, days date[], body text, sure bool);
  insert into kinds(n, word, "Odd "" name", day, days, body, sure) values
    (1.50, null, E'it''s\\n\\\\.\\n:x; --', '0044-03-15 BC', '{2026-01-02,null}', repeat('é', ${LONG}) || '''', true),
    ('NaN', '', '', null, null, 'short', null)`;

test("INSERT writes the same rows again", async ({ workspace: page, backend }) => {
  await backend.sql(ALL);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "kinds").click();
  await expect(cell(page, "short")).toBeVisible();
  const at = (row: number, column: number) => page.locator(`[role=row][aria-rowindex="${row + 1}"] [aria-colindex="${column + 1}"]`);
  // A date as Postgres writes it, a number that Postgres has not seen, and a new row with only one value.
  for (const [column, text] of [[7, "2026-12-31"], [3, "007"]] as const) {
    await at(2, column).click();
    await page.keyboard.type(text);
    await page.keyboard.press("Enter");
  }
  await button(page, "Add row").click();
  await at(1, 6).click();
  await page.keyboard.type("new; 'one'");
  await page.keyboard.press("Enter");
  await selectAll(page, 3);
  await page.keyboard.press("Shift+F10");
  await expect(menuItem(page, "Copy cells")).toBeFocused();
  for (let i = 0; i < 5; i++) await page.keyboard.press("ArrowDown");
  await expect(menuItem(page, "Copy as INSERT")).toBeFocused();
  await page.keyboard.press("Enter");
  await expect.poll(() => copied(page)).toMatch(/;\n$/);
  const sql = await copied(page);
  // No statement gets much longer than a megabyte, so the long value is in one of its own.
  const start = 'INSERT INTO "public"."kinds" ("s", "n", "word", "Odd "" name", "day", "days", "body", "sure") VALUES';
  const lines = sql.split("\n");
  expect([lines[0], lines[2], lines[4], lines[6]]).toEqual([start, start, start, ""]);
  expect(lines[1]).toBe("(DEFAULT, DEFAULT, DEFAULT, 'new; ''one''', DEFAULT, DEFAULT, DEFAULT, DEFAULT);");
  expect(lines[3]).toContain("(1, 1.50, NULL, E'it''s\\n\\\\.\\n:x; --', '0044-03-15 BC', '{2026-01-02,NULL}', 'ééé");
  expect(lines[3]!.endsWith("é''', true);")).toBe(true);
  expect(lines[5]).toBe("(2, '007', '', '', '2026-12-31', NULL, 'short', NULL);");
  expect(lines).toHaveLength(7);
  await expect(grid(page)).toBeFocused();

  await backend.sql("truncate kinds");
  await page.keyboard.press("Alt+n");
  await editor(page).fill(sql);
  await page.keyboard.press("Control+Shift+Enter");
  await expect(status(page)).toContainText(/\d m?s ·/);
  await run(page, `select string_agg(concat_ws('|', n, twice, word, "Odd "" name", day, days, length(body), sure), ' / ' order by id) as same from kinds`);
  await expect(cells(page).first()).toHaveText(new RegExp(`^by default\\|new; 'one' / 1\\.50\\|3\\.00\\|it's[^/]*0044-03-15 BC\\|\\{2026-01-02,NULL\\}\\|${LONG + 1}\\|t / 7\\|14\\|\\|\\|2026-12-31\\|5$`));
});

test("INSERT is for tables, and says why it cannot be written", async ({ workspace: page, backend }) => {
  await backend.sql(`${ALL}; create view seen as select 1 as a; create table plain(a int, "a day" date); insert into plain values (1, '2026-01-02')`);
  await button(page, "Refresh all schemas").click();
  const entry = async () => {
    await cells(page).first().click({ button: "right" });
    await expect(menuItem(page, "Copy as JSON")).toBeVisible();
    const count = await menuItem(page, "Copy as INSERT").count();
    await page.keyboard.press("Escape");
    return count;
  };
  await run(page, "select 1 as a");
  await expect(cell(page, "1")).toBeVisible();
  expect(await entry()).toBe(0);
  await treeItem(page, "Views").click();
  await treeItem(page, "seen").click();
  await expect(cell(page, "1")).toBeVisible();
  expect(await entry()).toBe(0);

  // Its rows cannot be edited, for want of a key.
  await treeItem(page, "plain").click();
  await expect(cell(page, "2026-01-02")).toBeVisible();
  expect(await entry()).toBe(1);
  await selectAll(page, 1);
  await command(page, "copy as insert");
  await expect.poll(() => copied(page)).toBe(`INSERT INTO "public"."plain" ("a", "a day") VALUES\n(1, '2026-01-02');\n`);

  await treeItem(page, "kinds").click();
  await expect(cell(page, "short")).toBeVisible();
  await cells(page).first().click();
  await command(page, "copy as insert");
  await expect(alert(page)).toContainText("Nothing was copied, because Postgres itself fills all of the selected columns.");
  await button(page, "Dismiss").click();
  await cell(page, "0044-03-15 BC").click();
  await page.keyboard.type("01/02/2026");
  await page.keyboard.press("Enter");
  await cell(page, "01/02/2026").click();
  await command(page, "copy as insert");
  await expect(alert(page)).toContainText('Nothing was copied, because "01/02/2026" in the column "day" could mean something else in another session. Apply the change first.');
  expect(await copied(page)).toMatch(/^INSERT INTO "public"."plain"/);
  // The other formats take what is on screen.
  await command(page, "copy as csv");
  await expect.poll(() => copied(page)).toMatch(/^day\r?\n01\/02\/2026\r?\n$/);
});

for (const [setting, value, shown, said] of [
  ["datestyle", "'SQL, DMY'", "01/02/2026", "SET DateStyle = 'ISO';"],
  ["extra_float_digits", "0", "0.3", "SET extra_float_digits = 1;"],
] as const) {
  test(`INSERT does not hold what another session could misread, because of ${setting}`, async ({ workspace: page, backend }) => {
    await backend.sql(`create table days(id int primary key, day date, ratio float8); insert into days values (1, '2026-02-01', 0.1::float8 + 0.2);
      alter database "${backend.database}" set ${setting} = ${value}`);
    await button(page, "Refresh all schemas").click();
    await treeItem(page, "days").click();
    await cell(page, shown).click();
    await command(page, "copy as insert");
    await expect(alert(page)).toContainText(said);
    expect(await copied(page)).not.toContain("INSERT");
  });
}

test("INSERT needs rows", async ({ workspace: page, backend }) => {
  await backend.sql("create table none(id int primary key)");
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "none").click();
  await grid(page).focus();
  await command(page, "copy as insert");
  await expect(alert(page)).toContainText("There are no rows to copy.");
});

test("the newest copy counts, also one that the browser makes itself", async ({ workspace: page }) => {
  await run(page, `select 'short' as a, repeat('x', ${LONG}) as body from generate_series(1, 2) g`);
  for (const newer of ["cell", "text"]) {
    const { asked, go } = await holdValues(page);
    await cells(page).nth(1).click();
    await page.keyboard.press("Control+c");
    await asked;
    if (newer === "cell") {
      await cell(page, "short").first().click();
      await page.keyboard.press("Control+c");
    } else {
      await editor(page).press("Control+a");
      await page.keyboard.press("Control+c");
    }
    const expected = newer === "cell" ? /^short$/ : /^select 'short'/;
    await expect.poll(() => copied(page)).toMatch(expected);
    const answered = page.waitForResponse("**/cells");
    go();
    await (await answered).finished();
    await page.waitForTimeout(300);
    expect(await copied(page)).toMatch(expected);
    await page.unroute("**/cells");
  }
  await expect(alert(page)).toHaveCount(0);
});

test("a key that copies nothing does not end a copy that waits", async ({ workspace: page }) => {
  await run(page, `select repeat('x', ${LONG}) as body`);
  await cells(page).first().click();
  const { asked, go } = await holdValues(page);
  await page.keyboard.press("Control+c");
  await asked;
  // Nothing is selected on a button.
  await button(page, "Run").focus();
  await page.keyboard.press("Control+c");
  await page.keyboard.press("Control+x");
  go();
  await expect.poll(async () => (await copied(page)) === "x".repeat(LONG)).toBe(true);
  await expect(alert(page)).toHaveCount(0);
});

test("a copy that waits ends when the user leaves the window", async ({ workspace: page }) => {
  await run(page, `select repeat('x', ${LONG}) as body`);
  await cells(page).first().click();
  const { asked, go } = await holdValues(page);
  await page.keyboard.press("Control+c");
  await asked;
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  go();
  await expect(alert(page)).toContainText("Nothing was copied, because you left the window");
  expect(await copied(page)).toBe("before");
});

test("without HTTPS a copy is complete too, and a refusal is said", async ({ workspace: page }) => {
  await run(page, `select 'a' || chr(13) || 'b' as a, repeat('é', ${LONG}) as body`);
  // Pages without HTTPS have no such interface.
  await page.evaluate(() => {
    const { clipboard } = navigator;
    Object.assign(window, { read: () => clipboard.readText() });
    Object.defineProperty(navigator, "clipboard", { value: undefined, configurable: true });
  });
  const read = () => page.evaluate(() => (window as unknown as { read: () => Promise<string> }).read());
  await cells(page).first().click();
  await page.keyboard.press("Control+c");
  await expect.poll(read).toBe("a\rb");
  await expect(grid(page)).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("Control+c");
  await expect.poll(async () => (await read()) === "é".repeat(LONG)).toBe(true);
  await expect(grid(page)).toBeFocused();

  // Nothing outside a dialog can be selected while it is open.
  await cells(page).first().click();
  await page.keyboard.press("Space");
  const dialog = page.getByRole("dialog", { name: "Value of a" });
  await dialog.getByRole("button", { name: "Copy" }).click();
  await expect.poll(read).toBe("a\rb");
  await dialog.getByRole("button", { name: "Close" }).click();

  await page.evaluate(() => (document.execCommand = () => false));
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("Control+c");
  await expect(alert(page)).toContainText("Nothing was copied, because the browser refused it.");
  expect(await read()).toBe("a\rb");
});
