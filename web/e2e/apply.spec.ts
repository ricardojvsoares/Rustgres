import type { Page } from "@playwright/test";
import { expect, PASSWORD, test, type Backend } from "./fixtures";
import { applied, button, cell, cells, command, status, treeItem } from "./helpers";
import { ended, give, importButton, reviewButton as reviewImport, screen as importScreen } from "./importing";

// Applying ends in one of three ways: everything is saved, nothing is, or nobody knows. The page says which.

const grid = (page: Page) => page.getByRole("grid");
const alert = (page: Page) => page.getByRole("alert");
const dialog = (page: Page) => page.getByRole("dialog");
const input = (page: Page) => page.getByRole("textbox", { name: "Edit value" });
const review = (page: Page) => page.getByRole("region", { name: "Review" });
const reviewButton = (page: Page) => page.getByRole("button", { name: /^Review/ });
const apply = (page: Page) => page.getByRole("button", { name: /^Apply/ });
const statements = (page: Page) => review(page).getByRole("listitem");

const APPLY = "**/edits/apply";
const STOPPED = "Stopped. Nothing was applied.";
const TWICE = "Look into the table before you apply again. Otherwise the new rows could be there twice.";

const PEOPLE = `create table people(id int primary key, name text);
  insert into people select g, 'name ' || g from generate_series(1, 5) g;`;
/** Each statement then takes a minute, unless it is stopped. */
const SLOW = `create function slow() returns trigger language plpgsql as $$ begin perform pg_sleep(60); return new; end $$;
  create trigger slow before update on people for each row execute function slow();`;

async function open(page: Page, backend: Backend, script = PEOPLE, name = "people") {
  await backend.sql(script);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, name).click();
  await expect(cells(page).first()).toBeVisible();
}

async function change(page: Page, from: string, to: string) {
  await cell(page, from).dblclick();
  await input(page).fill(to);
  await page.keyboard.press("Enter");
}

async function addRow(page: Page, id: string) {
  await button(page, "Add row").click();
  await page.keyboard.type(id);
  await page.keyboard.press("Enter");
}

const names = async (backend: Backend) => (await backend.sql("select name from people order by id")).flat();
const UNCHANGED = [1, 2, 3, 4, 5].map((n) => `name ${n}`);

/** Opens a table where applying takes long, and begins to apply one change. */
async function applying(page: Page, backend: Backend) {
  await open(page, backend, PEOPLE + SLOW);
  await change(page, "name 2", "new");
  await reviewButton(page).click();
  await apply(page).click();
  await expect(apply(page)).toHaveText("Applying…");
  await expect.poll(() => backend.sql("select count(*) from pg_stat_activity where datname = current_database() and query like 'UPDATE%'")).toEqual([["1"]]);
}

test("applying can be stopped", async ({ workspace: page, backend }) => {
  await applying(page, backend);
  await expect(status(page)).toContainText("Applying…");
  await page.getByRole("button", { name: /^Stop/ }).click();
  await expect(alert(page)).toHaveText(STOPPED);
  await expect(status(page)).not.toContainText("Applying…");
  await expect(apply(page)).toHaveText("Apply");
  await expect(apply(page)).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(apply(page)).toHaveText("Applying…");
  await expect(alert(page)).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(alert(page)).toHaveText(STOPPED);
  await expect(apply(page)).toBeFocused();
  // No statement is to blame.
  await expect(review(page).locator(".failed")).toHaveCount(0);
  await button(page, "Back to rows").click();
  await expect(cell(page, "new")).toHaveClass(/changed/);
  expect(await names(backend)).toEqual(UNCHANGED);
});

test("nothing can be changed while changes are applied", async ({ workspace: page, backend }) => {
  await applying(page, backend);
  await expect(button(page, "Back to rows")).toBeDisabled();
  await button(page, "Back to rows").click({ force: true });
  await expect(review(page)).toBeVisible();
  // Another tab, or the details of the table, is no way around it.
  await page.getByRole("tab", { name: "Details" }).click();
  await page.getByRole("tab", { name: "Data" }).click();
  await expect(button(page, "Back to rows")).toBeDisabled();
  await page.getByRole("tab", { name: "query1" }).click();
  await page.getByRole("tab", { name: "people" }).click();
  await expect(button(page, "Back to rows")).toBeDisabled();
  await page.keyboard.press("Escape");
  await expect(alert(page)).toHaveText(STOPPED);
  await expect(button(page, "Back to rows")).toBeEnabled();
});

