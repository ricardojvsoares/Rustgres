import { readFile } from "node:fs/promises";
import type { Page } from "@playwright/test";
import { HELD, expect, test } from "./fixtures";
import { button, cell, command, editor, exportPanel, expire, run, setting, status, treeItem } from "./helpers";

/** What the browser saves when this is done. */
async function saved(page: Page, act: () => Promise<unknown>) {
  const waiting = page.waitForEvent("download");
  await act();
  const download = await waiting;
  return { name: download.suggestedFilename(), text: await readFile(await download.path(), "utf8") };
}

async function save(page: Page, format: string) {
  // A tab exports one file at a time.
  await expect(status(page)).not.toContainText("Exporting");
  return saved(page, () => command(page, `Export ${format}`));
}

/** The files that the page has the browser save. */
function watchFiles(page: Page) {
  const files: string[] = [];
  page.on("request", (request) => /exports\/[^/]+\/file$/.test(request.url()) && files.push(request.url()));
  page.on("download", (download) => files.push(download.url()));
  return files;
}

/** Holds back what the server says about an export, and returns what lets it go. */
async function holdCheck(page: Page) {
  let arrive = () => {};
  const held = new Promise<void>((resolve) => (arrive = resolve));
  let asked = () => {};
  const waiting = new Promise<void>((resolve) => (asked = resolve));
  await page.route("**/results/*/exports", async (route) => {
    const response = await route.fetch();
    asked();
    await held;
    // The page may have dropped the request.
    await route.fulfill({ response }).catch(() => {});
  });
  return { arrive, waiting };
}

const MANY = "select g as n, 'row ' || g as label from generate_series(1, 3000) g";
/** Sends some rows, then nothing for a long time. */
const SLOW = "select g, case when g > 1500 then pg_sleep(20) end from generate_series(1, 3000) g";

test("a large result is exported whole", async ({ workspace: page }) => {
  await run(page, "select g as id, 'row ' || g as label from generate_series(1, 200000) g");
  const file = await save(page, "CSV");
  expect(file.name).toBe("query1.csv");
  expect(file.text.split("\r\n")).toHaveLength(200_002);
  await expect(status(page)).not.toContainText("Exporting");
  await page.getByRole("button", { name: "Go to end" }).click();
  await expect(page.getByRole("gridcell", { name: "row 200000" })).toBeVisible();
});

test("small and direct results are exported too", async ({ workspace: page }) => {
  await run(page, "select 1 as a, null as b, true as c, 'é' as d");
  expect(JSON.parse((await save(page, "JSON")).text)).toEqual([{ a: 1, b: null, c: true, d: "é" }]);
  await run(page, "create table t(a int); insert into t values (1), (2) returning a");
  expect((await save(page, "CSV")).text).toBe("a\r\n1\r\n2\r\n");
});

test("an incomplete export asks first", async ({ workspace: page }) => {
  await run(page, "select generate_series(1, 2000) as n; select 1");
  await page.getByRole("tab", { name: "Result 1" }).click();
  await command(page, "Export CSV");
  await expect(page.getByRole("dialog")).toContainText("first 500 rows");
  const waiting = page.waitForEvent("download");
  await page.getByRole("button", { name: "Export anyway" }).click();
  expect((await readFile(await (await waiting).path(), "utf8")).split("\r\n")).toHaveLength(502);
});

test("a running export shows and can be cancelled", async ({ workspace: page }) => {
  await run(page, SLOW);
  await command(page, "Export CSV");
  await expect(status(page)).toContainText("Exporting");
  await page.waitForTimeout(300);
  await page.keyboard.press("Escape");
  await expect(status(page)).not.toContainText("Exporting");
  await expect(page.getByRole("alert")).toContainText("statement was cancelled");
});

