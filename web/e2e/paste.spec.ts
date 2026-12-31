import type { Page } from "@playwright/test";
import { expect, test as base, type Backend } from "./fixtures";
import { applied, button, cell, command, menuItem, run, treeItem } from "./helpers";

// Either all of a paste is staged, or nothing is, and what is left out is said.

const grid = (page: Page) => page.getByRole("grid");
const alert = (page: Page) => page.getByRole("alert");
const said = (page: Page) => page.getByRole("status", { name: "Last action" });
const remark = (page: Page) => page.getByRole("status", { name: "Remark" });
const review = (page: Page) => page.getByRole("button", { name: /^Review/ });
const selected = (page: Page) => page.locator("[role=gridcell][aria-selected=true]");
const filter = (page: Page) => page.getByRole("textbox", { name: "Filter rows" });
/** A cell by its place on screen, counted from 0. */
const at = (page: Page, row: number, column: number) =>
  page.locator(`[role=row][aria-rowindex="${row + 2}"] [role=gridcell][aria-colindex="${column + 2}"]`);

const test = base.extend<{ clipboard: void }>({
  clipboard: [
    async ({ context, workspace: _ }, use) => {
      await context.grantPermissions(["clipboard-read", "clipboard-write"]);
      await use();
    },
    { auto: true },
  ],
});

/** Copies a text in another program. */
const put = (page: Page, text: string) => page.evaluate((text) => navigator.clipboard.writeText(text), text);

async function paste(page: Page, text: string) {
  await put(page, text);
  await page.keyboard.press("Control+v");
}

/** Selects from one cell to another, by row and column. */
async function select(page: Page, from: [number, number], to = from) {
  await at(page, ...from).click();
  if (to !== from) await at(page, ...to).click({ modifiers: ["Shift"] });
}

const PEOPLE = `create table people(id int primary key, name text, email text, twice int generated always as (id * 2) stored);
  insert into people select g, 'name ' || g, 'mail ' || g from generate_series(1, 5) g`;
const MANY = "create table many(id int primary key, name text); insert into many select g, 'name ' || g from generate_series(1, 2000) g";

async function open(page: Page, backend: Backend, script = PEOPLE, name = "people") {
  await backend.sql(script);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, name).click();
  await expect(grid(page)).toBeVisible();
  await expect(button(page, "Add row")).toBeEnabled();
}

async function apply(page: Page) {
  await review(page).click();
  await button(page, "Apply").click();
  await applied(page);
}

const people = (backend: Backend) => backend.sql("select id, name, email from people order by id");

/** Pastes something that must be refused, and sees that what is staged and selected stays as it is. */
async function refused(page: Page, text: string, why: string) {
  const before = [await review(page).allTextContents(), await selected(page).count()];
  await paste(page, text);
  await expect(alert(page)).toContainText(why);
  expect([await review(page).allTextContents(), await selected(page).count()]).toEqual(before);
  await alert(page).getByRole("button", { name: "Dismiss" }).click();
  await grid(page).focus();
}

/** Holds the rows that are asked for until `go` is called. */
async function hold(page: Page) {
  let go = () => {};
  const open = new Promise<void>((done) => (go = done));
  await page.route(/\/rows\?/, async (route) => {
    await open;
    await route.continue().catch(() => {});
  });
  const asked = page.waitForRequest(/\/rows\?/);
  return { asked, go };
}

const lines = (count: number, text = "x") => Array.from({ length: count }, () => text).join("\n");

test("one value fills the selection, over new and stored rows", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await button(page, "Add row").click();
  await page.keyboard.type("9");
  await page.keyboard.press("Enter");
  await select(page, [0, 1], [2, 2]);
  await paste(page, "x\r\n");
  await expect(said(page)).toHaveText("6 cells pasted.");
  await expect(selected(page)).toHaveCount(6);
  await expect(grid(page)).toBeFocused();
  // A screen reader hears it again.
  await said(page).evaluate((element) => {
    const heard: string[] = [];
    Object.assign(window, { heard });
    new MutationObserver(() => heard.push(element.textContent!)).observe(element, { childList: true, characterData: true, subtree: true });
  });
  await page.keyboard.press("Control+v");
  await expect.poll(() => page.evaluate(() => (window as unknown as { heard: string[] }).heard)).toEqual(["", "6 cells pasted."]);
  await apply(page);
  expect(await people(backend)).toEqual([
    ["1", "x", "x"], ["2", "x", "x"], ["3", "name 3", "mail 3"], ["4", "name 4", "mail 4"], ["5", "name 5", "mail 5"], ["9", "x", "x"],
  ]);
});