test("changes that were saved before they could be stopped are not called undone", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 2", "new");
  await reviewButton(page).click();
  let release = () => {};
  const held = new Promise<void>((done) => (release = done));
  await page.route(APPLY, async (route) => {
    const response = await route.fetch();
    await held;
    await route.fulfill({ response });
  });
  await apply(page).click();
  await expect.poll(() => names(backend)).toContain("new");
  const asked = page.waitForRequest("**/cancel");
  await page.getByRole("button", { name: /^Stop/ }).click();
  await asked;
  release();
  await applied(page);
  await expect(alert(page)).toContainText("The changes to people were applied before they could be stopped.");
  await expect(cell(page, "new")).toBeVisible();
  await expect(cell(page, "new")).not.toHaveClass(/changed/);
  await expect(reviewButton(page)).toHaveCount(0);
});

test("a table that is closed is not changed any more", async ({ workspace: page, backend }) => {
  await open(page, backend, PEOPLE + SLOW);
  await change(page, "name 2", "new");
  await change(page, "name 3", "too");
  await reviewButton(page).click();
  // The server has not begun when the tab is closed.
  let release = () => {};
  const held = new Promise<void>((done) => (release = done));
  await page.route(APPLY, async (route) => {
    await held;
    await route.continue();
  });
  const sent: string[] = [];
  page.on("request", (request) => sent.push(`${request.method()} ${new URL(request.url()).pathname.split("/").at(-1)}`));
  await apply(page).click();
  await button(page, "Close people").click();
  await expect(dialog(page)).toContainText("Stop applying 2 changes?");
  await expect(dialog(page)).toContainText("Closing the tab stops this and drops 2 changes to people, unless Postgres has saved them by then.");
  await button(page, "Stop and discard").click();
  await expect(page.getByRole("tab", { name: "people" })).toHaveCount(0);
  await expect.poll(() => sent.filter((request) => request === "POST cancel").length).toBeGreaterThan(1);
  const deleted = page.waitForRequest((request) => request.method() === "DELETE");
  expect(sent.some((request) => request.startsWith("DELETE"))).toBe(false);
  release();
  await deleted;
  expect(await names(backend)).toEqual(UNCHANGED);
  await expect(alert(page)).toHaveCount(0);
});

test("the end of changes is told although their tab was closed", async ({ workspace: page, backend }) => {
  for (const [answer, text] of [
    [204, "The changes to people were applied before they could be stopped."],
    [504, "Nobody knows whether the changes to people were applied. Look into the table."],
  ] as const) {
    if (answer === 204) await open(page, backend);
    else await treeItem(page, "people").click();
    await change(page, "name 2", "new");
    await reviewButton(page).click();
    let release = () => {};
    const held = new Promise<void>((done) => (release = done));
    await page.route(APPLY, async (route) => {
      await held;
      await route.fulfill({ status: answer });
    });
    await apply(page).click();
    await button(page, "Close people").click();
    await button(page, "Stop and discard").click();
    const deleted = page.waitForResponse((response) => response.request().method() === "DELETE");
    // Its rows are not read any more, which would open the session again.
    let read = false;
    page.on("request", (request) => void (read ||= request.url().endsWith("/table")));
    release();
    await (await deleted).finished();
    await expect(alert(page)).toContainText(text);
    expect(read).toBe(false);
    await button(page, "Dismiss").click();
    await page.unroute(APPLY);
  }
});

test("reading the rows again stops applying", async ({ workspace: page, backend }) => {
  await applying(page, backend);
  await command(page, "Reload rows");
  await expect(dialog(page)).toContainText("Loading the rows again stops this");
  await button(page, "Cancel").click();
  await expect(apply(page)).toHaveText("Applying…");
  await command(page, "Reload rows");
  await button(page, "Stop and discard").click();
  await expect(cell(page, "name 2")).toBeVisible();
  await expect(reviewButton(page)).toHaveCount(0);
  expect(await names(backend)).toEqual(UNCHANGED);
  await expect(grid(page)).toBeFocused();
});

test("reading the rows again goes on when the changes were saved meanwhile", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 2", "new");
  await reviewButton(page).click();
  let release = () => {};
  const held = new Promise<void>((done) => (release = done));
  await page.route(APPLY, async (route) => {
    const response = await route.fetch();
    await held;
    await route.fulfill({ response });
  });
  await apply(page).click();
  await expect.poll(() => names(backend)).toContain("new");
  await command(page, "Reload rows");
  const asked = page.waitForRequest("**/cancel");
  await button(page, "Stop and discard").click();
  await asked;
  release();
  await expect(alert(page)).toContainText("were applied before they could be stopped");
  await expect(cell(page, "new")).not.toHaveClass(/changed/);
  await expect(status(page)).toContainText("5 rows");
});

