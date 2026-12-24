import type { Page, Route } from "@playwright/test";
import { expect, server, test, type Backend } from "./fixtures";
import { button, cell } from "./helpers";
import { ended, field, gate, give, importButton, openImport, reviewButton, rows, screen, target } from "./importing";

const PEOPLE = "create table people(id int primary key, name text not null, price numeric(6, 2))";
/** Leaves out the rows with one name, whether they are new or changed. */
const SKIPS = `
  create function skip() returns trigger language plpgsql as $$ begin return case when new.name = 'skip' then null else new end; end $$;
  create trigger skip before insert or update on people for each row execute function skip()`;
const SAVED = "public.people has the rows of the file";

async function start(page: Page, backend: Backend, sql: string) {
  await backend.sql(sql);
  await openImport(page, "people");
}

const radio = (page: Page, name: string) => screen(page).getByRole("radio", { name });
const UPDATE = "Update those with the same key, and add the others";
const LEAVE = "Keep those with the same key, and add the others";
const REPLACE = "Delete them all first";
const KEEP = "Keep them, and add the rows of the file";

const NOT_AN_INTEGER = 'invalid input syntax for type integer: "x"';
/** Every row of a table, as text. */
const all = async (backend: Backend, table = "people", order = "1") =>
  (await backend.sql(`select t::text from ${table} t order by ${order}`)).map(([row]) => row);

/** Keeps every preview on its way until the returned function is called. */
async function holdPreviews(page: Page) {
  const { open, opened } = gate();
  const wait = async (route: Route) => {
    await opened;
    await route.fallback().catch(() => {});
  };
  await page.route("**/imports/preview", wait);
  return async () => {
    open();
    await page.unroute("**/imports/preview", wait);
  };
}

/** Confirms that all rows are replaced. */
async function replace(page: Page) {
  await importButton(page).click();
  await page.getByRole("dialog").getByRole("button", { name: "Replace all rows" }).click();
}

/** Presses "Review import", and returns what was asked for. */
async function review(page: Page) {
  const sent = page.waitForRequest((r) => r.method() === "POST" && /\/connections\/[^/]+\/imports$/.test(r.url()));
  await reviewButton(page).click();
  const body = (await sent).postDataJSON();
  await expect(importButton(page)).toBeEnabled();
  return body as { existing: object; skipInvalid: boolean };
}

test("replacing the rows asks for a confirmation that names the table", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (7, 'old', 1), (8, 'older', 1)`);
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
  // No other table refers to this one.
  await expect(question).not.toContainText("refer");
  await question.getByRole("button", { name: "Cancel" }).click();
  await expect(importButton(page)).toBeVisible();
  expect(await backend.sql("select count(*) from people")).toEqual([["2"]]);
  await importButton(page).click();
  await question.getByRole("button", { name: "Replace all rows" }).click();
  await expect(ended(page, SAVED)).toBeVisible();
  await expect(screen(page).getByRole("listitem")).toHaveText(["2 rows deleted", "1 row added"]);
  expect(await all(backend)).toEqual(["(1,Ann,)"]);
  // The next file starts with the choice that deletes nothing.
  await button(page, "Import another file").click();
  await expect(radio(page, KEEP)).toBeChecked();
});

test("replacing the rows says what happens to other tables", async ({ workspace: page, backend }) => {
  const refers = (table: string, action: string, to = "people") =>
    `create table ${table}(id int primary key, other int references ${to} on delete ${action}); insert into ${table} values (1, 7)`;
  await start(page, backend, [
    PEOPLE, "insert into people values (7, 'old', 1)",
    refers("orders", "cascade"), refers("invoices", "cascade"), refers("notes", "set null"), refers("marks", "set default"),
    // This one is reached by way of another.
    refers("items", "cascade", "orders").replace("7)", "1)"),
  ].join(";"));
  const effects = "Rows of public.invoices, public.items and public.orders that refer to the old rows are deleted too. "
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
  await page.getByRole("dialog").getByRole("button", { name: "Replace all rows" }).click();
  await expect(screen(page).getByRole("listitem")).toHaveText(["1 row deleted", "1 row added"]);
  // It did what it said.
  for (const table of ["invoices", "items", "orders"]) expect(await all(backend, table)).toEqual([]);
  for (const table of ["notes", "marks"]) expect(await all(backend, table)).toEqual(["(1,)"]);
});

test("other tables are named as they are at the review, not as they were when the table was chosen", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (7, 'old', 1), (8, 'older', 1);
    create table orders(id int, person int); insert into orders values (1, 7);
    create table notes(id int, person int); insert into notes values (1, 8)`);
  await give(page, "people.csv", "id,name\n1,Ann\n");
  await radio(page, REPLACE).check();
  await expect(reviewButton(page)).toBeEnabled();
  await backend.sql("alter table orders add foreign key (person) references people on delete cascade");
  await review(page);
  const effect = "Rows of public.orders that refer to the old rows are deleted too.";
  await expect(screen(page)).toContainText(effect);

  // And once more after going back.
  await button(page, "Back to the choices").click();
  await backend.sql("alter table notes add foreign key (person) references people on delete set null");
  await review(page);
  const both = `${effect} In public.notes the reference is set to NULL.`;
  await expect(screen(page)).toContainText(both);
  await importButton(page).click();
  await expect(page.getByRole("dialog")).toContainText(both);
  await page.getByRole("dialog").getByRole("button", { name: "Replace all rows" }).click();
  await expect(ended(page, SAVED)).toBeVisible();
  expect(await all(backend, "orders")).toEqual([]);
  expect(await all(backend, "notes")).toEqual(["(1,)"]);
});