test("several values go down over stored rows once, and are selected", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await select(page, [1, 1], [4, 2]);
  await paste(page, 'one\t"with ""quotes"""\n5" pipe\t\n"two\nlines"\t""\n');
  await expect(selected(page)).toHaveCount(6);
  await expect(at(page, 1, 1)).toHaveClass(/active/);
  await expect(review(page)).toHaveText(/Review 3 changes/);
  await apply(page);
  expect((await people(backend)).slice(1)).toEqual([
    ["2", "one", 'with "quotes"'], ["3", '5" pipe', null], ["4", "two\nlines", ""], ["5", "name 5", "mail 5"],
  ]);
});

test("from a new row, lines that are left become new rows below it", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await button(page, "Add row").click();
  await paste(page, "7\tseven\n8\teight\n9\tnine");
  await expect(page.getByRole("rowheader", { name: "new" })).toHaveCount(3);
  await expect(at(page, 2, 1)).toHaveText("nine");
  await expect(at(page, 3, 1)).toHaveText("name 1");
  await apply(page);
  expect((await people(backend)).slice(5)).toEqual([["7", "seven", null], ["8", "eight", null], ["9", "nine", null]]);
});

test("where a filter finds nothing, each line is a new row", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await filter(page).fill("id > 100");
  await page.keyboard.press("Enter");
  await expect(page.getByText("No rows to show.")).toBeVisible();
  await grid(page).focus();
  await paste(page, "7\tseven\n8\teight");
  await expect(remark(page)).toContainText("Once this is applied, the filter may hide some of these rows.");
  await expect(at(page, 1, 1)).toHaveText("eight");
  await review(page).click();
  await button(page, "Apply").click();
  await expect(page.getByText("No rows to show.")).toBeVisible();
  expect((await people(backend)).slice(5)).toEqual([["7", "seven", null], ["8", "eight", null]]);
});

test("in an empty table the commands paste", async ({ workspace: page, backend }) => {
  await open(page, backend, "create table empty(a int primary key, b text)", "empty");
  await put(page, "1");
  await command(page, "Paste");
  await expect(at(page, 0, 0)).toHaveText("1");
  await expect(page.getByRole("rowheader", { name: "new" })).toHaveCount(1);
});

test("rows that are not here are loaded first, and that can be stopped", async ({ workspace: page, backend }) => {
  await open(page, backend, MANY, "many");
  await select(page, [0, 1]);
  const { asked, go } = await hold(page);
  await paste(page, lines(700));
  await asked;
  await page.getByRole("button", { name: /^Stop/ }).click();
  // Rows that are on their way still arrive, but nothing is done with them.
  go();
  await expect(alert(page)).toContainText("Nothing was pasted, because it was stopped.");
  await expect(review(page)).toHaveCount(0);
  await alert(page).getByRole("button", { name: "Dismiss" }).click();
  await page.unroute(/\/rows\?/);
  await grid(page).focus();
  await page.keyboard.press("Control+v");
  await expect(said(page)).toHaveText("700 cells pasted.");
  await apply(page);
  expect(await backend.sql("select count(*), max(id) from many where name = 'x'")).toEqual([["700", "700"]]);
});

test("who goes on while a paste waits for rows changes only their own cell", async ({ workspace: page, backend }) => {
  await open(page, backend, MANY, "many");
  await select(page, [0, 1]);
  const { asked, go } = await hold(page);
  await paste(page, lines(700));
  await asked;
  await at(page, 5, 1).click();
  go();
  await expect(said(page)).toHaveText("700 cells pasted.");
  await expect(selected(page)).toHaveCount(1);
  await page.keyboard.type("mine");
  await page.keyboard.press("Enter");
  await select(page, [7, 1]);
  await page.keyboard.press("Control+Delete");
  await expect(page.getByRole("rowheader", { name: "deleted" })).toHaveCount(1);
  await apply(page);
  expect(await backend.sql("select count(*) filter (where name = 'x'), min(id) filter (where name = 'mine'), count(*) from many")).toEqual([["698", "6", "1999"]]);
});