test("logging out stops applying", async ({ workspace: page, backend }) => {
  await applying(page, backend);
  await command(page, "Log out");
  await expect(dialog(page)).toContainText("Logging out stops this");
  await button(page, "Stop and discard").click();
  await expect(page.getByLabel("Password")).toBeVisible();
  const busy = "select count(*) from pg_stat_activity where datname = current_database() and query like 'UPDATE%' and state <> 'idle'";
  expect(await backend.sql(busy)).toEqual([["0"]]);
  expect(await names(backend)).toEqual(UNCHANGED);
});

test("deleting the connection stops applying", async ({ workspace: page, backend }) => {
  await applying(page, backend);
  await command(page, "Delete connection");
  await expect(dialog(page)).toContainText("It also stops applying changes to people.");
  const order: string[] = [];
  page.on("request", (request) => order.push(`${request.method()} ${new URL(request.url()).pathname}`));
  await dialog(page).getByRole("button", { name: "Delete connection" }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect.poll(() => order.some((request) => request.startsWith("DELETE"))).toBe(true);
  // While the server deletes a connection, it could begin to apply.
  expect(order[0]).toMatch(/^POST .*\/cancel$/);
  expect(await names(backend)).toEqual(UNCHANGED);
});

test("nobody is told that nothing was applied when nobody knows", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await addRow(page, "9");
  const kind = { message: "connection closed", detail: null, hint: null, sqlstate: null, position: null, kind: "connection" };
  const lost = { status: 422, json: { error: { code: "apply_unknown", message: kind.message, pg: kind }, index: null } };
  const ends = [
    { answer: lost, text: "The connection was lost while Postgres was saving, so the changes may be in the table or not. (connection closed)" },
    { answer: { status: 504, body: "<html>" }, text: "Rustgres did not say how this ended, so the changes may be in the table or not. (The request failed (504).)" },
    { answer: undefined, text: "Rustgres did not say how this ended, so the changes may be in the table or not. (Rustgres is not answering." },
  ];
  await reviewButton(page).click();
  for (const { answer, text } of ends) {
    await page.route(APPLY, (route) => (answer ? route.fulfill(answer) : route.abort()));
    await apply(page).click();
    await expect(alert(page)).toContainText(text);
    await expect(alert(page)).toContainText(TWICE);
    await expect(button(page, "Reconnect")).toHaveCount(0);
    // Enter must not apply twice.
    await expect(button(page, "Reload rows")).toBeFocused();
    await expect(button(page, "Reload rows")).toHaveClass(/primary/);
    await expect(apply(page)).not.toHaveClass(/primary/);
    await page.unroute(APPLY);
  }
  // Who went on elsewhere stays there.
  await page.route(APPLY, async (route) => {
    await page.getByRole("tree").focus();
    await route.fulfill({ status: 504 });
  });
  await apply(page).click();
  await expect(alert(page)).toContainText("(504)");
  await expect(page.getByRole("tree")).toBeFocused();
  await page.unroute(APPLY);
  // It is said for as long as it is so.
  await button(page, "Back to rows").click();
  await expect(cell(page, "9")).toBeVisible();
  const bar = page.getByRole("status").filter({ hasText: "may be in the table already" });
  await expect(bar.getByRole("button", { name: "Reload rows" })).toBeVisible();
  await reviewButton(page).click();
  await expect(alert(page)).toContainText(TWICE);
  await expect(button(page, "Reload rows")).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(dialog(page)).toContainText("drops 1 change to people that may not be saved");
  await button(page, "Discard changes").click();
  await applied(page);
  await expect(cell(page, "9")).toHaveCount(0);
  await expect(bar).toHaveCount(0);
});

test("a refusal leaves nothing open", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await addRow(page, "9");
  await reviewButton(page).click();
  // Such as a proxy with a limit of its own.
  await page.route(APPLY, (route) => route.fulfill({ status: 413 }));
  await apply(page).click();
  await expect(alert(page)).toContainText("The request failed (413).");
  await expect(alert(page)).not.toContainText("may be in the table");
  await expect(button(page, "Reload rows")).toHaveCount(0);
  await expect(apply(page)).toHaveClass(/primary/);
  await expect(apply(page)).toBeFocused();
});