test("a column that came after the table was chosen makes no sentence of the review untrue", async ({ workspace: page, backend }) => {
  await start(page, backend, PEOPLE);
  await give(page, "people.csv", "id,name,color\n1,Ann,red\n");
  await expect(screen(page)).toContainText("Left to the table's defaults: price");
  await backend.sql("alter table people add size int default 3");
  await review(page);
  await expect(screen(page)).toContainText("Not imported from the file: color");
  await expect(screen(page)).not.toContainText("defaults");
});

test("a connection that was changed elsewhere is never replaced under its old name", async ({ workspace: page, backend }) => {
  const [mine] = await (await backend.api.get("/api/connections")).json();
  const other = `${backend.database}_other`;
  await start(page, backend, `${PEOPLE}; insert into people values (7, 'mine', 1)`);
  await backend.sql(`create database ${other}`);
  try {
    const elsewhere = await backend.connect({ database: other });
    const there = async (script: string) => {
      const reply = await backend.api.post("/api/tabs/there/run", { data: { connectionId: elsewhere, script } });
      return await reply.text();
    };
    await there(`${PEOPLE}; insert into people values (8, 'other', 1)`);
    await give(page, "people.csv", "id,name\n1,Ann\n");
    await radio(page, REPLACE).check();
    await expect(reviewButton(page)).toBeEnabled();
    // Another window of the browser points the same connection to another database.
    const changed = await backend.api.put(`/api/connections/${mine.id}`, { data: { ...server, database: other, name: "shop", sslMode: "disable", caCert: null, readOnly: false, color: null } });
    expect(changed.ok()).toBe(true);
    await reviewButton(page).click();
    await expect(screen(page)).toContainText("The connection was changed, so the import has to be reviewed again.");
    // The table was chosen in the other database.
    await expect(field(page, "Table")).toHaveValue("");
    await expect(radio(page, KEEP)).toBeChecked();
    expect(await there("select name from people")).toContain("other");
    expect(await all(backend)).toEqual(["(7,mine,1.00)"]);
    await backend.api.post("/api/tabs/there/disconnect");
  } finally {
    await backend.sql(`drop database ${other} with (force)`);
  }
});

test("a new name of the connection is the one in the question", async ({ workspace: page, backend }) => {
  const [mine] = await (await backend.api.get("/api/connections")).json();
  await start(page, backend, PEOPLE);
  await give(page, "people.csv", "id,name\n1,Ann\n");
  await radio(page, REPLACE).check();
  await expect(reviewButton(page)).toBeEnabled();
  await backend.api.put(`/api/connections/${mine.id}`, { data: { ...server, database: backend.database, name: "production", sslMode: "disable", caCert: null, readOnly: false, color: null } });
  await review(page);
  await importButton(page).click();
  await expect(page.getByRole("dialog")).toContainText(`This is the database ${backend.database} on ${server.host}, the connection production.`);
});

