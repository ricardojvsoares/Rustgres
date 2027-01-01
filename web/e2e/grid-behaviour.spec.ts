import type { Page } from "@playwright/test";
import { expect, test, type Backend } from "./fixtures";
import { button, cell, cells, editor, menuItem, run, setting, status, treeItem } from "./helpers";
import { gate } from "./importing";

// What the grid does with keys, the mouse, scrolling and the focus, as a user notices it.

const grid = (page: Page) => page.getByRole("grid");
const active = (page: Page) => page.locator("[role=gridcell].active");
const selected = (page: Page) => page.locator("[role=gridcell][aria-selected=true]");
const header = (page: Page, name: RegExp) => page.getByRole("columnheader", { name });
const rowHeader = (page: Page, name: string) => page.getByRole("rowheader", { name, exact: true });
const input = (page: Page) => page.getByRole("textbox", { name: "Edit value" });
const review = (page: Page) => page.getByRole("button", { name: /^Review/ });
const NUMBERS = "select g as a, g * 10 as b, 'x' || g as c from generate_series(1, 200) g";
const MANY = "select g as n, 'row ' || g as label from generate_series(1, 3000) g";

const copied = (page: Page) => page.evaluate(async () => (await navigator.clipboard.readText()).replaceAll("\r\n", "\n"));
const items = async (page: Page) => (await page.getByRole("menuitem").locator(".label").allTextContents()).map((text) => text.trim());
const texts = async (page: Page) => (await selected(page).allTextContents()).map((text) => text.trim());
const width = async (page: Page, name: RegExp) => (await header(page, name).boundingBox())!.width;

/** The cell that a screen reader is told about has to be the one that looks active. */
async function announced(page: Page) {
  const id = await grid(page).getAttribute("aria-activedescendant");
  return page.locator(`[id="${id}"]`);
}

/** Keeps pages of rows back until the returned function is called. */
async function holdRows(page: Page) {
  let release = () => {};
  const held = new Promise<void>((done) => (release = done));
  await page.route(/\/rows\?/, async (route) => {
    await held;
    await route.continue();
  });
  return release;
}

/** Moves the edge of a column's heading. */
async function resize(page: Page, name: RegExp, by: number) {
  const handle = (await header(page, name).locator(".resize").boundingBox())!;
  await page.mouse.move(handle.x + 3, handle.y + 5);
  await page.mouse.down();
  await page.mouse.move(handle.x + 3 + by, handle.y + 5);
  await page.mouse.up();
}

const PEOPLE = `create table people(id int primary key, twice int generated always as (id * 2) stored, name text, email text);
  insert into people(id, name, email) select g, 'name ' || g, 'mail ' || g from generate_series(1, 5) g`;

async function openTable(page: Page, backend: Backend, script = PEOPLE, name = "people") {
  await backend.sql(script);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, name).click();
  await expect(cells(page).first()).toBeVisible();
}

test("the keys stop at the edges, and Shift extends the selection", async ({ workspace: page }) => {
  await run(page, NUMBERS);
  await cell(page, "1").click();
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("ArrowLeft");
  await expect(active(page)).toHaveText("1");
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("Shift+ArrowRight");
  expect(await texts(page)).toEqual(["1", "10", "2", "20"]);
  await expect(active(page)).toHaveText("20");
  await page.keyboard.press("Shift+End");
  expect(await texts(page)).toEqual(["1", "10", "x1", "2", "20", "x2"]);
  await page.keyboard.press("Shift+Home");
  expect(await texts(page)).toEqual(["1", "2"]);
  await page.keyboard.press("ArrowRight");
  expect(await texts(page)).toEqual(["20"]);
  await page.keyboard.press("Control+Shift+Home");
  expect(await texts(page)).toEqual(["1", "10", "2", "20"]);
  // The way to the end takes the selection along, instead of extending it.
  await page.keyboard.press("Control+Shift+End");
  await expect(active(page)).toHaveText("x200");
  expect(await texts(page)).toEqual(["x200"]);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowRight");
  await expect(active(page)).toHaveText("x200");
  await page.keyboard.press("Shift+PageUp");
  expect((await texts(page)).length).toBeGreaterThan(5);
  await expect(active(page)).toBeInViewport();
});