test("a changed row keeps new ones from being added twice", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await addRow(page, "9");
  await change(page, "name 2", "new");
  await reviewButton(page).click();
  // Rustgres has applied it, but the answer gets lost.
  await page.route(APPLY, async (route) => {
    await route.fetch();
    await route.fulfill({ status: 504 });
  }, { times: 1 });
  await apply(page).click();
  await expect(alert(page)).toContainText("so the changes may be in the table or not");
  await expect(alert(page)).not.toContainText("twice");
  await apply(page).click();
  await expect(alert(page).filter({ hasText: "changed, deleted or moved after you read it" })).toBeVisible();
  // The refusal is about this attempt only.
  await expect(alert(page).filter({ hasText: "An earlier attempt is still open. Rustgres did not say" })).toBeVisible();
  await expect(button(page, "Reload rows")).toBeFocused();
  expect(await backend.sql("select count(*) from people")).toEqual([["6"]]);
  // Without that row, nothing would keep them away.
  await button(page, "Back to rows").click();
  await cell(page, "new").click();
  await button(page, "Undo change").click();
  await reviewButton(page).click();
  await expect(alert(page)).toContainText(TWICE);
  // Without new rows, nothing could be there twice.
  await button(page, "Back to rows").click();
  await cell(page, "9").click();
  await button(page, "Undo change").click();
  await change(page, "name 3", "other");
  await reviewButton(page).click();
  await expect(alert(page)).toContainText("so the changes may be in the table or not");
  await expect(alert(page)).not.toContainText("twice");
});

test("Apply connects again by itself, and the changes stay", async ({ workspace: page, backend }) => {
  await applying(page, backend);
  await backend.sql("select pg_terminate_backend(pid) from pg_stat_activity where datname = current_database() and query like 'UPDATE%'");
  await expect(alert(page)).toContainText("terminating connection");
  await expect(button(page, "Reconnect")).toHaveCount(0);
  await expect(review(page).locator(".failed")).toHaveCount(0);
  await expect(apply(page)).toBeFocused();
  await backend.sql("drop trigger slow on people");
  await page.keyboard.press("Enter");
  await applied(page);
  expect(await names(backend)).toContain("new");
});

test("Apply has the focus after a failure, and a key that is held presses it once", async ({ workspace: page, backend }) => {
  await open(page, backend, "create table people(id int primary key, name text check (name <> 'bad')); insert into people values (1, 'one'), (2, 'two')");
  await change(page, "one", "bad");
  await change(page, "two", "new");
  await reviewButton(page).click();
  let asked = 0;
  page.on("request", (request) => void (request.url().endsWith("/edits/apply") && asked++));
  await expect(apply(page)).toBeFocused();
  await page.keyboard.down("Enter");
  await expect(alert(page)).toContainText("violates check constraint");
  await expect(apply(page)).toBeFocused();
  for (let i = 0; i < 5; i++) await page.keyboard.down("Enter");
  await page.keyboard.up("Enter");
  await expect(statements(page).and(page.locator(".failed"))).toContainText("'bad'");
  expect(asked).toBe(1);
  await page.keyboard.press("Enter");
  await expect.poll(() => asked).toBe(2);
  await expect(apply(page)).toHaveText("Apply");

  // Who went on elsewhere stays there.
  await page.route(APPLY, async (route) => {
    await page.getByRole("tree").focus();
    await route.continue();
  });
  await page.keyboard.press("Enter");
  await expect.poll(() => asked).toBe(3);
  await expect(apply(page)).toHaveText("Apply");
  await expect(page.getByRole("tree").locator(":focus").or(page.locator("[role=tree]:focus"))).toHaveCount(1);
});

test("a key that is held on Review does not apply what nobody has read", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 2", "new");
  await reviewButton(page).focus();
  await page.keyboard.down("Enter");
  await expect(apply(page)).toBeFocused();
  for (let i = 0; i < 5; i++) await page.keyboard.down("Enter");
  await expect(apply(page)).toHaveText("Apply");
  await expect(review(page)).toBeVisible();
  expect(await names(backend)).toEqual(UNCHANGED);
  await page.keyboard.up("Enter");
  await page.keyboard.press("Enter");
  await applied(page);
  expect(await names(backend)).toContain("new");
});

const MANY = `create table many(note text, id int primary key, check (id <> 7950 or note is not null));
  insert into many select 'note ' || g, g from generate_series(1, 10000) g`;