test("an empty cell of a spreadsheet empties a cell", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await select(page, [0, 1]);
  await paste(page, "\r\n");
  await expect(said(page)).toHaveText("1 cell pasted.");
  await apply(page);
  expect((await people(backend))[0]).toEqual(["1", null, "mail 1"]);
});

test("what does not fit is refused with what is left", async ({ workspace: page, backend }) => {
  await open(page, backend, MANY, "many");
  await select(page, [0, 1]);
  await refused(page, "a\tb", "2 columns do not fit here: 1 column is left. Nothing was pasted.");
  // Nobody knows yet that these are 2,000 rows.
  await refused(page, lines(2001), "2,001 rows and 1 column do not fit here: 2,000 rows and 1 column are left. Nothing was pasted. For new rows, choose Add row and paste there.");
  await refused(page, "a\tb", "1 row and 2 columns do not fit here: 2,000 rows and 1 column are left. Nothing was pasted.");
  await paste(page, lines(2000));
  await expect(review(page)).toHaveText(/Review 2,000 changes/);
});

test("rows with one key, as in a table and one that inherits from it, each get their own line", async ({ workspace: page, backend }) => {
  await open(page, backend, `create table animals(id int primary key, name text); create table cats() inherits (animals);
    insert into animals values (1, 'animal'); insert into cats values (1, 'cat')`, "animals");
  await cell(page, "animal").click();
  await page.keyboard.press("Control+Home");
  await page.keyboard.press("ArrowRight");
  const first = (await at(page, 0, 1).textContent())!;
  await paste(page, `${first} 1\nother 2`);
  await expect(review(page)).toHaveText(/Review 2 changes/);
  await apply(page);
  const second = first === "animal" ? ["animal 1", "other 2"] : ["other 2", "cat 1"];
  expect(await backend.sql("select name from only animals union all select name from cats")).toEqual(second.map((name) => [name]));
});

test("a column that Postgres fills in is left out and named", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await select(page, [0, 2]);
  await paste(page, "x\t5\ny\t6");
  await expect(remark(page)).toContainText("Pasted without twice, because Postgres sets this column itself.");
  await expect(said(page)).toHaveText("2 cells pasted.");
  await apply(page);
  expect((await people(backend)).slice(0, 2)).toEqual([["1", "name 1", "x"], ["2", "name 2", "y"]]);
  await select(page, [0, 3]);
  await refused(page, "5", "Nothing was pasted, because Postgres itself sets the column twice.");
});

test("a row that is marked as deleted stays so", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await select(page, [1, 1]);
  await page.keyboard.press("Control+Delete");
  await select(page, [0, 1]);
  await paste(page, "x\ny\nz");
  await expect(remark(page)).toContainText("1 row is marked as deleted and stayed so.");
  await expect(said(page)).toHaveText("2 cells pasted.");
  await apply(page);
  expect((await people(backend)).map(([id, name]) => [id, name])).toEqual([["1", "x"], ["3", "z"], ["4", "name 4"], ["5", "name 5"]]);
});

test("NULL gives a new row its default, and is refused by Postgres in one that is there", async ({ workspace: page, backend }) => {
  await open(page, backend, "create table items(id int primary key default 77, name text); insert into items values (1, 'one')", "items");
  await button(page, "Add row").click();
  await page.keyboard.type("5");
  await page.keyboard.press("Enter");
  await select(page, [0, 0]);
  await paste(page, "\tnew");
  await expect(at(page, 0, 0)).toHaveText("default");
  await apply(page);
  expect(await backend.sql("select * from items order by id")).toEqual([["1", "one"], ["77", "new"]]);
  await cell(page, "1").click();
  await paste(page, "\tchanged");
  await review(page).click();
  await button(page, "Apply").click();
  await expect(alert(page)).toContainText('null value in column "id"');
});

test("the value that is there already is no change, and takes one back", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await select(page, [0, 1]);
  await paste(page, "other");
  await expect(review(page)).toHaveText(/Review 1 change/);
  await paste(page, "name 1\tmail 1\nname 2\tmail 2");
  await expect(review(page)).toHaveCount(0);
  await expect(said(page)).toHaveText("4 cells pasted.");
});