test("keys that mean nothing here are left to the browser", async ({ workspace: page }) => {
  await run(page, NUMBERS);
  await cell(page, "1").click();
  await page.evaluate(() => {
    const kept: string[] = [];
    window.addEventListener("keydown", (event) => event.defaultPrevented || kept.push(event.key));
    Object.assign(window, { kept });
  });
  for (const key of ["a", "F2", "Delete", "Control+Backspace", "ArrowDown", "Shift+Tab"]) await page.keyboard.press(key);
  expect(await page.evaluate(() => (window as unknown as { kept: string[] }).kept)).toEqual(
    ["a", "F2", "Delete", "Control", "Backspace", "Shift", "Tab"]);
  await expect(grid(page)).not.toBeFocused();
  await expect(input(page)).toHaveCount(0);
});

test("the active cell is announced and brought into view", async ({ workspace: page }) => {
  await run(page, `select ${Array.from({ length: 40 }, (_, i) => `'value ${i}' as column_${i}`).join(", ")} from generate_series(1, 100)`);
  await expect(grid(page)).toHaveAttribute("aria-rowcount", "101");
  await expect(grid(page)).toHaveAttribute("aria-colcount", "41");
  await cell(page, "value 0").first().click();
  for (let i = 0; i < 15; i++) await page.keyboard.press("ArrowRight");
  await expect(active(page)).toHaveText("value 15");
  await expect(active(page)).toBeInViewport({ ratio: 1 });
  await expect(await announced(page)).toHaveText("value 15");
  await expect(active(page)).toHaveAttribute("aria-colindex", "17");
  const label = (await header(page, /^column_15/).boundingBox())!;
  const place = (await active(page).boundingBox())!;
  expect(Math.abs(label.x - place.x)).toBeLessThan(1);
  for (let i = 0; i < 14; i++) await page.keyboard.press("ArrowLeft");
  // Not behind the row numbers, which stay in place.
  const numbers = (await rowHeader(page, "1").boundingBox())!;
  await expect.poll(async () => (await active(page).boundingBox())!.x).toBeGreaterThanOrEqual(numbers.x + numbers.width - 1);
  for (let i = 0; i < 60; i++) await page.keyboard.press("ArrowDown");
  await expect(active(page)).toBeInViewport({ ratio: 1 });
  await expect(await announced(page)).toHaveClass(/active/);
  await expect(page.locator("[role=row]", { has: active(page) })).toHaveAttribute("aria-rowindex", "62");
});

test("a result without rows has no active cell", async ({ workspace: page }) => {
  await run(page, "select 1 as a where false");
  await grid(page).focus();
  await expect(grid(page)).not.toHaveAttribute("aria-activedescendant", /.*/);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Control+c");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("the mouse selects by dragging, with Shift and by row numbers", async ({ workspace: page }) => {
  await run(page, NUMBERS);
  await cell(page, "x1").hover();
  await page.mouse.down();
  await cell(page, "30").hover();
  await page.mouse.up();
  expect(await texts(page)).toEqual(["10", "x1", "20", "x2", "30", "x3"]);
  await cell(page, "4").hover();
  expect(await texts(page)).toHaveLength(6);
  await cell(page, "2").click();
  await cell(page, "30").click({ modifiers: ["Shift"] });
  expect(await texts(page)).toEqual(["2", "20", "3", "30"]);
  await expect(active(page)).toHaveText("30");
  await rowHeader(page, "2").click();
  expect(await texts(page)).toEqual(["2", "20", "x2"]);
  await rowHeader(page, "4").click({ modifiers: ["Shift"] });
  expect(await texts(page)).toEqual(["2", "20", "x2", "3", "30", "x3", "4", "40", "x4"]);
  await expect(grid(page)).toBeFocused();
});