test("many changes are reviewed in parts", async ({ workspace: page, backend }) => {
  test.setTimeout(60_000);
  await open(page, backend, MANY, "many");
  await cells(page).first().click();
  await page.keyboard.press("Control+End");
  await expect(cell(page, "note 10000")).toBeVisible();
  await page.keyboard.press("Home");
  await page.keyboard.press("Control+Shift+Home");
  await button(page, "Set NULL").click();
  await expect(button(page, "Review 10,000 changes")).toBeVisible();
  await button(page, "Add row").click();
  await button(page, "Review 10,001 changes").click();
  await expect(review(page).getByRole("heading")).toHaveText("Review 10,001 changes 10,000 changed, 1 new");
  const parts = page.getByRole("navigation", { name: "Statements" });
  await expect(parts).toContainText("1 to 200 of 10,001");
  await expect(statements(page)).toHaveCount(200);
  await expect(button(page, "Previous")).toBeDisabled();
  await statements(page).last().scrollIntoViewIfNeeded();
  await expect(statements(page).first()).not.toBeInViewport();
  // By keyboard only.
  await button(page, "Next").focus();
  await page.keyboard.press("Enter");
  await expect(parts).toContainText("201 to 400 of 10,001");
  await expect(statements(page).first()).toContainText(`"id" = '201'`);
  await expect(statements(page).first()).toBeInViewport();
  await expect(button(page, "Next")).toBeFocused();
  await page.keyboard.press("Shift+Tab");
  await page.keyboard.press("Enter");
  await expect(parts).toContainText("1 to 200 of 10,001");
  await expect(button(page, "Previous")).toBeFocused();

  await apply(page).click();
  const failed = review(page).locator(".failed");
  await expect(failed).toContainText(`"id" = '7950'`, { timeout: 30_000 });
  await expect(failed).toBeInViewport();
  await expect(alert(page)).toContainText("violates check constraint");
  await expect(alert(page)).toBeInViewport();
  await expect(apply(page)).toBeInViewport();
  await expect(apply(page)).toBeFocused();
  await expect(parts).toContainText("7,801 to 8,000 of 10,001");
  expect(await backend.sql("select count(*) from many where note is null")).toEqual([["0"]]);
});

test("a few changes have no parts, and the heading counts them", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 2", "new");
  await change(page, "name 3", "too");
  await cell(page, "name 4").click();
  await button(page, "Delete row").click();
  await button(page, "Review 3 changes").click();
  await expect(review(page).getByRole("heading")).toHaveText("Review 3 changes 1 deleted, 2 changed");
  await expect(page.getByRole("navigation", { name: "Statements" })).toHaveCount(0);
  await expect(statements(page)).toHaveCount(3);
});

test("a long statement shows its start, and all of it when asked", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 2", `${"x".repeat(1_000_000)} the end`);
  await reviewButton(page).click();
  await expect(statements(page)).toContainText(`UPDATE "public"."people" SET "name" = 'xxx`);
  await expect(statements(page)).not.toContainText("the end");
  const all = page.getByRole("button", { name: /^Show all 1,000,\d+ characters$/ });
  await expect(all).toHaveAttribute("aria-expanded", "false");
  await all.press("Enter");
  await expect(statements(page)).toContainText(`the end' WHERE "id" = '2'`);
  const start = button(page, "Show only the start");
  await expect(start).toBeFocused();
  await start.press("Enter");
  await expect(statements(page)).not.toContainText("the end");
  await expect(all).toBeFocused();
});

test("the start of a long statement does not end with half a character", async ({ workspace: page, backend }) => {
  await open(page, backend);
  // One of them ends in the middle.
  await change(page, "name 2", "😀".repeat(11_000));
  await change(page, "name 3", `x${"😀".repeat(11_000)}`);
  await reviewButton(page).click();
  for (const i of [0, 1]) {
    await expect(statements(page).nth(i)).toContainText("😀…");
    expect(await statements(page).nth(i).evaluate((item) => item.textContent.isWellFormed())).toBe(true);
  }
});

test("changes that are too large for one request stay, and the page says how large they are", async ({ workspace: page, backend }) => {
  await open(page, backend);
  // Few characters, but three bytes each.
  await change(page, "name 2", "€".repeat(6_000_000));
  let asked = 0;
  page.on("request", (request) => void (request.url().endsWith("/preview") && asked++));
  await reviewButton(page).click();
  await expect(alert(page)).toContainText("These changes take 17.2 MB, but Rustgres accepts up to 16 MB at once. They are still here.");
  expect(asked).toBe(0);
  await expect(button(page, "Review 1 change")).toBeVisible();
});

const EDITS = ["Add row", "Delete row", "Set NULL"];

async function expectEdits(page: Page, usable: boolean[]) {
  for (const [i, name] of EDITS.entries()) {
    if (usable[i]) await expect(button(page, name)).toBeEnabled();
    else await expect(button(page, name)).toBeDisabled();
  }
  await page.keyboard.press("Control+k");
  const options = page.getByRole("listbox").getByRole("option");
  for (const [i, name] of EDITS.entries()) {
    await expect(options.filter({ hasText: name }).first()).toHaveAttribute("aria-disabled", String(!usable[i]));
  }
  await page.keyboard.press("Escape");
}