test("the question gives the focus back, and a key that is held does not answer it", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (7, 'old', 1)`);
  await give(page, "people.csv", "id,name\n1,Ann\n");
  await radio(page, REPLACE).check();
  await reviewButton(page).click();
  await expect(importButton(page)).toBeFocused();
  const question = page.getByRole("dialog", { name: "Replace all rows of people?" });
  const no = question.getByRole("button", { name: "Cancel" });
  // Playwright marks every "down" after the first as repeated, as a browser does.
  for (let i = 0; i < 10; i++) await page.keyboard.down("Enter");
  await expect(no).toBeFocused();
  await page.keyboard.up("Enter");
  await page.keyboard.press("Enter");
  await expect(question).toHaveCount(0);
  await expect(importButton(page)).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(no).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(question).toHaveCount(0);
  await expect(importButton(page)).toBeFocused();
  expect(await all(backend)).toEqual(["(7,old,1.00)"]);
});

test("a table that cannot be replaced says so before the review, and only then", async ({ workspace: page, backend }) => {
  const why = "This table has a rule for INSERT, which could send the new rows elsewhere, so the table cannot be replaced.";
  await start(page, backend, `${PEOPLE}; insert into people values (7, 'old', 1); create table pets(id int);
    create rule elsewhere as on insert to people where new.id < 0 do instead nothing`);
  await give(page, "people.csv", "id,name\n1,Ann\n");
  await expect(target(page, "id")).toHaveValue("id");
  await expect(screen(page)).not.toContainText("cannot be replaced");
  // It has a key, but Postgres matches no rows in a table with rules.
  await expect(screen(page)).toContainText("This table has no primary key or unique constraint that rows can be matched by.");
  await radio(page, REPLACE).check();
  await expect(screen(page)).toContainText(`Values were not checked: ${why}`);
  await reviewButton(page).click();
  await expect(screen(page).getByRole("alert")).toContainText(why);
  // Once is enough.
  await expect(screen(page).getByText(why)).toHaveCount(1);
  // It was about this choice and this table, and is gone before the next answer.
  const release = await holdPreviews(page);
  await radio(page, KEEP).check();
  await expect(screen(page)).not.toContainText("Values were not checked", { timeout: 1_000 });
  await release();
  await field(page, "Table").selectOption("pets");
  await expect(target(page, "id")).toHaveValue("id");
  await expect(screen(page).getByRole("alert")).toHaveCount(0);
  expect(await all(backend)).toEqual(["(7,old,1.00)"]);
});

test("a rule that is disabled is in nobody's way", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (7, 'old', 1);
    create rule elsewhere as on insert to people do instead nothing; alter table people disable rule elsewhere`);
  await give(page, "people.csv", "id,name\n1,Ann\n");
  await expect(radio(page, UPDATE)).toBeEnabled();
  await expect(screen(page)).not.toContainText("rows can be matched by");
  await radio(page, REPLACE).check();
  await review(page);
  await replace(page);
  await expect(screen(page).getByRole("listitem")).toHaveText(["1 row deleted", "1 row added"]);
  expect(await all(backend)).toEqual(["(1,Ann,)"]);
});

