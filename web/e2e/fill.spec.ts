import type { Page } from "@playwright/test";
import { expect, test, type Backend } from "./fixtures";
import { applied, button, cell, command, menuItem, run, treeItem } from "./helpers";

// One action on many cells: fill down, set all, set NULL and duplicate. All of it is staged, or nothing is.

const grid = (page: Page) => page.getByRole("grid");
const alert = (page: Page) => page.getByRole("alert");
const said = (page: Page) => page.getByRole("status", { name: "Last action" });
const remark = (page: Page) => page.getByRole("status", { name: "Remark" });
const review = (page: Page) => page.getByRole("button", { name: /^Review/ });
const one = (page: Page) => page.getByRole("textbox", { name: "Edit value" });
const all = (page: Page) => page.getByRole("textbox", { name: "Value for all selected cells" });
/** A cell by its place on screen, counted from 0. */
const at = (page: Page, row: number, column: number) =>
  page.locator(`[role=row][aria-rowindex="${row + 2}"] [role=gridcell][aria-colindex="${column + 2}"]`);

/** Selects from one cell to another, by row and column. The cursor is at the second one. */
async function select(page: Page, from: [number, number], to = from) {
  await at(page, ...from).click();
  if (to !== from) await at(page, ...to).click({ modifiers: ["Shift"] });
}

const PEOPLE = `create table people(id int primary key, name text, email text, twice int generated always as (id * 2) stored);
  insert into people select g, 'name ' || g, 'mail ' || g from generate_series(1, 5) g`;

async function open(page: Page, backend: Backend, script = PEOPLE, name = "people") {
  await backend.sql(script);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, name).click();
  await expect(at(page, 0, 0)).toBeVisible();
  await expect(button(page, "Add row")).toBeEnabled();
}

async function apply(page: Page) {
  await review(page).click();
  await button(page, "Apply").click();
  await applied(page);
}

const people = (backend: Backend) => backend.sql("select name, email from people order by id");

test("Ctrl+D copies the top row to those below", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await select(page, [1, 1], [3, 3]);
  await page.keyboard.press("Control+d");
  await expect(said(page)).toHaveText("4 cells filled.");
  await expect(remark(page)).toContainText("Filled without twice, because Postgres sets this column itself.");
  await expect(grid(page)).toBeFocused();
  await expect(page.locator("[role=gridcell][aria-selected=true]")).toHaveCount(9);
  await expect(review(page)).toHaveText("Review 2 changes");
  await apply(page);
  expect(await people(backend)).toEqual([["name 1", "mail 1"], ["name 2", "mail 2"], ["name 2", "mail 2"], ["name 2", "mail 2"], ["name 5", "mail 5"]]);
  await select(page, [0, 1]);
  await page.keyboard.press("Control+d");
  await expect(alert(page)).toContainText("Nothing was filled. Select the row to copy and the rows below it.");
});

test("Ctrl+D stays with the browser where nothing can be filled", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await page.evaluate(() => {
    const taken: boolean[] = [];
    Object.assign(window, { taken });
    addEventListener("keydown", (event) => {
      if (event.key.toLowerCase() !== "d" || !event.ctrlKey) return;
      taken.push(event.defaultPrevented);
      // The browser would open its own window for a bookmark.
      event.preventDefault();
    });
  });
  const taken = () => page.evaluate(() => (window as unknown as { taken: boolean[] }).taken.splice(0));
  await select(page, [0, 1], [1, 1]);
  await page.keyboard.press("Control+Shift+D");
  expect(await taken()).toEqual([false]);
  await expect(review(page)).toHaveCount(0);
  await page.keyboard.press("Control+d");
  expect(await taken()).toEqual([true]);
  await expect(review(page)).toHaveText("Review 1 change");
  await page.getByRole("textbox", { name: "Filter rows" }).click();
  await page.keyboard.press("Control+d");
  expect(await taken()).toEqual([false]);
  await page.getByRole("tab", { name: "query1" }).click();
  await run(page, "select generate_series(1, 3) as a");
  await cell(page, "1").click();
  await page.keyboard.press("Control+d");
  expect(await taken()).toEqual([false]);
});