test("buttons that edit rows are disabled while there are none", async ({ workspace: page, backend }) => {
  await open(page, backend, `${PEOPLE} create table nothing(id int primary key)`);
  await expectEdits(page, [true, true, true]);
  // While the rows are read again.
  let release = () => {};
  const held = new Promise<void>((done) => (release = done));
  await page.route("**/table", async (route) => {
    await held;
    await route.continue();
  });
  await button(page, "Refresh results").click();
  await expect(grid(page)).toHaveCount(0);
  // They do not flicker each time that rows are sorted.
  expect(await button(page, "Add row").evaluate((element) => getComputedStyle(element).opacity)).toBe("1");
  await expectEdits(page, [false, false, false]);
  await expect(button(page, "Add row")).toHaveCSS("opacity", "0.5");
  release();
  await expect(cells(page).first()).toBeVisible();
  await expectEdits(page, [true, true, true]);
  await page.unroute("**/table");

  await page.getByRole("textbox", { name: "Filter rows" }).fill("nope = 1");
  await page.keyboard.press("Enter");
  await expect(alert(page)).toContainText("does not exist");
  await expectEdits(page, [false, false, false]);

  // An empty table can only get rows.
  await treeItem(page, "nothing").click();
  await expect(grid(page)).toBeVisible();
  await expectEdits(page, [true, false, false]);
  await button(page, "Add row").click();
  await expectEdits(page, [true, true, true]);
  await button(page, "Delete row").click();
  await expectEdits(page, [true, false, false]);
  await expect(reviewButton(page)).toHaveCount(0);
});

test("after logging in again, the review is still there", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 2", "new");
  await reviewButton(page).click();
  await page.context().clearCookies();
  await apply(page).click();
  await expect(page.getByLabel("Password")).toBeVisible();
  await page.getByLabel("Password").fill(PASSWORD);
  await button(page, "Log in").click();
  await expect(review(page)).toContainText("'new'");
  // The server refused before it did anything, so nothing is in doubt.
  await expect(button(page, "Reload rows")).toHaveCount(0);
  await apply(page).click();
  await applied(page);
  expect(await names(backend)).toContain("new");
});

/** What Rustgres says when the connection was lost during `COMMIT`. */
const LOST = {
  status: 422,
  json: { error: { code: "apply_unknown", message: "connection closed", pg: { kind: "connection", message: "connection closed" } }, index: null },
};

test("a second unknown end does not make it safe to add a row again", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await addRow(page, "9");
  await reviewButton(page).click();
  // This one is saved, and its answer gets lost.
  await page.route(APPLY, async (route) => {
    await route.fetch();
    await route.fulfill({ status: 504 });
  }, { times: 1 });
  await apply(page).click();
  await expect(alert(page)).toContainText(TWICE);
  await button(page, "Back to rows").click();
  await change(page, "name 2", "new");
  await reviewButton(page).click();
  // This one is not saved.
  await page.route(APPLY, (route) => route.fulfill(LOST), { times: 1 });
  await apply(page).click();
  await expect(alert(page)).toContainText("The connection was lost while Postgres was saving");
  await expect(alert(page)).toContainText(TWICE);
  await expect(button(page, "Reload rows")).toBeFocused();
  expect(await backend.sql("select id from people where name = 'new' or id = 9")).toEqual([["9"]]);
});

test("Enter after a question does not apply again what may be saved", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await addRow(page, "9");
  await reviewButton(page).click();
  let release = () => {};
  const held = new Promise<void>((done) => (release = done));
  let asked = 0;
  await page.route(APPLY, async (route) => {
    asked++;
    await held;
    await route.fulfill(LOST);
  });
  await apply(page).click();
  // The question gives the focus back to "Apply".
  await page.keyboard.press("Alt+w");
  await expect(dialog(page)).toContainText("Stop applying 1 change?");
  release();
  await expect(review(page).getByRole("button", { name: "Reload rows", includeHidden: true })).toBeAttached();
  await page.keyboard.press("Escape");
  await expect(dialog(page)).toHaveCount(0);
  await expect(button(page, "Reload rows")).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(dialog(page)).toContainText("may not be saved");
  expect(asked).toBe(1);
});

test("an unknown end is told when the connection is deleted", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await addRow(page, "9");
  await reviewButton(page).click();
  await page.route(APPLY, (route) => route.fulfill(LOST));
  await apply(page).click();
  await expect(alert(page)).toContainText(TWICE);
  await command(page, "Delete connection");
  await dialog(page).getByRole("button", { name: "Delete connection" }).click();
  await expect(alert(page)).toContainText("Nobody knows whether the changes to people were applied. Look into the table.");
});

test("a server that does not answer keeps nobody from logging out", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await addRow(page, "9");
  await reviewButton(page).click();
  await page.route(APPLY, () => {});
  await page.route("**/cancel", () => {});
  await apply(page).click();
  await command(page, "Log out");
  await button(page, "Stop and discard").click();
  await expect(page.getByLabel("Password")).toBeVisible({ timeout: 10_000 });
  // The login has an alert too, which is empty.
  await expect(alert(page).filter({ hasText: "Nobody knows whether the changes to people were applied. Look into the table." })).toBeVisible();
});