test("a replacement that waits for another table says so, and can be cancelled", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (7, 'old', 1);
    create table orders(id int, person int references people on delete cascade); insert into orders values (1, 7)`);
  const inDatabase = "from pg_stat_activity where datname = current_database()";
  const locked = async () => {
    const connectionId = await backend.connect({ name: "other" });
    const script = "begin; lock table orders in access exclusive mode; select pg_sleep(60)";
    void backend.api.post("/api/tabs/other/run", { data: { connectionId, script } }).catch(() => {});
    await expect.poll(() => backend.sql(`select count(*) ${inDatabase} and wait_event = 'PgSleep'`)).toEqual([["1"]]);
  };
  const waits = () => expect.poll(() => backend.sql(`select count(*) ${inDatabase} and wait_event_type = 'Lock'`)).toEqual([["1"]]);
  const waiting = screen(page).getByText("Postgres waits when somebody else is changing the same rows, or a table that refers to them.");
  await locked();
  await give(page, "people.csv", "id,name\n1,Ann\n");
  await radio(page, REPLACE).check();
  await review(page);
  await replace(page);
  await waits();
  await expect(waiting).toBeVisible();
  await expect(screen(page).getByRole("progressbar", { name: "Import" })).not.toHaveAttribute("value");
  await page.keyboard.press("Escape");
  await expect(ended(page, "The import was cancelled")).toBeVisible();
  // Nothing is left that waits, or that holds the table.
  await expect.poll(() => backend.sql(`select count(*) ${inDatabase} and wait_event_type = 'Lock'`)).toEqual([["0"]]);
  expect(await all(backend)).toEqual(["(7,old,1.00)"]);

  await button(page, "Back to the choices").click();
  await review(page);
  await replace(page);
  await waits();
  await backend.sql(`select pg_terminate_backend(pid) ${inDatabase} and wait_event = 'PgSleep'`);
  await expect(ended(page, SAVED)).toBeVisible();
  expect(await all(backend)).toEqual(["(1,Ann,)"]);
  expect(await all(backend, "orders")).toEqual([]);
});

test("what is confirmed behind a question is what was reviewed", async ({ workspace: page, backend }) => {
  await start(page, backend, PEOPLE);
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
  await start(page, backend, PEOPLE);
  await radio(page, REPLACE).check();
  await page.keyboard.press("Control+k");
  await page.keyboard.type("edit connection");
  await page.keyboard.press("Enter");
  await page.getByLabel("Database").fill("postgres");
  await page.getByRole("button", { name: /^Save/ }).click();
  await expect(radio(page, KEEP)).toBeChecked();
});

test("a trigger that skips every row stops a replacement", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (7, 'old', 1); ${SKIPS}`);
  await give(page, "people.csv", "id,name\n1,skip\n2,skip\n");
  await radio(page, REPLACE).check();
  await review(page);
  await replace(page);
  await expect(ended(page, "Nothing was imported")).toBeVisible();
  await expect(screen(page)).toContainText("A trigger of the table skipped every row of the file, so nothing was replaced.");
  expect(await all(backend)).toEqual(["(7,old,1.00)"]);
});

test("a replacement by invalid rows only says that nothing was deleted", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (7, 'old', 1)`);
  await give(page, "people.csv", "id,name\nx,Ann\n");
  await radio(page, REPLACE).check();
  await field(page, "Skip invalid rows, and list them at the end").check();
  await review(page);
  await replace(page);
  await expect(screen(page)).toContainText("No row of the file is valid, so the table was left as it was.");
  await expect(page.getByRole("region", { name: "Invalid rows" })).toContainText(NOT_AN_INTEGER);
  expect(await all(backend)).toEqual(["(7,old,1.00)"]);
});

test("warnings about one table are not shown for another", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; create table texts(id text, name text)`);
  await give(page, "people.csv", "id,name\nx,Ann\n");
  await expect(screen(page)).toContainText("1 row does not fit");
  const release = await holdPreviews(page);
  await field(page, "Table").selectOption("texts");
  await expect(target(page, "id")).toHaveValue("id");
  await expect(screen(page)).not.toContainText("does not fit", { timeout: 1_000 });
  await release();
});

test("a file without rows does not empty the table", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (7, 'old', 1)`);
  await give(page, "people.csv", "id,name\n");
  await radio(page, REPLACE).check();
  await review(page);
  await replace(page);
  await expect(screen(page)).toContainText("The file has no rows to write, so the table was left as it was.");
  expect(await all(backend)).toEqual(["(7,old,1.00)"]);
});

test("another table starts with the choice that deletes nothing", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; create table other(id int)`);
  await radio(page, REPLACE).check();
  await field(page, "Table").selectOption("other");
  await expect(radio(page, "Keep them, and add the rows of the file")).toBeChecked();
});