test("the menu acts on the selection, and gives the focus back", async ({ workspace: page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await run(page, NUMBERS);
  await cell(page, "2").click();
  await cell(page, "30").click({ modifiers: ["Shift"] });
  await cell(page, "20").click({ button: "right" });
  expect(await texts(page)).toEqual(["2", "20", "3", "30"]);
  expect(await items(page)).toEqual(
    ["Copy cells", "Copy rows", "Copy rows with headers", "Copy as CSV", "Copy as JSON", "Export selection…", "View value", "Sort ascending", "Sort descending", "Filter by this value"]);
  await menuItem(page, "Copy cells").click();
  await expect.poll(() => copied(page)).toBe("2\t20\n3\t30");
  await expect(grid(page)).toBeFocused();
  await cell(page, "x5").click({ button: "right" });
  await expect(menuItem(page, "Copy cell")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(grid(page)).toBeFocused();
  expect(await texts(page)).toEqual(["x5"]);

  // With the keyboard, the menu opens at the cell.
  await page.keyboard.press("Shift+F10");
  const place = (await active(page).boundingBox())!;
  const menu = (await page.getByRole("menu", { name: "c" }).boundingBox())!;
  expect(menu.x).toBeGreaterThanOrEqual(place.x - 1);
  expect(menu.x).toBeLessThan(place.x + place.width);
  await page.keyboard.press("Escape");
  await page.keyboard.press("ContextMenu");
  await expect(page.getByRole("menu", { name: "c" })).toBeVisible();
  await menuItem(page, "View value").click();
  await expect(page.getByRole("dialog", { name: "Value of c" })).toContainText("x5");
  await button(page, "Close").click();
  await expect(grid(page)).toBeFocused();
});

test("the keyboard sorts, and the same direction again takes it back", async ({ workspace: page }) => {
  await run(page, NUMBERS);
  await cell(page, "20").click();
  await page.keyboard.press("Alt+ArrowDown");
  await expect(header(page, /^b/)).toHaveAttribute("aria-sort", "descending");
  await expect(cells(page).first()).toHaveText("200");
  // The new rows begin with the first cell.
  await expect(active(page)).toHaveText("200");
  await cell(page, "2000").click();
  await page.keyboard.press("Alt+ArrowDown");
  await expect(header(page, /^b/)).not.toHaveAttribute("aria-sort", /.+/);
  await expect(cells(page).first()).toHaveText("1");
  await cell(page, "20").click();
  await page.keyboard.press("Alt+ArrowUp");
  await expect(header(page, /^b/)).toHaveAttribute("aria-sort", "ascending");
});

test("a table without columns has nothing to sort by, and can still be filtered", async ({ workspace: page, backend }) => {
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await backend.sql("create table bare(); insert into bare default values; insert into bare default values");
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "bare").click();
  await expect(rowHeader(page, "2")).toBeVisible();
  // Only the one above the row numbers.
  await expect(page.getByRole("columnheader")).toHaveCount(1);
  let read = 0;
  page.on("request", (request) => void (request.url().endsWith("/table") && read++));
  await grid(page).focus();
  await page.keyboard.press("Alt+ArrowUp");
  await page.keyboard.press("Alt+ArrowDown");
  for (const direction of ["ascending", "descending"]) {
    await page.keyboard.press("Control+k");
    await page.keyboard.type(`sort column ${direction}`);
    await page.keyboard.press("Enter");
    await expect(page.getByRole("dialog")).toHaveCount(0);
  }
  await page.getByRole("textbox", { name: "Filter rows" }).fill("false");
  await page.keyboard.press("Enter");
  await expect(page.getByText("No rows to show.")).toBeVisible();
  // Nothing before the filter read the rows again.
  expect(read).toBe(1);
  await expect(page.getByRole("alert")).toHaveCount(0);
  expect(errors).toEqual([]);
});

test("a table is sorted by the keyboard and the menu", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "name 1").click();
  await page.keyboard.press("Alt+ArrowDown");
  await expect(header(page, /^name/)).toHaveAttribute("aria-sort", "descending");
  await expect(cells(page).first()).toHaveText("5");
  await cell(page, "name 1").click();
  await page.keyboard.press("Alt+ArrowDown");
  await expect(header(page, /^name/)).not.toHaveAttribute("aria-sort", /.+/);
  await expect(cells(page).first()).toHaveText("1");
  await cell(page, "mail 1").click({ button: "right" });
  await menuItem(page, "Sort ascending").click();
  await expect(header(page, /^email/)).toHaveAttribute("aria-sort", "ascending");
});