for (const [what, meanwhile] of [
  ["a new row was added", (page) => button(page, "Add row").click()],
  ["the rows were read again", (page) => command(page, "Reload rows")],
  ["the tab was left", (page) => page.getByRole("tab", { name: "query1" }).click()],
] as [string, (page: Page) => Promise<void>][]) {
  test(`nothing is pasted once ${what}`, async ({ workspace: page, backend }) => {
    await open(page, backend, MANY, "many");
    await select(page, [0, 1]);
    const { asked, go } = await hold(page);
    await paste(page, lines(700));
    await asked;
    await meanwhile(page);
    go();
    await expect(alert(page)).toContainText("Nothing was pasted, because");
    await page.getByRole("tab", { name: "many" }).click();
    await expect(page.locator(".changed")).toHaveCount(0);
  });
}

test("a second paste waits for the first, so the later one wins", async ({ workspace: page, backend }) => {
  await open(page, backend, MANY, "many");
  await select(page, [0, 1]);
  const { asked, go } = await hold(page);
  await paste(page, lines(700));
  await asked;
  await paste(page, "z");
  go();
  await expect(said(page)).toHaveText("1 cell pasted.");
  await expect(at(page, 0, 1)).toHaveText("z");
  await expect(at(page, 1, 1)).toHaveText("x");
  await expect(review(page)).toHaveText(/Review 700 changes/);
});

test("what is typed below while a paste waits goes into its own cell", async ({ workspace: page, backend }) => {
  await open(page, backend, MANY, "many");
  await select(page, [0, 1]);
  const { asked, go } = await hold(page);
  await paste(page, lines(700));
  await asked;
  await cell(page, "name 3").click();
  await page.keyboard.type("typed");
  go();
  await expect(alert(page)).toContainText("Nothing was pasted, because a cell is being edited.");
  await page.keyboard.press("Enter");
  await expect(at(page, 2, 1)).toHaveText("typed");
  await expect(review(page)).toHaveText(/Review 1 change/);
});

test("a paste does not overwrite what was changed while it waited", async ({ workspace: page, backend }) => {
  await open(page, backend, MANY, "many");
  await select(page, [0, 1]);
  const { asked, go } = await hold(page);
  await paste(page, lines(700));
  await asked;
  await cell(page, "name 3").click();
  await page.keyboard.type("mine");
  await page.keyboard.press("Enter");
  go();
  await expect(alert(page)).toContainText("Nothing was pasted, because you changed one of these cells meanwhile.");
  await expect(at(page, 2, 1)).toHaveText("mine");
  await apply(page);
  expect(await backend.sql("select id, name from many where name not like 'name %'")).toEqual([["3", "mine"]]);
});

/** Selects two new rows and the stored ones down to the 1990th, and deletes them, which has to wait for rows. */
async function deleteMany(page: Page, backend: Backend) {
  await open(page, backend, MANY, "many");
  await button(page, "Add row").click();
  await button(page, "Add row").click();
  await toEnd(page);
  await cell(page, "name 1990").click();
  await page.keyboard.press("Control+Shift+Home");
  const held = await hold(page);
  await page.keyboard.press("Control+Delete");
  await held.asked;
  return held;
}

async function toEnd(page: Page) {
  await grid(page).focus();
  await page.keyboard.press("Control+End");
  await expect(cell(page, "name 2000")).toBeVisible();
}

for (const [where, leave] of [
  ["the review", async (page) => {
    await review(page).click();
    await button(page, "Back to rows").click();
  }],
  ["another tab", async (page) => {
    await page.getByRole("tab", { name: "query1" }).click();
    await page.getByRole("tab", { name: "many" }).click();
  }],
  ["the details", async (page) => {
    await page.getByRole("tab", { name: "Details" }).click();
    await page.getByRole("tab", { name: "Data" }).click();
  }],
] as [string, (page: Page) => Promise<void>][]) {
  test(`rows are not deleted under who comes back from ${where}`, async ({ workspace: page, backend }) => {
    const { go } = await deleteMany(page, backend);
    await leave(page);
    await toEnd(page);
    await cell(page, "name 1996").click();
    go();
    await expect(alert(page)).toContainText("Nothing was changed, because you left these rows meanwhile.");
    await page.keyboard.type("for 1996");
    await page.keyboard.press("Enter");
    await expect(review(page)).toHaveText(/Review 3 changes/);
    await expect(page.getByRole("row").filter({ has: page.getByRole("gridcell", { name: "for 1996", exact: true }) })).toContainText("1996");
  });
}