test("every value is filled down as it is", async ({ workspace: page, backend }) => {
  const columns = ["long text", "breaks text", "none text default 'x'", "empty text", "bytes bytea", "at timestamptz", "list text[]"];
  await open(page, backend, `create table kinds(id int primary key, ${columns.join()});
    insert into kinds values (1, repeat('é', 200000), E'a\\rb\\r\\nc\\n', null, '', '\\xdeadbeef', '2026-12-31 10:11:12.123456+05:30', '{a,"b,c",NULL}');
    insert into kinds(id) select g from generate_series(2, 4) g`, "kinds");
  await at(page, 0, 1).click();
  await page.keyboard.press("Shift+End");
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("Control+d");
  await expect(said(page)).toHaveText("14 cells filled.");
  await apply(page);
  const same = "select count(*) from kinds a join kinds b on b.id = 1 and a.id in (2, 3) where to_jsonb(a) - 'id' = to_jsonb(b) - 'id'";
  expect(await backend.sql(same)).toEqual([["2"]]);
  expect(await backend.sql("select none, long is null from kinds where id = 4")).toEqual([["x", "t"]]);
});

test("values that the page holds only in part are filled and duplicated whole", async ({ workspace: page, backend }) => {
  const asked: unknown[] = [];
  page.on("request", (request) => void (request.url().endsWith("/cells") && asked.push(request.postDataJSON())));
  // A page brings values whole until it has 1 MB. The first column uses that up.
  await open(page, backend, `create table parts(id serial primary key, pad text, a text, b bytea);
    insert into parts(pad, a, b) values (repeat('x', 1040000), repeat('é\r\n', 30000) || 'end', decode(repeat('00ff', 30000) || '07', 'hex')), (null, null, null), (null, null, null)`, "parts");
  await select(page, [0, 2], [1, 3]);
  await page.keyboard.press("Control+d");
  await expect(said(page)).toHaveText("2 cells filled.");
  expect(asked).toEqual([{ cells: [{ row: 0, columns: [2, 3] }] }]);
  await select(page, [0, 2]);
  await command(page, "Duplicate rows");
  await expect(said(page)).toHaveText("1 row duplicated.");
  await apply(page);
  const same = "count(*), count(distinct a), min(length(a)), max(right(a, 3)), count(distinct b), min(length(b)), max(length(pad))";
  expect(await backend.sql(`select ${same} from parts where a is not null`)).toEqual([["3", "1", "90003", "end", "1", "60001", "1040000"]]);
});

test("an input method keeps its keys, and on a Mac Cmd+Enter writes to all cells", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await select(page, [0, 1], [2, 1]);
  await page.keyboard.press("F2");
  await page.keyboard.press("Control+a");
  const method = await page.context().newCDPSession(page);
  await method.send("Input.imeSetComposition", { text: "に", selectionStart: 1, selectionEnd: 1 });
  // These choose among what the input method offers.
  for (const key of ["Enter", "Tab", "Escape"]) {
    for (const ctrlKey of [false, true]) {
      const isTaken = await one(page).evaluate((area, init) => !area.dispatchEvent(new KeyboardEvent("keydown", { ...init, isComposing: true, bubbles: true, cancelable: true })), { key, ctrlKey });
      expect(isTaken).toBe(false);
      await expect(one(page)).toBeFocused();
    }
  }
  await expect(review(page)).toHaveCount(0);
  await method.send("Input.insertText", { text: "日" });
  await page.keyboard.press("Meta+Enter");
  await expect(said(page)).toHaveText("3 cells changed.");
  await expect(cell(page, "日")).toHaveCount(3);
});

test("marking text with the mouse leaves the editor for all cells as it is", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await select(page, [0, 1], [2, 1]);
  await command(page, "Set all selected cells");
  const from = (await all(page).boundingBox())!;
  const below = (await at(page, 4, 2).boundingBox())!;
  // Nothing is marked any more. What is marked would be dragged away as a whole.
  await page.mouse.click(from.x + 30, from.y + from.height / 2);
  await expect.poll(() => all(page).evaluate((area: HTMLTextAreaElement) => area.selectionEnd - area.selectionStart)).toBe(0);
  await page.mouse.down();
  await page.mouse.move(below.x + 10, below.y + 10, { steps: 8 });
  await page.mouse.up();
  await expect(all(page)).toBeFocused();
  await expect(page.getByText("3 cells", { exact: true })).toBeVisible();
  await expect(page.locator("[role=gridcell][aria-selected=true]")).toHaveCount(3);
  await all(page).fill("typed");
  await page.keyboard.press("Enter");
  await expect(said(page)).toHaveText("3 cells changed.");
  await apply(page);
  expect(await people(backend)).toEqual([["typed", "mail 1"], ["typed", "mail 2"], ["typed", "mail 3"], ["name 4", "mail 4"], ["name 5", "mail 5"]]);
});