test("dragging an edge changes only the width, which a sort of a query keeps", async ({ workspace: page }) => {
  await run(page, NUMBERS);
  const [first, second] = [await width(page, /^a/), await width(page, /^b/)];
  await resize(page, /^a/, 50);
  expect(await width(page, /^a/)).toBeCloseTo(first + 50, 0);
  expect(await width(page, /^b/)).toBeCloseTo(second, 0);
  await expect(header(page, /^a/)).not.toHaveAttribute("aria-sort", /.+/);
  await resize(page, /^a/, -1000);
  expect(await width(page, /^a/)).toBeCloseTo(40, 0);
  await resize(page, /^a/, 160);
  await header(page, /^b/).click();
  await expect(header(page, /^b/)).toHaveAttribute("aria-sort", "ascending");
  expect(await width(page, /^a/)).toBeCloseTo(200, 0);
});

test("widths follow the first rows as they arrive", async ({ workspace: page }) => {
  // A slow network, on which the wide row and the end arrive when the test says so.
  const [wide, end] = [gate(), gate()];
  await page.exposeFunction("until", (part: "wide" | "end") => (part === "wide" ? wide : end).opened);
  await page.evaluate(() => {
    const { until } = window as unknown as { until(part: "wide" | "end"): Promise<void> };
    const real = window.fetch;
    window.fetch = async (input, init) => {
      const reply = await real(input, init);
      if (!String(input).endsWith("/run")) return reply;
      const text = await reply.text();
      const wide = text.indexOf('["ww');
      const end = text.indexOf("\n", wide) + 1;
      const bytes = (from: number, to?: number) => new TextEncoder().encode(text.slice(from, to));
      const body = new ReadableStream({
        async start(stream) {
          stream.enqueue(bytes(0, wide));
          await until("wide");
          stream.enqueue(bytes(wide, end));
          await until("end");
          stream.enqueue(bytes(end));
          stream.close();
        },
      });
      return new Response(body, reply);
    };
  });
  await editor(page).fill("select case g when 6 then repeat('w', 40) else 'w' end as a from generate_series(1, 6) g");
  await page.keyboard.press("Control+Enter");
  await expect(cells(page).first()).toBeVisible();
  expect(await width(page, /^a/)).toBeLessThan(150);
  wide.open();
  await expect(cell(page, "w".repeat(40))).toBeVisible();
  await expect.poll(() => width(page, /^a/)).toBeGreaterThan(300);
  await expect(status(page)).toContainText("Running");
  end.open();
  await expect(status(page)).toContainText(" ms");
});

test("each tab and each result keeps its cursor, place and widths", async ({ workspace: page }) => {
  await run(page, MANY);
  await resize(page, /^label/, 30);
  const kept = await width(page, /^label/);
  await grid(page).hover();
  await page.mouse.wheel(0, 2800);
  await cell(page, "row 105").click();
  const place = (await active(page).boundingBox())!;
  await button(page, "New tab").click();
  await run(page, "select 'one' as a; select 'two' as a, 'more' as b");
  await expect(active(page)).toHaveText("two");
  await cell(page, "more").click();
  await page.getByRole("tab", { name: "Result 1" }).click();
  await expect(active(page)).toHaveText("one");
  await page.getByRole("tab", { name: "Result 2" }).click();
  await expect(active(page)).toHaveText("more");
  await page.getByRole("tab", { name: "query1" }).click();
  await expect(active(page)).toHaveText("row 105");
  expect(Math.abs((await active(page).boundingBox())!.y - place.y)).toBeLessThan(2);
  expect(await width(page, /^label/)).toBeCloseTo(kept, 0);
  // The buttons act on the grid that is shown now.
  await button(page, "Next page").click();
  await expect(cell(page, "row 201")).toBeInViewport();
  await expect(active(page)).toHaveText("row 201");
});