test("a logout that fails leaves the review usable", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await addRow(page, "9");
  await reviewButton(page).click();
  let release = () => {};
  const held = new Promise<void>((done) => (release = done));
  await page.route(APPLY, async (route) => {
    const response = await route.fetch();
    await held;
    await route.fulfill({ response });
  });
  await page.route("**/logout", (route) => route.fulfill({ status: 500, json: { error: { code: "internal", message: "disk full", pg: null } } }));
  await apply(page).click();
  await command(page, "Log out");
  await button(page, "Stop and discard").click();
  release();
  await expect(alert(page)).toContainText("disk full");
  // They were saved, so the rows are read again, and nothing is left that could be applied twice.
  await expect(cell(page, "9")).toBeVisible();
  await expect(reviewButton(page)).toHaveCount(0);
  await expect(review(page)).toHaveCount(0);
  expect((await names(backend)).length).toBe(6);
});

/** Holds the answer to "Review" until the returned function is called. */
async function holdPreview(page: Page) {
  let release = () => {};
  const held = new Promise<void>((done) => (release = done));
  await page.route("**/edits/preview", async (route) => {
    const response = await route.fetch();
    await held;
    await route.fulfill({ response });
  }, { times: 1 });
  return release;
}

test("a review that arrives late does not take away what is edited", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 2", "new");
  const release = await holdPreview(page);
  await reviewButton(page).click();
  await cell(page, "name 3").dblclick();
  await input(page).fill("half");
  release();
  await expect(alert(page)).toContainText("The review was not opened, because more was edited meanwhile. Choose Review again when you are done.");
  await expect(input(page)).toBeFocused();
  await page.keyboard.type(" and half");
  await page.keyboard.press("Enter");
  await reviewButton(page).click();
  await expect(statements(page)).toHaveCount(2);
  await expect(review(page)).toContainText("half and half");
});

test("a review of rows that were read again does not open", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 2", "new");
  const release = await holdPreview(page);
  await reviewButton(page).click();
  await command(page, "Reload rows");
  await button(page, "Discard changes").click();
  await expect(cell(page, "name 2")).toBeVisible();
  const answered = page.waitForResponse("**/edits/preview");
  release();
  await answered;
  await change(page, "name 3", "other");
  await expect(cell(page, "other")).toHaveClass(/changed/);
  await expect(review(page)).toHaveCount(0);
  await expect(alert(page)).toHaveCount(0);
});

/** Each statement then takes a minute, also one that adds a row. */
const SLOW_ROWS = SLOW.replace("before update", "before insert or update");
const NOBODY = "Nobody knows whether the changes to people were applied. Look into the table.";

/** Begins to apply a new row with a request that arrives after `late`, and finds no session then. */
async function arrivingLate(page: Page, backend: Backend, late: () => Promise<unknown>) {
  await open(page, backend, PEOPLE + SLOW_ROWS);
  await addRow(page, "9");
  await reviewButton(page).click();
  const end = { arrived: false, forgotten: 0 };
  page.on("request", (request) => void (request.method() === "DELETE" && /tabs\/[^/]+$/.test(request.url()) && end.forgotten++));
  await page.route(APPLY, async (route) => {
    const tab = route.request().url().split("/").at(-3)!;
    expect((await backend.api.delete(`/api/tabs/${tab}`)).ok()).toBe(true);
    await late();
    end.arrived = true;
    // The page may have given it up by now.
    await route.continue().catch(() => {});
  });
  await apply(page).click();
  return end;
}
const working = (backend: Backend) =>
  backend.sql("select count(*) from pg_stat_activity where datname = current_database() and query like 'INSERT%' and state = 'active'");

test("changes that arrive after their tab was closed are stopped", async ({ workspace: page, backend }) => {
  test.setTimeout(40_000);
  const end = await arrivingLate(page, backend, () => page.waitForTimeout(7_000));
  await page.keyboard.press("Alt+w");
  await button(page, "Stop and discard").click();
  await expect(alert(page)).toContainText(NOBODY, { timeout: 7_000 });
  expect(end).toEqual({ arrived: false, forgotten: 0 });
  await expect(alert(page)).toContainText("The changes to people were not applied.", { timeout: 15_000 });
  await expect(alert(page)).not.toContainText("Nobody knows");
  await expect.poll(() => end).toEqual({ arrived: true, forgotten: 1 });
  expect(await working(backend)).toEqual([["0"]]);
  expect(await names(backend)).toEqual(UNCHANGED);
});