test("logging out while rows are on their way says nothing afterwards", async ({ workspace: page, backend }) => {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  const { go } = await deleteMany(page, backend);
  await command(page, "Log out");
  await button(page, "Discard changes").click();
  await expect(page.getByLabel("Password")).toBeVisible();
  go();
  await page.unrouteAll({ behavior: "wait" });
  await page.waitForTimeout(300);
  // The login has an empty one of its own.
  expect((await alert(page).allTextContents()).join("").trim()).toBe("");
  expect(errors).toEqual([]);
});

test("each limit is told, and what is just allowed goes in", async ({ workspace: page, backend }) => {
  test.slow();
  const names = Array.from({ length: 11 }, (_, i) => `c${i}`);
  await open(page, backend, `create table wide(${names.map((name, i) => `${name} text ${i ? "" : "primary key"}`).join()});
    insert into wide(c0) select g from generate_series(1, 6) g`, "wide");
  await button(page, "Add row").click();
  await select(page, [0, 0]);
  await refused(page, lines(10_001), "Paste up to 10,000 rows and 100,000 cells at a time. These are 10,001 rows with 10,001 cells. For more, import a file.");
  const row = names.map(() => "x").join("\t");
  await refused(page, `${lines(9_090, row)}\n${row}`, "These are 9,091 rows with 100,001 cells.");
  await refused(page, "x".repeat(4_000_001), "Paste up to 4 million characters at a time. These are 4,000,001. For more, import a file.");
  await select(page, [1, 1], [4, 1]);
  await refused(page, "x".repeat(1_000_001), "Paste up to 4 million characters at a time. In 4 cells, this value has 4,000,004.");
  await refused(page, "", "Nothing was pasted, because the clipboard holds no text. To empty cells, choose Set NULL.");

  await paste(page, "x".repeat(1_000_000));
  await expect(said(page)).toHaveText("4 cells pasted.");
  await select(page, [0, 1]);
  await paste(page, lines(10_000, names.slice(1).map(() => "x").join("\t")));
  await expect(said(page)).toHaveText("100,000 cells pasted.", { timeout: 15_000 });
  await expect(review(page)).toHaveText(/Review 10,004 changes/);
});

test("text fields keep the paste of the browser", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await cell(page, "name 1").click();
  await page.keyboard.press("F2");
  await page.keyboard.press("Control+a");
  await paste(page, "a\tb");
  const input = page.getByRole("textbox", { name: "Edit value" });
  await expect(input).toHaveValue("a\tb");
  await page.keyboard.press("Escape");
  await expect(review(page)).toHaveCount(0);
  await filter(page).click();
  await paste(page, "id = 5");
  await expect(filter(page)).toHaveValue("id = 5");
  await expect(review(page)).toHaveCount(0);
  await expect(said(page)).toHaveText("");
});

test("rows that cannot be edited say why", async ({ workspace: page, backend }) => {
  await run(page, "select 1 as a");
  await cell(page, "1").click();
  await paste(page, "2");
  await expect(alert(page)).toContainText("These rows cannot be edited.");
  await alert(page).getByRole("button", { name: "Dismiss" }).click();
  await open(page, backend, "create table bare(id int); insert into bare values (7)", "bare").catch(() => {});
  await cell(page, "7").click();
  await paste(page, "2");
  await expect(alert(page)).toContainText("no primary key");
});