test("Ctrl+Enter writes what is typed to all selected cells, and Enter to one", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await select(page, [0, 1], [2, 2]);
  await page.keyboard.type("new");
  await page.keyboard.press("Control+Enter");
  await expect(said(page)).toHaveText("6 cells changed.");
  await expect(cell(page, "new")).toHaveCount(6);
  await expect(grid(page)).toBeFocused();
  await expect(page.locator("[role=gridcell][aria-selected=true]")).toHaveCount(6);
  await page.keyboard.type("one");
  await page.keyboard.press("Enter");
  await expect(cell(page, "one")).toHaveCount(1);
  await expect(cell(page, "new")).toHaveCount(5);
  await apply(page);
  expect(await people(backend)).toEqual([["new", "new"], ["new", "new"], ["new", "one"], ["name 4", "mail 4"], ["name 5", "mail 5"]]);
});

test("a value that nobody touched can be written to all cells, NULL included", async ({ workspace: page, backend }) => {
  await open(page, backend, `${PEOPLE}; update people set name = E'two\\r\\nlines' where id = 3; update people set email = null where id = 3`);
  await select(page, [0, 1], [2, 1]);
  await page.keyboard.press("F2");
  await expect(one(page)).toBeVisible();
  await page.keyboard.press("Control+Enter");
  await expect(said(page)).toHaveText("3 cells changed.");
  await select(page, [0, 2], [2, 2]);
  await page.keyboard.press("F2");
  await expect(one(page)).toBeVisible();
  await page.keyboard.press("Control+Enter");
  await expect(cell(page, "NULL")).toHaveCount(3);
  await apply(page);
  expect((await people(backend)).slice(0, 3)).toEqual(Array(3).fill(["two\r\nlines", null]));
});

test("the menu opens an editor for all selected cells", async ({ workspace: page, backend }) => {
  await open(page, backend);
  const openAll = async () => {
    await at(page, 1, 1).click({ button: "right" });
    await menuItem(page, "Set all selected cells…").click();
    await expect(all(page)).toBeFocused();
  };
  await select(page, [0, 1], [2, 1]);
  await openAll();
  await expect(all(page)).toHaveValue("name 3");
  await page.keyboard.type("x");
  await page.keyboard.press("Escape");
  await expect(review(page)).toHaveCount(0);
  await expect(grid(page)).toBeFocused();

  // Who leaves it without a change has not asked for one.
  await openAll();
  await at(page, 4, 2).click();
  await expect(all(page)).toHaveCount(0);
  await expect(review(page)).toHaveCount(0);

  for (const [leave, focused] of [
    [() => page.keyboard.press("Enter"), true],
    [() => page.keyboard.press("Tab"), true],
    [() => at(page, 4, 2).click(), true],
    [() => page.getByRole("textbox", { name: "Filter rows" }).click(), false],
  ] as const) {
    await select(page, [0, 1], [2, 1]);
    await openAll();
    const value = `x${Math.random()}`;
    await page.keyboard.type(value);
    await leave();
    await expect(cell(page, value)).toHaveCount(3);
    if (focused) await expect(grid(page)).toBeFocused();
    else await expect(page.getByRole("textbox", { name: "Filter rows" })).toBeFocused();
  }

  // With one cell there is nothing to choose.
  await at(page, 4, 2).click({ button: "right" });
  await expect(menuItem(page, "Set all selected cells…")).toHaveAttribute("aria-disabled", "true");
  await expect(menuItem(page, "Fill down")).toHaveAttribute("aria-disabled", "true");
  await expect(menuItem(page, "Duplicate row")).toBeVisible();
});

test("a value that is too much for all cells stays in the editor", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await select(page, [0, 1], [4, 1]);
  await page.keyboard.press("F2");
  const long = "x".repeat(800_001);
  await one(page).fill(long);
  await page.keyboard.press("Control+Enter");
  await expect(alert(page)).toContainText("Change up to 4 million characters at a time. These are 4,000,005. For more, use SQL.");
  // It was meant for all cells, and still is.
  await expect(all(page)).toHaveValue(long);
  await expect(all(page)).toBeFocused();
  await expect(review(page)).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(review(page)).toHaveCount(0);
});