test("rows with the same key are updated", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; alter table people add unique (name, price); insert into people values (1, 'old', 1), (2, 'same', 2)`);
  await give(page, "people.csv", "id,name\n1,new\n3,Eve\n");
  await radio(page, UPDATE).check();
  await expect(field(page, "Key").locator("option")).toHaveText(["id (primary key)", "name, price"]);
  // The file has no price, so this key cannot be compared. That is said once, and the values are still checked.
  await field(page, "Key").selectOption("name, price");
  await expect(screen(page)).toContainText("Rows cannot be matched without price.");
  await expect(reviewButton(page)).toBeDisabled();
  await expect(page.getByRole("region", { name: "Preview" })).toHaveAttribute("aria-busy", "false");
  await expect(screen(page)).not.toContainText("Values were not checked");
  await field(page, "Key").selectOption("id (primary key)");
  const { existing } = await review(page);
  expect(existing).toEqual({ rows: "match", key: ["id"], update: true });
  await expect(screen(page)).toContainText("Rows with the same id are updated.");
  // The statement begins with EXPLAIN, which many know as something that runs nothing.
  await expect(page.getByRole("region", { name: "SQL to run" })).toContainText(/^EXPLAIN[^]*INSERT INTO "public"."people"[^]*DO UPDATE SET "name"/);
  await expect(screen(page)).toContainText("EXPLAIN ANALYZE does run the INSERT, and tells how many rows were updated.");
  await importButton(page).click();
  await expect(screen(page).getByRole("listitem")).toHaveText(["1 row added", "1 row updated"]);
  expect(await all(backend)).toEqual(["(1,new,1.00)", "(2,same,2.00)", "(3,Eve,)"]);
});

test("rows with the same key are left as they are", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (1, 'old', 1)`);
  await give(page, "people.csv", "id,name\n1,new\n3,Eve\n");
  await radio(page, LEAVE).check();
  expect((await review(page)).existing).toEqual({ rows: "match", key: ["id"], update: false });
  await expect(screen(page)).toContainText("Rows with the same id are left as they are.");
  await expect(screen(page)).toContainText("tells how many rows were left.");
  await importButton(page).click();
  await expect(screen(page).getByRole("listitem")).toHaveText(["1 row added", "1 row left as it was"]);
  expect(await all(backend)).toEqual(["(1,old,1.00)", "(3,Eve,)"]);
});

test("a key can have two columns", async ({ workspace: page, backend }) => {
  await start(page, backend, `create table people(price int, day date, shop text, primary key (day, shop));
    insert into people values (1, '2026-01-01', 'a'), (2, '2026-01-01', 'b')`);
  const file = "shop,day,price\na,2026-01-01,10\na,2026-01-02,20\nb,2026-01-02,30\n";
  await give(page, "people.csv", file);
  await radio(page, LEAVE).check();
  expect((await review(page)).existing).toEqual({ rows: "match", key: ["day", "shop"], update: false });
  await importButton(page).click();
  await expect(screen(page).getByRole("listitem")).toHaveText(["2 rows added", "1 row left as it was"]);
  expect(await all(backend, "people", "day, shop")).toEqual(["(1,2026-01-01,a)", "(2,2026-01-01,b)", "(20,2026-01-02,a)", "(30,2026-01-02,b)"]);

  await button(page, "Import another file").click();
  await give(page, "people.csv", file.replace("30", "31"));
  await radio(page, UPDATE).check();
  await review(page);
  await expect(screen(page)).toContainText("Rows with the same day, shop are updated.");
  await importButton(page).click();
  await expect(screen(page).getByRole("listitem")).toHaveText(["0 rows added", "3 rows updated"]);
  expect(await all(backend, "people", "day, shop")).toEqual(["(10,2026-01-01,a)", "(2,2026-01-01,b)", "(20,2026-01-02,a)", "(31,2026-01-02,b)"]);
});