test("a format is chosen and exported by keyboard, and offered first the next time", async ({ workspace: page }) => {
  await run(page, "select 1 as id, 'a|b' as note, null as nothing");
  const files: [keys: string, name: string, text: string][] = [
    ["", "query1.csv", "id,note,nothing\r\n1,a|b,\r\n"],
    ["ArrowRight", "query1.tsv", "id\tnote\tnothing\r\n1\ta|b\t\r\n"],
    ["ArrowDown", "query1.json", ""],
    ["ArrowRight", "query1.jsonl", '{"id":1,"note":"a|b","nothing":null}\n'],
    ["ArrowRight", "query1.md", ""],
  ];
  for (const [key, name, text] of files) {
    await button(page, "Export…").focus();
    await page.keyboard.press("Enter");
    // It starts with the format of the last time, which has the focus.
    const panel = page.getByRole("dialog", { name: "Export query1" });
    await expect(panel.getByRole("radio", { checked: true })).toBeFocused();
    if (key) await page.keyboard.press(key);
    const file = await saved(page, () => page.keyboard.press("Enter"));
    expect(file.name).toBe(name);
    if (text) expect(file.text).toBe(text);
    await expect(panel).toHaveCount(0);
  }
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("Escape closes the panel and gives the focus back", async ({ workspace: page }) => {
  const files = watchFiles(page);
  await run(page, "select 1 as a");
  const panel = await exportPanel(page);
  // Shortcuts do not act on the page behind it.
  await page.keyboard.press("Alt+n");
  await expect(page.getByRole("tab", { name: "query2" })).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(panel).toHaveCount(0);
  await expect(button(page, "Export…")).toBeFocused();
  expect(files).toEqual([]);
});

test("a table is exported as a script that writes to it", async ({ workspace: page, backend }) => {
  await backend.sql("create table orders(id int primary key generated always as identity, note text); insert into orders(note) values ('it''s'), (null)");
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "orders").click();
  await cell(page, "it's").dblclick();
  await page.getByLabel("Edit value").fill("not applied");
  await page.keyboard.press("Enter");
  const panel = await exportPanel(page);
  await panel.getByRole("radio", { name: "INSERT" }).check();
  await expect(panel.getByLabel("Schema")).toHaveValue("public");
  await expect(panel.getByLabel("Table")).toHaveValue("orders");
  await expect(panel).toContainText("The sequence of “id” is not moved");
  await expect(panel).toContainText("1 change that you have not applied is not in the file");
  const file = await saved(page, () => button(page, "Export").click());
  expect(file.name).toBe("orders.sql");
  expect(file.text).toContain(`INSERT INTO "public"."orders" ("id", "note") OVERRIDING SYSTEM VALUE VALUES\n(1, 'it''s'),\n(2, NULL);`);
  await expect(button(page, "Review 1 change")).toBeVisible();
});

test("a script of a query needs the name of a table", async ({ workspace: page }) => {
  const files = watchFiles(page);
  await run(page, "select 1 as id");
  const panel = await exportPanel(page);
  await panel.getByRole("radio", { name: "COPY" }).check();
  await page.keyboard.press("Enter");
  await expect(panel.getByLabel("Schema")).toBeFocused();
  await expect(panel.getByLabel("Schema")).toHaveAccessibleDescription("Enter the schema and the table that the script writes to.");
  await page.keyboard.type("Shop");
  await page.keyboard.press("Enter");
  await expect(panel.getByLabel("Table")).toBeFocused();
  expect(files).toEqual([]);
  await page.keyboard.type("Users");
  const file = await saved(page, () => page.keyboard.press("Enter"));
  expect(file.text).toContain('COPY "Shop"."Users" ("id") FROM stdin');
});

test("a script that another Postgres could misread is refused with a way out, and nothing is saved", async ({ workspace: page }) => {
  const files = watchFiles(page);
  await run(page, "select 12.5::numeric::money as price");
  const panel = await exportPanel(page);
  await panel.getByRole("radio", { name: "INSERT" }).check();
  await expect(panel).toContainText("Use a query that casts it to ::numeric");
  await panel.getByLabel("Schema").fill("public");
  await panel.getByLabel("Table").fill("orders");
  await page.keyboard.press("Enter");
  await expect(panel.getByRole("alert")).toContainText('The column "price" has money');
  // The reason is said once, and the choices stay.
  await expect(panel).not.toContainText("Use a query that casts it");
  await expect(panel.getByLabel("Table")).toHaveValue("orders");
  expect(files).toEqual([]);
  await panel.getByRole("radio", { name: "CSV" }).check();
  await expect(panel.getByRole("alert")).toHaveCount(0);
  expect((await saved(page, () => button(page, "Export").click())).text).toContain("12.50");
});

test("dates in another style are refused in a script, also when only the browser holds them", async ({ workspace: page }) => {
  await run(page, "set datestyle to german; select date '2026-12-25' as day");
  const panel = await exportPanel(page);
  await panel.getByRole("radio", { name: "INSERT" }).check();
  await expect(panel).toContainText("Run SET DateStyle = 'ISO'; in a query tab");
  await panel.getByLabel("Schema").fill("public");
  await panel.getByLabel("Table").fill("days");
  await page.keyboard.press("Enter");
  await expect(panel.getByRole("alert")).toContainText("Another Postgres could misread the dates");
});

test("formulas are made harmless only when that is chosen", async ({ workspace: page }) => {
  await run(page, "select '=1+1' as a");
  let panel = await exportPanel(page);
  await panel.getByLabel("Make formulas harmless").check();
  expect((await saved(page, () => page.keyboard.press("Enter"))).text).toBe("\"a\"\r\n\"'=1+1\"\r\n");
  // It changes the data, so it has to be chosen each time.
  panel = await exportPanel(page);
  await expect(panel.getByLabel("Make formulas harmless")).not.toBeChecked();
  expect((await saved(page, () => page.keyboard.press("Enter"))).text).toBe("a\r\n=1+1\r\n");
  // It stays checked while another format is looked at, and is not sent with that.
  panel = await exportPanel(page);
  await panel.getByLabel("Make formulas harmless").check();
  await panel.getByRole("radio", { name: "JSONL" }).check();
  expect((await saved(page, () => page.keyboard.press("Enter"))).text).toBe('{"a":"=1+1"}\n');
});

test("a result that expired is read again, or its loaded rows are exported", async ({ workspace: page, backend }) => {
  await run(page, MANY);
  await expire(backend);
  const files = watchFiles(page);
  await command(page, "Export CSV");
  const panel = page.getByRole("dialog", { name: "Export query1" });
  await expect(panel).toContainText("This result is closed. Only its first 500 rows are still here.");
  await expect(panel.getByRole("radio", { name: "CSV" })).toBeChecked();
  await expect(panel.getByRole("alert")).toHaveCount(0);
  expect(files).toEqual([]);
  const loaded = await saved(page, () => button(page, "Export the 500 loaded rows").click());
  expect(loaded.text.split("\r\n")).toHaveLength(502);

  await exportPanel(page);
  const whole = await saved(page, () => button(page, "Read again and export").click());
  expect(whole.text.split("\r\n")).toHaveLength(3002);
  // The rows on screen are the new ones, so the next export needs no question.
  expect((await save(page, "CSV")).text).toBe(whole.text);
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("a query that may change data is not run again", async ({ workspace: page, backend }) => {
  await backend.sql(`create table noted(a int);
    create function note(n int) returns int language sql volatile as 'insert into noted values (n) returning a'`);
  await run(page, "select note(g) as n from generate_series(1, 2000) g");
  await expire(backend);
  const files = watchFiles(page);
  await command(page, "Export CSV");
  const panel = page.getByRole("dialog", { name: "Export query1" });
  await button(page, "Read again and export").click();
  await expect(panel.getByRole("alert")).toHaveText("This query calls a function that may change data, so it is not run again.");
  // It is said once, and not behind the panel as well.
  await expect(page.getByRole("alert")).toHaveCount(1);
  expect(files).toEqual([]);
  expect(await backend.sql("select count(*) from noted")).toEqual([["2000"]]);
  // What is loaded can still be saved.
  const loaded = await saved(page, () => button(page, "Export the 500 loaded rows").click());
  expect(loaded.text.split("\r\n")).toHaveLength(502);
});

test("a file that breaks off is reported with its name and the reason", async ({ workspace: page }) => {
  await run(page, "select 1 / (2500 - g) as n from generate_series(1, 3000) g");
  await command(page, "Export CSV");
  await expect(page.getByRole("alert")).toContainText("query1.csv is incomplete: division by zero");
  await expect(page.getByRole("alert")).toContainText("If the browser kept the file, delete it.");
  await expect(status(page)).not.toContainText("Exporting");
});

test("Stop while the server checks an export saves nothing, however late the answer is", async ({ workspace: page }) => {
  await run(page, MANY);
  const files = watchFiles(page);
  const { arrive, waiting } = await holdCheck(page);
  await command(page, "Export CSV");
  await waiting;
  await expect(status(page)).toContainText("Exporting");
  await page.keyboard.press("Escape");
  await expect(status(page)).not.toContainText("Exporting");
  arrive();
  await page.waitForTimeout(300);
  expect(files).toEqual([]);
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("a tab that is closed while the server checks saves nothing", async ({ workspace: page }) => {
  await run(page, MANY);
  const files = watchFiles(page);
  const { arrive, waiting } = await holdCheck(page);
  await command(page, "Export CSV");
  await waiting;
  await page.keyboard.press("Alt+w");
  await button(page, "Close tab").click();
  await expect(cell(page, "row 1")).toHaveCount(0);
  arrive();
  await page.waitForTimeout(300);
  expect(files).toEqual([]);
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("a panel that was closed saves nothing, however late the answer is", async ({ workspace: page }) => {
  await run(page, MANY);
  const files = watchFiles(page);
  const { arrive, waiting } = await holdCheck(page);
  const panel = await exportPanel(page);
  await page.keyboard.press("Enter");
  await waiting;
  await expect(panel.getByRole("status")).toHaveText("Asking the server…");
  await page.keyboard.press("Escape");
  await expect(panel).toHaveCount(0);
  arrive();
  await page.waitForTimeout(300);
  expect(files).toEqual([]);
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("closing the panel stops reading the rows again", async ({ workspace: page, backend }) => {
  await backend.sql("create table t as select generate_series(1, 3000) as a");
  await run(page, "select * from t");
  await expire(backend);
  // Another session holds the table, so the rows cannot come before it lets go.
  const connectionId = await backend.connect({ name: "holder" });
  const hold = (script: string) => backend.api.post("/api/tabs/holder/run", { data: { connectionId, script } });
  expect(await (await hold("begin; lock table t")).text()).not.toContain('"failed"');
  const waiting = () => backend.sql(
    "select count(*) from pg_stat_activity where datname = current_database() and wait_event_type = 'Lock'",
  );
  const files = watchFiles(page);
  await command(page, "Export CSV");
  const panel = page.getByRole("dialog", { name: "Export query1" });
  await button(page, "Read again and export").click();
  await expect.poll(waiting).toEqual([["1"]]);
  await expect(panel.getByRole("status")).toHaveText("Reading the rows again…");
  await page.keyboard.press("Escape");
  await expect(status(page)).toContainText("Cancelled");
  // Nothing waits in Postgres any more.
  await expect.poll(waiting).toEqual([["0"]]);
  await hold("rollback");
  // The rows from before are still there.
  await expect(cell(page, "1")).toBeVisible();
  expect(files).toEqual([]);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("a result that turns out to be closed does not disturb who went on", async ({ workspace: page, backend }) => {
  await run(page, MANY);
  await expire(backend);
  const { arrive, waiting } = await holdCheck(page);
  await command(page, "Export JSON");
  await waiting;
  await editor(page).press("Control+End");
  await page.keyboard.type(" -- more");
  arrive();
  await expect(page.getByRole("alert")).toContainText("query1.json was not exported. This result is closed.");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.keyboard.type(" text");
  await expect(editor(page)).toHaveText(`${MANY} -- more text`);
});

test("two tabs export at once, and both failures are told", async ({ workspace: page, backend }) => {
  const release = await backend.hold();
  const failing = `select g, case when g = 1600 then ${HELD} when g = 1700 then (1 / (g - 1700))::text end from generate_series(1, 3000) g`;
  await run(page, failing);
  await command(page, "Export CSV");
  await expect(status(page)).toContainText("Exporting");
  await page.keyboard.press("Alt+n");
  await run(page, failing);
  await command(page, "Export JSON");
  await expect(status(page)).toContainText("Exporting");
  await release();
  await expect(page.getByRole("alert")).toContainText("query1.csv is incomplete: division by zero");
  await expect(page.getByRole("alert")).toContainText("query2.json is incomplete: division by zero");
  await expect(page.getByRole("alert")).toContainText("query1.csv is incomplete: division by zero");
});

test("a tab and a page that still export are not closed without a question", async ({ workspace: page }) => {
  await run(page, SLOW);
  await command(page, "Export CSV");
  await expect(status(page)).toContainText("Exporting");
  const leaving = page.waitForEvent("dialog");
  void page.close({ runBeforeUnload: true });
  const question = await leaving;
  expect(question.type()).toBe("beforeunload");
  await question.dismiss();

  await page.keyboard.press("Alt+w");
  await expect(page.getByRole("dialog")).toContainText("Its export is still going on.");
  await button(page, "Cancel").click();
  await expect(status(page)).toContainText("Exporting");
  await page.keyboard.press("Alt+w");
  await button(page, "Close tab").click();
  await expect(page.getByRole("alert")).toContainText("query1.csv");
});

/** Begins to run without waiting for the end. */
async function begin(page: Page, sql: string) {
  await editor(page).fill(sql);
  await page.keyboard.press("Control+Shift+Enter");
}

for (const [how, sql, says, rows] of [
  ["was stopped", "select g, case when g > 300 then pg_sleep(20) end from generate_series(1, 400) g", "The query was stopped before all of its rows were here. Only the first", undefined],
  ["failed", "select 10 / (50 - g) as n from generate_series(1, 100) g", "The query failed before all of its rows were here: division by zero. Only the first 10 rows are here.", 10],
] as const) {
  test(`the rows of a query that ${how} are not exported as if they were all`, async ({ workspace: page }) => {
    const files = watchFiles(page);
    await begin(page, sql);
    if (how === "was stopped") {
      await expect(cell(page, "1").first()).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(status(page)).toContainText("Cancelled");
    } else await expect(page.getByRole("alert")).toContainText("division by zero");
    await page.getByRole("tab", { name: "Result", exact: true }).click();
    // The second time as well.
    for (const format of ["CSV", "JSON"]) {
      await command(page, `Export ${format}`);
      const question = page.getByRole("dialog", { name: "Export an incomplete result?" });
      await expect(question).toContainText(says);
      await question.getByRole("button", { name: "Cancel" }).click();
    }
    const panel = await exportPanel(page);
    await expect(panel).toContainText(says);
    await expect(panel).not.toContainText("All rows");
    await expect(button(page, "Read again and export")).toBeVisible();
    expect(files).toEqual([]);
    if (!rows) return;
    // Reading again fails in the same way, and the rows can still be had.
    await page.keyboard.press("Enter");
    await expect(panel.getByRole("alert")).toHaveText("division by zero");
    const file = await saved(page, () => button(page, `Export the ${rows} loaded rows`).click());
    expect(file.text.split("\r\n")).toHaveLength(rows + 2);
  });
}

test("the rows of a table that were stopped are not on screen, and not offered as a file", async ({ workspace: page, backend }) => {
  await backend.hold();
  await backend.sql(`create table slow as select g as id from generate_series(1, 1200) g; create view waits as select id, case when id > 300 and (select count(*) from slow) > 0 then ${HELD} end as t from slow`);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "Views").click();
  await treeItem(page, "waits").click();
  await expect(cell(page, "1").first()).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(status(page)).toContainText("Cancelled");
  await expect(page.getByRole("gridcell")).toHaveCount(0);
  await expect(button(page, "Export…")).toHaveCount(0);
  await page.keyboard.press("Control+k");
  await page.keyboard.type("Export");
  const offers = page.getByRole("option", { name: /^Export/ });
  await expect(offers).toHaveCount(3);
  for (const offer of await offers.all()) await expect(offer).toHaveAttribute("aria-disabled", "true");
});

test("a table that is gone when its rows are read again is given as the reason", async ({ workspace: page, backend }) => {
  await backend.sql("create table gone as select generate_series(1, 3000) as a");
  await button(page, "Refresh all schemas").click();
  const opened = page.waitForRequest(/tabs\/[^/]+\/table$/);
  await treeItem(page, "gone").click();
  await expect(cell(page, "1").first()).toBeVisible();
  expect((await page.request.post((await opened).url().replace(/table$/, "disconnect"))).ok()).toBe(true);
  await backend.sql("drop table gone");
  await command(page, "Export CSV");
  const panel = page.getByRole("dialog", { name: "Export gone" });
  await button(page, "Read again and export").click();
  await expect(panel.getByRole("alert")).toContainText("gone");
  // What was loaded before can still be saved.
  const file = await saved(page, () => button(page, "Export the 500 loaded rows").click());
  expect(file.text.split("\r\n")).toHaveLength(502);
});

test("what a file lacks since the rows were read again is seen before it is saved", async ({ workspace: page, backend }) => {
  const files = watchFiles(page);
  await run(page, MANY);
  await expire(backend);
  await setting(page, "Execution", (dialog) => dialog.getByLabel("Row limit").selectOption("1000"));
  await command(page, "Export CSV");
  const panel = page.getByRole("dialog", { name: "Export query1" });
  await expect(panel).not.toContainText("row limit");
  // A key that is held presses the button again and again, and must not press the next one.
  const next = panel.getByRole("status");
  await button(page, "Read again and export").focus();
  while (!(await next.textContent())?.includes("were read again")) await page.keyboard.down("Enter");
  for (let i = 0; i < 20; i++) await page.keyboard.down("Enter");
  await page.keyboard.up("Enter");
  await expect(panel).toContainText("The file has at most 1,000 rows, because of the row limit in Settings.");
  await expect(next).toHaveText("The rows were read again. Look at what is new above, then export them.");
  expect(files).toEqual([]);
  const file = await saved(page, () => button(page, "Export").click());
  expect(file.text.split("\r\n")).toHaveLength(1002);
});

test("only what this reading said is given as its reason", async ({ workspace: page, backend }) => {
  await backend.sql("create table gone as select generate_series(1, 3000) as a");
  await run(page, "select * from gone");
  // An error of something else, which stays in the messages.
  await editor(page).fill("select nothing_here");
  await command(page, "Explain");
  await expect(page.getByRole("region", { name: "Results" })).toContainText("nothing_here");
  await page.getByRole("tab", { name: "Result", exact: true }).click();
  await expire(backend);
  await backend.sql("drop table gone");
  await command(page, "Export CSV");
  const panel = page.getByRole("dialog", { name: "Export query1" });
  await button(page, "Read again and export").click();
  await expect(panel.getByRole("alert")).toHaveText('relation "gone" does not exist');
});

/** Holds back the code of the panel. */
async function holdPanel(page: Page) {
  let arrive = () => {};
  const held = new Promise<void>((resolve) => (arrive = resolve));
  let asked = () => {};
  const waiting = new Promise<void>((resolve) => (asked = resolve));
  await page.route(/ExportPanel.*\.js$/, async (route) => {
    asked();
    await held;
    await route.continue();
  });
  return { arrive, waiting };
}

for (const [from, start, says] of [
  ["an export that finds the result closed", "Export CSV", "query1.csv was not exported. This result is closed."],
  ["its command", "Export…", "The panel for the export was not opened"],
] as const) {
  test(`a panel that arrives late from ${from} does not take the keys of who types`, async ({ workspace: page, backend }) => {
    const files = watchFiles(page);
    await run(page, MANY);
    await expire(backend);
    const { arrive, waiting } = await holdPanel(page);
    await editor(page).press("Control+End");
    await command(page, start);
    await waiting;
    await page.keyboard.type(" -- a");
    arrive();
    await expect(page.getByRole("alert")).toContainText(says);
    await page.keyboard.type("b");
    await page.keyboard.press("Enter");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(editor(page)).toContainText(`${MANY} -- ab`);
    expect(files).toEqual([]);
    // It opens when it is asked for again.
    await exportPanel(page);
  });
}

test("a message about a broken file stays until it is dismissed, and names the file that was saved", async ({ workspace: page, backend }) => {
  await backend.sql('create view "c/d" as select 1 / (60000 - g) as n, repeat(\'x\', 100) from generate_series(1, 90000) g');
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "Views").click();
  await treeItem(page, "c/d").click();
  await expect(button(page, "Export…")).toBeEnabled();
  const download = page.waitForEvent("download");
  await command(page, "Export CSV");
  expect((await download).suggestedFilename()).toBe("c_d.csv");
  const message = page.getByRole("alert");
  await expect(message).toContainText("c_d.csv is incomplete: division by zero");
  // Two other failures: the newer one replaces the older, and neither the message about the file.
  await page.route("**/results/*/exports", (route) => route.abort());
  await command(page, "Export JSON");
  await expect(message).toContainText("Rustgres is not answering");
  await expect(message).toContainText("c_d.csv is incomplete: division by zero");
  await command(page, "Export JSON");
  await expect(message).toHaveText(/^[^]*c_d\.csv is incomplete(?:(?!not answering)[^])*Rustgres is not answering(?:(?!not answering)[^])*$/);
  await button(page, "Dismiss").click();
  await expect(message).toHaveCount(0);
});

test("the panel goes away when the login ends", async ({ workspace: page }) => {
  await run(page, MANY);
  await exportPanel(page);
  expect((await page.request.post("/api/logout")).ok()).toBe(true);
  await page.keyboard.press("Enter");
  await expect(page.getByLabel("Password")).toBeFocused();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.keyboard.type("test");
  await page.keyboard.press("Enter");
  await expect(button(page, "Export…")).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("a script of a result without columns is refused before it is asked for", async ({ workspace: page }) => {
  await run(page, "select from generate_series(1, 2)");
  const panel = await exportPanel(page);
  await panel.getByRole("radio", { name: "INSERT" }).check();
  await expect(panel).toContainText("A result without columns can be exported only as CSV, JSON or JSONL.");
  // What is said about a format is read out when another one is chosen.
  await expect(panel.locator("[aria-live=polite]").first()).toHaveText(/^A script with its own transaction/);
});

test("Stop works at once while three tabs export", async ({ workspace: page }) => {
  for (let i = 0; i < 3; i++) {
    if (i) await page.keyboard.press("Alt+n");
    await run(page, SLOW);
    await command(page, "Export CSV");
    await expect(status(page)).toContainText("Exporting");
  }
  // Not before Postgres works on it.
  await page.waitForTimeout(500);
  await page.keyboard.press("Escape");
  await expect(status(page)).not.toContainText("Exporting", { timeout: 3_000 });
  await expect(page.getByRole("alert")).toContainText("query3.csv is incomplete");
});