test("another row height keeps the first row in view", async ({ workspace: page }) => {
  await run(page, MANY);
  await grid(page).hover();
  await page.mouse.wheel(0, 28 * 300);
  await expect(cell(page, "row 301")).toBeInViewport();
  const head = (await header(page, /^n/).boundingBox())!;
  const below = async () => (await cell(page, "row 301").boundingBox())!.y - head.y - head.height;
  await expect.poll(below).toBeLessThan(3);
  await setting(page, "General", (dialog) => dialog.getByRole("radio", { name: "Compact" }).check());
  await expect.poll(async () => (await cell(page, "row 301").boundingBox())!.height).toBeLessThan(25);
  await expect.poll(async () => Math.abs(await below())).toBeLessThan(3);
});

test("rows that were never on screen are copied too, up to a limit", async ({ workspace: page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await run(page, "select g as n from generate_series(1, 10001) g");
  await cell(page, "2").click();
  await button(page, "Go to end").click();
  await expect(cell(page, "10001")).toBeVisible();
  await page.keyboard.press("Shift+Control+Home");
  await page.keyboard.press("Control+c");
  await expect(page.getByRole("alert")).toContainText("Copy up to 10,000 rows at a time");
  await grid(page).focus();
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("Control+c");
  const all = Array.from({ length: 10_000 }, (_, i) => String(i + 2)).join("\n");
  await expect.poll(async () => (await copied(page)) === all).toBe(true);
});

test("a copy that waits for its rows ends with the result", async ({ workspace: page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await run(page, MANY);
  await page.evaluate(() => navigator.clipboard.writeText("before"));
  const release = await holdRows(page);
  await cell(page, "1").click();
  await page.keyboard.press("Control+End");
  await expect(page.locator("[role=row][aria-rowindex='3001']")).toBeInViewport();
  await page.keyboard.press("Control+c");
  await button(page, "New tab").click();
  await expect(grid(page)).toHaveCount(0);
  release();
  await expect(page.getByRole("alert")).toContainText("Nothing was copied, because you left these rows meanwhile.");
  expect(await copied(page)).toBe("before");
});

test("the keys of the editor move on, and the focus stays in the grid", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "name 1").click();
  await page.keyboard.press("F2");
  await expect(input(page)).toHaveValue("name 1");
  await page.keyboard.press("Tab");
  await expect(active(page)).toHaveText("mail 1");
  await expect(grid(page)).toBeFocused();
  await page.keyboard.type("n");
  await expect(input(page)).toHaveValue("n");
  await page.keyboard.press("Shift+Tab");
  await expect(cell(page, "n")).toHaveClass(/changed/);
  await expect(active(page)).toHaveText("name 1");
  await page.keyboard.type("dropped");
  await page.keyboard.press("Escape");
  await expect(input(page)).toHaveCount(0);
  await expect(active(page)).toHaveText("name 1");
  // In the last row, Enter stays.
  await cell(page, "name 5").click();
  await page.keyboard.type("last");
  await page.keyboard.press("Enter");
  await expect(active(page)).toHaveText("last");
  await expect(grid(page)).toBeFocused();
  await page.keyboard.press("Space");
  await expect(page.getByRole("dialog", { name: "Value of name" })).toContainText("last");
  await page.keyboard.press("Escape");
  await expect(grid(page)).toBeFocused();
  await expect(review(page)).toHaveText("Review 2 changes");
});