test("numbers that the server cannot tell apart are not told apart", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (1, 'old', 1); ${SKIPS}`);
  await give(page, "people.csv", "id,name\n1,new\n3,Eve\n4,skip\n");
  await radio(page, UPDATE).check();
  await review(page);
  await importButton(page).click();
  await expect(screen(page).getByRole("listitem")).toHaveText(["2 rows added or updated"]);
  await expect(screen(page)).toContainText("1 row of the file was skipped by a trigger or rule of the table.");
  expect(await all(backend)).toEqual(["(1,new,1.00)", "(3,Eve,)"]);
});

test("a JSON object has to name every column when rows are updated", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (1, 'old', 1), (2, 'older', 2); alter table people add color text unique`);
  const file = '{"id": 1, "name": "new", "price": null}\n{"id": 2, "name": "newer"}\n';
  await give(page, "people.jsonl", file);
  await expect(target(page, "price")).toHaveValue("price");
  await expect(page.getByRole("region", { name: "Preview" })).toHaveAttribute("aria-busy", "false");
  await expect(screen(page)).not.toContainText("not fit");
  await radio(page, UPDATE).check();
  await expect(screen(page)).toContainText("1 row does not fit, which would stop the import");
  const release = await holdPreviews(page);
  await radio(page, LEAVE).check();
  await expect(screen(page)).not.toContainText("not fit", { timeout: 1_000 });
  await release();
  await radio(page, UPDATE).check();
  // With a key that cannot be compared nothing is updated yet. Another key is asked about again.
  await field(page, "Key").selectOption("color");
  await give(page, "people.jsonl", file);
  await expect(rows(page)).toContainText("newer");
  await expect(page.getByRole("region", { name: "Preview" })).toHaveAttribute("aria-busy", "false");
  await expect(screen(page)).not.toContainText("not fit");
  await field(page, "Key").selectOption("id (primary key)");
  await expect(screen(page)).toContainText("1 row does not fit, which would stop the import");
  await field(page, "Skip invalid rows, and list them at the end").check();
  await review(page);
  await importButton(page).click();
  await expect(screen(page).getByRole("listitem")).toHaveText(["0 rows added", "1 row updated", "1 invalid row skipped"]);
  // The price of the second row is not cleared, only because the file does not name it.
  expect(await all(backend)).toEqual(["(1,new,,)", "(2,older,2.00,)"]);
});

test("without a key, rows cannot be matched", async ({ workspace: page, backend }) => {
  await start(page, backend, "create table people(id int, name text)");
  await give(page, "people.csv", "id,name\n1,Ann\n");
  await expect(screen(page)).toContainText("This table has no primary key or unique constraint that rows can be matched by.");
  await expect(radio(page, UPDATE)).toBeDisabled();
  await expect(radio(page, LEAVE)).toBeDisabled();
  await expect(radio(page, REPLACE)).toBeEnabled();
});

test("a key that is twice in the file is listed", async ({ workspace: page, backend }) => {
  await start(page, backend, PEOPLE);
  await give(page, "people.csv", "id,name\n1,Ann\n01,Bob\n");
  await radio(page, LEAVE).check();
  await review(page);
  await importButton(page).click();
  await expect(ended(page, "Nothing was imported")).toBeVisible();
  const list = page.getByRole("region", { name: "Rows that repeat a key" }).getByRole("row");
  await expect(list.nth(1).getByRole("cell")).toHaveText(["2", "3", "id", "The same key is in line 2."]);
  // Skipping invalid rows would not help.
  await expect(screen(page)).not.toContainText("skip invalid rows");
  expect(await all(backend)).toEqual([]);
});

test("invalid rows are skipped when asked, and listed", async ({ workspace: page, backend }) => {
  await start(page, backend, PEOPLE);
  await give(page, "people.csv", "id,name\n1,Ann\nx,Bob\n3,Eve,more\n");
  await expect(screen(page)).toContainText("2 rows do not fit, which would stop the import");
  await field(page, "Skip invalid rows, and list them at the end").check();
  await expect(screen(page)).toContainText("2 rows do not fit and would be skipped");
  expect((await review(page)).skipInvalid).toBe(true);
  await expect(screen(page)).toContainText("Invalid rows are skipped and listed.");
  await importButton(page).click();
  await expect(screen(page).getByRole("listitem")).toHaveText(["1 row added", "2 invalid rows skipped"]);
  const list = page.getByRole("region", { name: "Invalid rows" }).getByRole("row");
  await expect(list.nth(1).getByRole("cell")).toHaveText(["2", "3", "id", NOT_AN_INTEGER]);
  await expect(list.nth(2).getByRole("cell")).toHaveText(["3", "4", "whole row", "The row has 3 values instead of 2."]);
  expect(await all(backend)).toEqual(["(1,Ann,)"]);
});