test("a refused value is still for all cells, and keeps its line endings", async ({ workspace: page, backend }) => {
  await open(page, backend, "create table notes(id int primary key, note text); insert into notes select g, E'one\\r\\ntwo' from generate_series(1, 5) g", "notes");
  await select(page, [0, 1], [4, 1]);
  await at(page, 0, 1).click({ button: "right" });
  await menuItem(page, "Set all selected cells…").click();
  await all(page).fill(`${"x".repeat(800_001)}\nlast`);
  await page.keyboard.press("Enter");
  await expect(alert(page)).toContainText("Change up to 4 million characters at a time.");
  await expect(all(page)).toBeFocused();
  // Who presses another cell does not lose the text, and neither the cursor nor what is selected moves.
  for (const press of [() => at(page, 0, 0).click(), () => page.getByRole("rowheader", { name: "1", exact: true }).click(), () => at(page, 0, 0).click({ button: "right" })]) {
    await press();
    await expect(all(page)).toBeFocused();
    await expect(all(page)).toHaveValue(/last$/);
    await expect(page.locator("[role=gridcell][aria-selected=true]")).toHaveCount(5);
  }
  await expect(page.getByRole("menu")).toHaveCount(0);
  await expect(review(page)).toHaveCount(0);
  await all(page).fill("first\nlast");
  // Leaving the editor writes what was typed, as from the first one.
  await at(page, 2, 0).click();
  await expect(said(page)).toHaveText("5 cells changed.");
  // The old refusal would look as if it were about this.
  await expect(alert(page)).toHaveCount(0);
  await apply(page);
  expect(await backend.sql("select distinct note from notes")).toEqual([["first\r\nlast"]]);
});

test("the editor for all cells says how many they are", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await select(page, [0, 1], [2, 2]);
  await page.keyboard.press("F2");
  await expect(one(page)).toHaveAccessibleDescription(/^Enter keeps the value/);
  await page.keyboard.press("Escape");
  await command(page, "Set all selected cells");
  await expect(all(page)).toHaveAccessibleDescription(/^Enter sets all 6 selected cells/);
  await expect(page.getByText("6 cells", { exact: true })).toBeVisible();
  // It lies beside the text, and not over it.
  await all(page).fill("a value that is longer than its column is wide");
  const [count, text] = [await page.getByText("6 cells", { exact: true }).boundingBox(), await all(page).evaluate((area) => {
    const { right } = area.getBoundingClientRect();
    return right - parseFloat(getComputedStyle(area).paddingRight);
  })];
  expect(count!.x).toBeGreaterThanOrEqual(text);
});

test("the commands act on the selection", async ({ workspace: page, backend }) => {
  await open(page, backend, `${PEOPLE}; create table nothing(id int primary key)`);
  await select(page, [0, 2], [1, 2]);
  await command(page, "Fill down");
  await expect(cell(page, "mail 1")).toHaveCount(2);
  await expect(grid(page)).toBeFocused();
  await command(page, "Set all selected cells");
  await expect(all(page)).toBeFocused();
  await page.keyboard.type("both");
  await page.keyboard.press("Enter");
  await expect(cell(page, "both")).toHaveCount(2);
  await command(page, "Duplicate rows");
  await expect(page.getByRole("rowheader", { name: "new" })).toHaveCount(2);
  await treeItem(page, "nothing").click();
  await expect(page.getByText("No rows to show.")).toBeVisible();
  await page.keyboard.press("Control+k");
  for (const name of ["Fill down", "Set all selected cells", "Duplicate rows"]) {
    await expect(page.getByRole("listbox").getByRole("option").filter({ hasText: name })).toHaveAttribute("aria-disabled", "true");
  }
});

test("NULL leaves out what Postgres fills in, and the rest is saved", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await select(page, [0, 1], [1, 3]);
  await page.keyboard.press("Control+Backspace");
  await expect(said(page)).toHaveText("4 cells changed.");
  await expect(remark(page)).toContainText("Changed without twice, because Postgres sets this column itself.");
  await apply(page);
  expect((await people(backend)).slice(0, 3)).toEqual([[null, null], [null, null], ["name 3", "mail 3"]]);
});