test("a click elsewhere keeps what was typed", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "name 2").click();
  await page.keyboard.type("typed");
  await cell(page, "mail 4").click();
  await expect(cell(page, "typed")).toHaveClass(/changed/);
  await expect(active(page)).toHaveText("mail 4");
  await expect(grid(page)).toBeFocused();
  await page.keyboard.type("more");
  await page.getByRole("textbox", { name: "Filter rows" }).click();
  await expect(cell(page, "more")).toHaveClass(/changed/);
});

test("marking text with the mouse leaves the editor in its cell", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "name 2").dblclick();
  const from = (await input(page).boundingBox())!;
  const below = (await cell(page, "mail 4").boundingBox())!;
  // Nothing is marked any more. What is marked would be dragged away as a whole.
  await page.mouse.click(from.x + 40, from.y + from.height / 2);
  await expect.poll(() => input(page).evaluate((area: HTMLTextAreaElement) => area.selectionEnd - area.selectionStart)).toBe(0);
  await page.mouse.down();
  // The hand slips out of the editor, over cells of other rows and columns.
  await page.mouse.move(below.x + 10, below.y + 10, { steps: 8 });
  await page.mouse.up();
  await expect(input(page)).toBeFocused();
  await expect(rowHeader(page, "2").locator("..").locator(".active")).toHaveCount(1);
  await input(page).fill("typed");
  await page.keyboard.press("Enter");
  await expect(cell(page, "typed")).toHaveClass(/changed/);
  await expect(cell(page, "name 2")).toHaveCount(0);
  await review(page).click();
  const statements = page.getByRole("region", { name: "Review" });
  await expect(statements).toContainText(`SET "name" = 'typed' WHERE "id" = '2'`);
});

test("the editor lies over its cell, also after scrolling", async ({ workspace: page, backend }) => {
  await openTable(page, backend, `create table long(id int primary key, note text);
    insert into long select g, 'note ' || g from generate_series(1, 2000) g`, "long");
  await grid(page).hover();
  await page.mouse.wheel(0, 28 * 700 + 11);
  await cell(page, "note 706").dblclick();
  await expect(input(page)).toHaveValue("note 706");
  const place = (await active(page).boundingBox())!;
  const over = (await input(page).boundingBox())!;
  expect(Math.abs(place.x - over.x)).toBeLessThan(2);
  expect(Math.abs(place.y - over.y)).toBeLessThan(2);
  await page.keyboard.press("Escape");
  await expect(active(page)).toHaveText("note 706");
});

test("what cannot be edited says so or does nothing", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "10").click();
  await page.keyboard.type("7");
  await expect(page.getByRole("alert")).toContainText("Postgres sets the column twice itself.");
  await expect(input(page)).toHaveCount(0);
  await button(page, "Dismiss").click();
  await cell(page, "name 3").click();
  await page.keyboard.press("Control+Delete");
  await expect(rowHeader(page, "deleted")).toHaveCount(1);
  await expect(grid(page)).toBeFocused();
  await page.keyboard.press("F2");
  await expect(input(page)).toHaveCount(0);
  await expect(page.getByRole("alert")).toHaveCount(0);
  await expect(page.getByRole("row", { name: /name 3/ })).toHaveClass(/removed/);
});