test("the preview marks each value that does not fit, for the columns that are chosen", async ({ workspace: page, backend }) => {
  await start(page, backend, PEOPLE);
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
  const release = await holdPreviews(page);
  await target(page, "price").selectOption("");
  await expect(screen(page)).not.toContainText("would be changed");
  await expect(row(1)).not.toContainText("rounded");
  await release();
  await expect(page.getByRole("region", { name: "Preview" })).toHaveAttribute("aria-busy", "false");
  await expect(screen(page)).toContainText("1 row does not fit");
});

test("the words of the preview are true when not every warning is there", async ({ workspace: page, backend }) => {
  const names = Array.from({ length: 110 }, (_, i) => `c${i}`);
  await start(page, backend, `create table people(${names.map((name) => `${name} int`).join()})`);
  await give(page, "people.csv", `${names.join()}\n${`${names.map(() => "x").join()}\n`.repeat(100)}`);
  await expect(screen(page).getByText("More than 10,000 values do not fit. The first ones are shown.", { exact: true })).toBeVisible();
  await expect(screen(page)).not.toContainText("Values were not checked");
  // All 100 rows are wrong, but the first 10,000 values are from fewer.
  await screen(page).getByText("At least 91 rows do not fit, which would stop the import").click();
  await expect(screen(page)).toContainText("The first 1,000 of 10,000:");
  await expect(page.getByRole("region", { name: "What does not fit" }).getByRole("row")).toHaveCount(1001);
});

test("a column that needs a value is said once, beside the warnings of the others", async ({ workspace: page, backend }) => {
  const names = Array.from({ length: 110 }, (_, i) => `c${i}`);
  await start(page, backend, `create table people(${names.map((name) => `${name} int`).join()}, needed int not null)`);
  await give(page, "people.csv", `other,${names.join()}\n${`1,${names.map(() => "x").join()}\n`.repeat(100)}`);
  const needed = screen(page).getByText("needed needs a value and gets none, so nothing can be imported.");
  await expect(needed).toBeVisible();
  // The server gives both reasons in one text.
  await expect(screen(page)).toContainText("At least 91 rows do not fit, which would stop the import");
  await expect(screen(page)).not.toContainText("Every new row needs");
  // What the last answer was about is over at once.
  const release = await holdPreviews(page);
  await target(page, "other").selectOption("needed");
  await expect(needed).toHaveCount(0);
  await expect(screen(page)).not.toContainText("Every new row needs", { timeout: 1_000 });
  await expect(screen(page)).toContainText("At least 91 rows do not fit");
  await release();
  await expect(screen(page).getByText("More than 10,000 values do not fit. The first ones are shown.", { exact: true })).toBeVisible();
});

test("what the preview says is what the import does", async ({ workspace: page, backend }) => {
  await start(page, backend, PEOPLE);
  await give(page, "people.csv", "id,name,price\n1,Ann,12.345\n2,Bob,1.5\n");
  await expect(rows(page)).toContainText("Will be rounded to 12.35.");
  await review(page);
  await importButton(page).click();
  await expect(screen(page)).toContainText("2 rows added");
  expect(await all(backend)).toEqual(["(1,Ann,12.35)", "(2,Bob,1.50)"]);
});

test("the table is opened with its new rows", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (1, 'old', 1)`);
  await give(page, "people.csv", "id,name\n1,new\n");
  await radio(page, UPDATE).check();
  await review(page);
  await importButton(page).click();
  await button(page, "Open table").click();
  await expect(cell(page, "new")).toBeVisible();
});

test("the screen fits a narrow window, with the button for the next step on top", async ({ workspace: page, backend }) => {
  await start(page, backend, PEOPLE);
  await page.setViewportSize({ width: 420, height: 800 });
  // Until the page knows that the window is narrow.
  await expect(page.getByRole("separator", { name: "Tree width" })).toHaveCount(0);
  await give(page, "people.csv", "id,name,price\n1,Ann,12.345\n");
  await expect(rows(page)).toContainText("Will be rounded to 12.35.");
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(420);
  const top = async (name: string) => (await screen(page).getByRole(name === "File" ? "group" : "button", { name, exact: true }).boundingBox())!.y;
  expect(await top("Review import")).toBeLessThan(await top("File"));
});