test("changes that are still on their way when the user logs out do not arrive", async ({ workspace: page, backend }) => {
  test.setTimeout(40_000);
  // Not after some seconds, because the page can be slow to give it up.
  const given = page.waitForEvent("requestfailed", (request) => request.url().endsWith("/apply"));
  const end = await arrivingLate(page, backend, () => given);
  await command(page, "Log out");
  await button(page, "Stop and discard").click();
  await given;
  await expect(page.getByLabel("Password")).toBeVisible();
  await expect(alert(page).filter({ hasText: NOBODY })).toBeVisible();
  await expect.poll(() => end.arrived, { timeout: 10_000 }).toBe(true);
  await page.waitForTimeout(1_000);
  expect(await working(backend)).toEqual([["0"]]);
  expect(await names(backend)).toEqual(UNCHANGED);
});

test("a review that arrives late does not take away the filter, or the Enter that was meant for it", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 2", "new");
  const release = await holdPreview(page);
  let applies = 0;
  page.on("request", (request) => void (request.url().endsWith("/apply") && applies++));
  await reviewButton(page).click();
  const filter = page.getByLabel("Filter rows");
  await filter.click();
  await page.keyboard.type("id > 1");
  release();
  await expect(alert(page)).toContainText("The review was not opened, because you are typing in a field that it would replace.");
  await expect(filter).toBeFocused();
  await page.keyboard.type(" and id < 4");
  await page.keyboard.press("Enter");
  await expect(dialog(page)).toContainText("Discard 1 change?");
  await expect(filter).toHaveValue("id > 1 and id < 4");
  expect(applies).toBe(0);
});

test("a review that arrives late does not take a key for Apply", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 2", "new");
  const release = await holdPreview(page);
  let applies = 0;
  page.on("request", (request) => void (request.url().endsWith("/apply") && applies++));
  await reviewButton(page).click();
  await cell(page, "name 4").click();
  release();
  await expect(review(page).getByRole("group", { name: "SQL to run" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(apply(page)).toHaveText("Apply");
  expect(applies).toBe(0);
});

test("a review from the commands opens although the filter had the focus", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 2", "new");
  await page.getByLabel("Filter rows").click();
  await command(page, "Review changes");
  await expect(apply(page)).toBeFocused();
});

for (const [how, path, go] of [
  ["logged out", "**/logout", async (page) => {
    await command(page, "Log out");
    // Of both tables.
    await button(page, "Stop and discard").click();
    await button(page, "Discard changes").click();
  }],
  ["deleted", "**/api/connections/*", async (page) => {
    await command(page, "Delete connection");
    await dialog(page).getByRole("button", { name: "Delete connection" }).click();
  }],
] as [string, string, (page: Page) => Promise<void>][]) {
  test(`nothing is applied in another tab while this one is ${how}, unless that fails`, async ({ workspace: page, backend }) => {
    await applying(page, backend);
    await open(page, backend, "create table pets(id int primary key); insert into pets values (1)", "pets");
    await addRow(page, "9");
    await reviewButton(page).click();
    let fail = () => {};
    const held = new Promise<void>((done) => (fail = done));
    await page.route(path, async (route) => {
      await held;
      await route.fulfill({ status: 500, json: { error: { code: "internal", message: "disk full", pg: null } } });
    });
    const asked = page.waitForRequest((request) => /\/(logout|connections\/[^/]+)$/.test(request.url()));
    await go(page);
    await asked;
    await expect(review(page).getByRole("status")).toContainText("Nothing can be applied now, because ");
    await expect(apply(page)).toHaveAttribute("aria-disabled", "true");
    await apply(page).click({ force: true });
    await expect(apply(page)).toHaveText("Apply");
    // The logout is given up after five seconds, so there is no time for this too.
    if (how === "deleted") {
      await command(page, "Import a file…");
      await give(page, "pets.csv", "id\n2\n");
      await reviewImport(page).click();
      await expect(importScreen(page).getByRole("status").filter({ hasText: "Nothing can be imported now, because " })).toBeVisible();
      await expect(importButton(page)).toHaveAttribute("aria-disabled", "true");
      await importButton(page).click({ force: true });
      await expect(importButton(page)).toBeVisible();
    }

    fail();
    await expect(alert(page)).toContainText("disk full");
    if (how === "deleted") {
      await importButton(page).click();
      await expect(ended(page, "pets has the rows of the file")).toBeVisible();
      await page.getByRole("tab", { name: "pets", exact: true }).click();
    }
    await expect(review(page).getByRole("status")).toBeEmpty();
    await apply(page).click();
    await applied(page);
    expect(await backend.sql("select id from pets order by id")).toEqual(how === "deleted" ? [["1"], ["2"], ["9"]] : [["1"], ["9"]]);
    expect(await names(backend)).toEqual(UNCHANGED);
  });
}

test("the review names the database and the connection", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 2", "new");
  await reviewButton(page).click();
  await expect(review(page)).toContainText(new RegExp(`This is the database ${backend.database} on \\S+:\\d+ as the user postgres, the connection shop\\.`));
});