test("duplicated rows can be saved when Postgres makes their key", async ({ workspace: page, backend }) => {
  const keys = ["int generated by default as identity", "int generated always as identity", "serial", "uuid default gen_random_uuid()"];
  for (const [i, key] of keys.entries()) {
    await open(page, backend, `create table t${i}(id ${key} primary key, a text default 'x', b text, c int generated always as (1) stored);
      insert into t${i}(a, b) values (null, repeat('long ', 5000)), ('', 'two')`, `t${i}`);
    await select(page, [0, 1], [1, 1]);
    await at(page, 0, 1).click({ button: "right" });
    await menuItem(page, "Duplicate rows").click();
    await expect(said(page)).toHaveText("2 rows duplicated.");
    await expect(at(page, 0, 0)).toHaveText("default");
    await expect(at(page, 0, 0)).toHaveClass(/active/);
    await expect(page.locator("[role=gridcell][aria-selected=true]")).toHaveCount(8);
    await apply(page);
    expect(await backend.sql(`select count(*), count(distinct id), a, length(b) from t${i} group by a, b order by a nulls first`), key)
      .toEqual([["2", "2", null, "25000"], ["2", "2", "", "3"]]);
  }
});

test("a key that was copied has to be changed first", async ({ workspace: page, backend }) => {
  await open(page, backend, `create table prices(shop text, nr int, price numeric, primary key (shop, nr));
    insert into prices values ('a', 1, 1.50)`, "prices");
  await at(page, 0, 2).click();
  await command(page, "Duplicate rows");
  await expect(remark(page)).toContainText("Change shop or nr in the new row before you apply, because two rows cannot have the same key.");
  await review(page).click();
  await button(page, "Apply").click();
  await expect(alert(page)).toContainText("duplicate key value");
  await button(page, "Back to rows").click();
  await at(page, 0, 1).dblclick();
  await one(page).fill("2");
  await page.keyboard.press("Enter");
  await apply(page);
  expect(await backend.sql("select * from prices order by nr")).toEqual([["a", "1", "1.50"], ["a", "2", "1.50"]]);
});

test("a part of a key is left to Postgres only when it makes another value each time", async ({ workspace: page, backend }) => {
  await open(page, backend, `create table offices(region text default 'eu', day date default current_date, nr int, name text, primary key (region, day, nr));
    insert into offices values ('us', '2020-01-01', 5, 'of us')`, "offices");
  await at(page, 0, 3).click();
  await command(page, "Duplicate rows");
  await expect(remark(page)).toContainText("Change region or day or nr in the new row before you apply");
  await at(page, 0, 2).dblclick();
  await one(page).fill("6");
  await page.keyboard.press("Enter");
  await apply(page);
  expect(await backend.sql("select * from offices order by nr")).toEqual([["us", "2020-01-01", "5", "of us"], ["us", "2020-01-01", "6", "of us"]]);

  await open(page, backend, `create sequence counter start 100; create domain counted as int default nextval('counter');
    create table parts(region text default 'eu', nr counted, name text, primary key (region, nr)); insert into parts values ('us', 5, 'of us')`, "parts");
  await at(page, 0, 2).click();
  await command(page, "Duplicate rows");
  await expect(remark(page)).toContainText("Of the key, region is copied, and Postgres makes nr.");
  await apply(page);
  expect(await backend.sql("select * from parts order by nr")).toEqual([["us", "5", "of us"], ["us", "100", "of us"]]);

  // Nobody has said that this function gives the same value each time, so the tenant becomes another one.
  await open(page, backend, `create function own_tenant() returns int language sql as 'select 7';
    create table notes(tenant int default own_tenant(), id uuid default gen_random_uuid(), name text, primary key (tenant, id));
    insert into notes values (1, '00000000-0000-0000-0000-000000000001', 'of 1')`, "notes");
  await at(page, 0, 2).click();
  await command(page, "Duplicate rows");
  await expect(remark(page)).toContainText("Of the key, Postgres makes tenant and id.");
  await apply(page);
  expect(await backend.sql("select tenant, name from notes order by tenant")).toEqual([["1", "of 1"], ["7", "of 1"]]);
});