test("new rows come first and start at the first column that can be written", async ({ workspace: page, backend }) => {
  await openTable(page, backend, `create table notes(id int generated always as identity primary key, body text);
    insert into notes(body) values ('stored 1'), ('stored 2')`, "notes");
  await cell(page, "stored 2").click();
  await button(page, "Add row").click();
  await expect(rowHeader(page, "new")).toHaveCount(1);
  await expect(active(page)).toHaveText("default");
  await expect(active(page)).toHaveAttribute("aria-colindex", "3");
  await expect(grid(page)).toBeFocused();
  await expect(await announced(page)).toHaveText("default");
  await page.keyboard.type("fresh");
  await page.keyboard.press("Enter");
  // In a new row, Enter stays.
  await expect(active(page)).toHaveText("fresh");
  await button(page, "Add row").click();
  await expect(rowHeader(page, "new")).toHaveCount(2);
  await expect(active(page)).toHaveText("default");
  await expect(page.getByRole("row").nth(1)).toContainText("fresh");
  // The stored rows keep their numbers.
  await expect(page.getByRole("row", { name: /stored 1/ }).getByRole("rowheader")).toHaveText("1");
  await cell(page, "stored 1").dblclick();
  await expect(input(page)).toHaveValue("stored 1");
  await input(page).fill("changed");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("row", { name: /changed/ }).getByRole("rowheader")).toHaveText("edited");
  await expect(active(page)).toHaveText("stored 2");
  await button(page, "Review 3 changes").click();
  await expect(page.getByRole("region", { name: "Review" })).toContainText(`"body" = 'changed'`);
});

test("rows are deleted and set to NULL together, new ones as well", async ({ workspace: page, backend, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await openTable(page, backend);
  await button(page, "Add row").click();
  await page.keyboard.type("9");
  await page.keyboard.press("Enter");
  await rowHeader(page, "new").click();
  await rowHeader(page, "2").click({ modifiers: ["Shift"] });
  await page.keyboard.press("Control+c");
  await expect.poll(() => copied(page)).toBe("9\t\t\t\n1\t2\tname 1\tmail 1\n2\t4\tname 2\tmail 2");
  await page.keyboard.press("Control+Delete");
  await expect(rowHeader(page, "new")).toHaveCount(0);
  await expect(rowHeader(page, "deleted")).toHaveCount(2);
  await expect(review(page)).toHaveText("Review 2 changes");
  await cell(page, "name 3").click();
  await cell(page, "mail 4").click({ modifiers: ["Shift"] });
  await page.keyboard.press("Control+Backspace");
  await expect(cell(page, "NULL")).toHaveCount(4);
  await expect(grid(page)).toBeFocused();
  await cell(page, "NULL").first().click({ button: "right" });
  expect(await items(page)).toEqual(
    ["Copy cells", "Copy rows", "Copy rows with headers", "Copy as CSV", "Copy as JSON", "Copy as INSERT", "Export selection…", "View value", "Sort ascending", "Sort descending", "Edit value", "Paste", "Fill down", "Set all selected cells…", "Set NULL", "Duplicate rows", "Delete row"]);
  await menuItem(page, "Delete row").click();
  await expect(rowHeader(page, "deleted")).toHaveCount(4);
});

test("a row that could not be loaded stops a change of all, and says so", async ({ workspace: page, backend }) => {
  await openTable(page, backend, "create table long(id int primary key, note text); insert into long select g, 'n' from generate_series(1, 2000) g", "long");
  await cell(page, "1").click();
  await button(page, "Go to end").click();
  await expect(cell(page, "2000")).toBeVisible();
  await page.route(/\/rows\?/, (route) => route.abort());
  await page.keyboard.press("Control+Shift+Home");
  await page.keyboard.press("Control+Delete");
  await expect(page.getByRole("alert")).toBeVisible();
  await expect(review(page)).toHaveCount(0);
});

test("the grid is there again after reconnecting", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "name 2").click();
  await backend.sql("create table naps(seconds int); insert into naps values (30)");
  await page.getByRole("textbox", { name: "Filter rows" }).fill("pg_sleep((select seconds from naps)) is not null");
  await page.keyboard.press("Enter");
  await expect(status(page)).toContainText("Running");
  await backend.sql(
    "select pg_terminate_backend(pid) from pg_stat_activity where datname = current_database() and pid <> pg_backend_pid()",
  );
  await backend.sql("update naps set seconds = 0");
  await button(page, "Reconnect").click();
  await expect(cell(page, "name 2")).toBeVisible();
  await expect(active(page)).toHaveText("1");
  await cell(page, "name 2").click();
  await page.keyboard.type("again");
  await page.keyboard.press("Enter");
  await expect(cell(page, "again")).toHaveClass(/changed/);
});