/** What each type looks like in the most awkward case that needs no setting. */
const TYPES: [string, ...string[]][] = [
  ["int2", "-32768"], ["int8", "9223372036854775807"], ["numeric(30, 9)", "12345678901234567890.123456789"], ["float4", "1.17549435e-38"],
  ["float8", "0.1", "NaN", "-Infinity"], ["money", "-1234.56"], ["bool", "true", "false"], ["char(4)", "a"], ["varchar", " a "],
  ["bytea", "\\xdeadbeef00"], ["date", "0044-03-15 BC", "infinity"], ["time", "10:11:12.123456"], ["timetz", "10:11:12+02"],
  ["timestamp", "2026-12-21 10:11:12.123456"], ["timestamptz", "2026-12-21 10:11:12.123456+05:30"], ["interval", "-1 year 2 days 03:04:05.6"],
  ["uuid", "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"], ["json", '{"a":  "it\'s \\\\ \\"quoted\\""}'], ["jsonb", '{"a": [1, null, "\\t"]}'],
  ["xml", "<a b=\"c\">d</a>"], ["inet", "192.168.1.5/24"], ["cidr", "::1/128"], ["macaddr", "08:00:2b:01:02:03"], ["bit(3)", "101"],
  ["varbit", "10101"], ["point", "(1.5,-2)"], ["polygon", "((0,0),(1,1),(1,0))"], ["int4range", "[1,5)"], ["tsvector", "'a':1 'b c':2"],
  ["tsquery", "'a' & !'b'"], ["int[]", "{{1,2},{3,NULL}}"], ["text[]", '{"a,b",NULL,"c\\"d","NULL",""}'], ["mood", "so \"so\""],
  ["pair", '(1,"a, ""b""")'], ["positive", "3"], ["oid", "4294967295"], ["name", "n"], ['"char"', "c"], ["text", "", "NULL", "\\N", '"', "5\"", "a\tb", "a\nb", "\n", " é 😀 ", "\\n"],
];
const quote = (text: string) => `'${text.replaceAll("'", "''")}'`;

for (const how of ["with the cells of our own copy", "from the text alone"]) {
  test(`every type is copied into another table and stays the same, ${how}`, async ({ workspace: page, backend }) => {
    const own = how.startsWith("with");
    const types: typeof TYPES = [
      ...TYPES,
      ["text", "y".repeat(20_000), "long\n".repeat(3_000)],
      // A text on the clipboard does not tell these line breaks from others.
      ...(own ? [["text", "a\rb", "a\r\nb", "\r\n", "\r"] as [string, ...string[]]] : []),
    ];
    const columns = types.map(([type], i) => `c${i} ${type}`).join();
    const height = Math.max(...types.map((type) => type.length)) - 1;
    // The first row has NULL everywhere.
    const rows = Array.from({ length: height + 1 }, (_, r) =>
      `(${[r, ...types.map((type) => (r && type[r] !== undefined ? quote(type[r]!) : "null"))].join()})`);
    await open(page, backend, `create type mood as enum ('ok', 'so "so"'); create type pair as (a int, b text); create domain positive as int check (value > 0);
      create table source(id int primary key, ${columns}); create table target(id int primary key, ${columns});
      insert into source values ${rows.join()}`, "source");
    await at(page, 0, 0).click();
    await page.keyboard.press("Control+End");
    await page.keyboard.press("Control+Shift+Home");
    await put(page, "before");
    await page.keyboard.press("Control+c");
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).not.toBe("before");
    if (!own) await page.reload();
    await treeItem(page, "target").click();
    await expect(page.getByText("No rows to show.")).toBeVisible();
    await grid(page).focus();
    await page.keyboard.press("Control+v");
    await expect(said(page)).toHaveText(`${((height + 1) * (types.length + 1)).toLocaleString("en")} cells pasted.`);
    await apply(page);
    expect(await backend.sql(`select s.id, s::text, t::text from source s full join target t using (id) where s::text is distinct from t::text`)).toEqual([]);
    expect(await backend.sql("select count(*) from target")).toEqual([[String(height + 1)]]);
  });
}

test("the menu pastes, and says what to press where the browser refuses", async ({ workspace: page, backend, context }) => {
  await open(page, backend);
  await put(page, "x");
  await cell(page, "name 1").click({ button: "right" });
  await menuItem(page, "Paste").click();
  await expect(cell(page, "x")).toBeVisible();
  await expect(grid(page)).toBeFocused();

  await context.clearPermissions();
  await cell(page, "name 2").click({ button: "right" });
  await menuItem(page, "Paste").click();
  await expect(alert(page)).toContainText("Nothing was pasted, because the browser does not let Rustgres read the clipboard. Select the cell and press Ctrl+V.");
  await expect(review(page)).toHaveText(/Review 1 change/);
  await cell(page, "name 2").click();
  await page.keyboard.press("Control+v");
  await expect(cell(page, "x")).toHaveCount(2);
});