test("the whole menu can be reached in a small window", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await page.setViewportSize({ width: 800, height: 420 });
  await select(page, [0, 1]);
  await page.keyboard.press("Shift+F10");
  // The mouse still rests where the menu is now, and must not take the focus from the keys.
  await expect(menuItem(page, "Copy cell")).toBeFocused();
  await page.keyboard.press("End");
  await expect(menuItem(page, "Delete row")).toBeFocused();
  await expect(menuItem(page, "Delete row")).toBeInViewport({ ratio: 1 });
  await menuItem(page, "Duplicate row").hover();
  await expect(menuItem(page, "Duplicate row")).toBeFocused();
});

const MANY = "create table many(id int primary key, name text); insert into many select g, 'name ' || g from generate_series(1, 2000) g";

/** Holds what is asked for until `go` is called. */
async function hold(page: Page, url: RegExp) {
  let go = () => {};
  const open = new Promise<void>((done) => (go = done));
  await page.route(url, async (route) => {
    await open;
    await route.continue().catch(() => {});
  });
  return { asked: page.waitForRequest(url), go };
}

test("who goes on while the last row is looked for stays there", async ({ workspace: page, backend }) => {
  await open(page, backend, MANY, "many");
  await select(page, [0, 1]);
  const { asked, go } = await hold(page, /\/count/);
  const counted = page.waitForResponse(/\/count/);
  await page.keyboard.press("Control+End");
  await asked;
  await select(page, [3, 1]);
  go();
  await (await counted).finished();
  // The number of rows is known now, so the jump is over.
  await expect(grid(page)).toHaveAttribute("aria-rowcount", "2001");
  await page.keyboard.type("mine");
  await page.keyboard.press("Enter");
  await apply(page);
  expect(await backend.sql("select id from many where name = 'mine'")).toEqual([["4"]]);
  await select(page, [0, 1]);
  await page.keyboard.press("Control+End");
  await expect(page.locator("[role=row][aria-rowindex='2001']")).toBeInViewport();
});

test("who goes on while rows are duplicated changes only their own cell", async ({ workspace: page, backend }) => {
  await open(page, backend, `create table many(id int generated by default as identity primary key, name text);
    insert into many(name) select 'name ' || g from generate_series(1, 2000) g order by g`, "many");
  await select(page, [0, 1]);
  await page.keyboard.press("Control+End");
  await expect(cell(page, "name 2000")).toBeVisible();
  // The rows between the first and the last ones are not here yet.
  const { asked, go } = await hold(page, /\/rows\?/);
  await page.keyboard.press("Control+Shift+Home");
  await command(page, "Duplicate rows");
  await asked;
  await at(page, 5, 1).click();
  go();
  await expect(said(page)).toHaveText("2,000 rows duplicated.");
  await expect(page.locator("[role=gridcell][aria-selected=true]")).toHaveCount(1);
  await page.keyboard.type("mine");
  await page.keyboard.press("Enter");
  await apply(page);
  expect(await backend.sql("select count(*), min(id) filter (where name = 'mine'), count(*) filter (where name = 'mine') from many")).toEqual([["4000", "6", "1"]]);
});

test("nothing is filled when one of the cells was changed meanwhile", async ({ workspace: page, backend }) => {
  await open(page, backend, MANY, "many");
  await select(page, [0, 1]);
  await page.keyboard.press("Control+End");
  await expect(cell(page, "name 2000")).toBeVisible();
  const { asked, go } = await hold(page, /\/rows\?/);
  await page.keyboard.press("Control+Shift+Home");
  await page.keyboard.press("Control+d");
  await asked;
  await at(page, 5, 1).click();
  await page.keyboard.type("mine");
  await page.keyboard.press("Enter");
  go();
  await expect(alert(page)).toContainText("Nothing was filled, because you changed one of these cells meanwhile.");
  await apply(page);
  expect(await backend.sql("select id, name from many where name not like 'name %' or name = 'name 1'")).toEqual([["1", "name 1"], ["6", "mine"]]);
});

test("closing the tab while the last row is looked for says nothing afterwards", async ({ workspace: page, backend }) => {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await open(page, backend, MANY, "many");
  await select(page, [0, 1]);
  const { asked, go } = await hold(page, /\/count/);
  await page.keyboard.press("Control+End");
  await asked;
  const closed = page.waitForResponse((response) => response.request().method() === "DELETE");
  await page.keyboard.press("Alt+w");
  await closed;
  go();
  await page.unrouteAll({ behavior: "wait" });
  await page.waitForTimeout(300);
  await expect(alert(page)).toHaveCount(0);
  expect(errors).toEqual([]);
});
