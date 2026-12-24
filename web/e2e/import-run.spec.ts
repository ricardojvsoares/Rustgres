import { createWriteStream } from "node:fs";
import { once } from "node:events";
import { createServer, request as forward } from "node:http";
import type { AddressInfo } from "node:net";
import type { Page } from "@playwright/test";
import { expect, PASSWORD, test, type Backend } from "./fixtures";
import { button, cell, treeItem } from "./helpers";
import { begin, ended, field, gate, give, importButton, openImport, openImports, reviewButton, screen, target } from "./importing";

const PEOPLE = "create table people(id int primary key, name text)";
const TWO = "id,name\n1,Ann\n2,Zoë\n";
const PARTS = "**/imports/*/chunks/*";
const FINISH = "**/imports/*/finish";
const ONE_IMPORT = /\/api\/imports\/[^/]+$/;
const SAVED = "public.people has the rows of the file";
const UNKNOWN = "The rows may have been saved or not";
/** Makes Postgres take its time with each row. */
const SLOW = `
  create function slow() returns trigger language plpgsql as $$ begin perform pg_sleep(30); return new; end $$;
  create trigger slow before insert on people for each row execute function slow();`;

async function start(page: Page, backend: Backend, sql = PEOPLE) {
  await backend.sql(sql);
  await openImport(page, "people");
}

const count = async (backend: Backend) => Number((await backend.sql("select count(*) from people"))[0]![0]);
const progress = (page: Page) => screen(page).getByRole("progressbar", { name: "Import" });
const cancel = (page: Page) => screen(page).getByRole("button", { name: /^Cancel/ });
const writing = (page: Page) => screen(page).getByRole("heading", { name: "Postgres is checking and writing the rows…" });
const question = (page: Page) => page.getByRole("dialog", { name: "Stop the import into people?" });
/** Waits until the slow trigger runs. */
const sleeping = (backend: Backend) =>
  expect.poll(() => backend.sql("select count(*) from pg_stat_activity where wait_event = 'PgSleep' and datname = current_database()")).toEqual([["1"]]);

/** Keeps the first part on its way until the gate opens. */
async function hold(page: Page) {
  const { open, opened } = gate();
  await page.route(PARTS, async (route) => {
    await opened;
    await route.continue().catch(() => {});
  });
  return open;
}

test("a file of 50 MB arrives completely, and is never held as a whole", async ({ workspace: page, backend }, info) => {
  test.setTimeout(240_000);
  const path = info.outputPath("people.csv");
  const file = createWriteStream(path);
  const rows = 1_000_000;
  file.write("id,name\n");
  for (let i = 1; i <= rows; i += 1000) {
    const lines = Array.from({ length: 1000 }, (_, n) => `${i + n},"Zoë, number ${i + n} of a long list of names"\n`);
    if (!file.write(lines.join(""))) await once(file, "drain");
  }
  await new Promise((done) => file.end(done));
  expect(file.bytesWritten).toBeGreaterThan(50_000_000);

  await start(page, backend);
  await screen(page).locator("input[type=file]").setInputFiles(path);
  await reviewButton(page).click();
  const cdp = await page.context().newCDPSession(page);
  /** What the page keeps. Decoded text is not in the heap itself, but in the storage behind it. */
  const heap = async () => {
    await cdp.send("HeapProfiler.collectGarbage");
    const { usedSize, backingStorageSize } = await cdp.send("Runtime.getHeapUsage");
    return usedSize + backingStorageSize;
  };
  const before = await heap();
  await importButton(page).click();
  let most = 0;
  let seen = 0;
  while (!(await ended(page, SAVED).isVisible())) {
    most = Math.max(most, await heap());
    // It may be gone at any moment, and a single element would be waited for.
    seen = Math.max(seen, ...(await progress(page).evaluateAll((bars) => bars.map((bar) => (bar as HTMLProgressElement).value))));
    await expect(ended(page, "Nothing was imported").or(button(page, "Try again"))).toHaveCount(0);
    await page.waitForTimeout(100);
  }
  await expect(screen(page)).toContainText("1,000,000 rows added");
  expect(seen).toBeGreaterThan(0);
  expect(most - before).toBeLessThan(25_000_000);
  expect(await backend.sql("select count(*), sum(id), min(name), count(distinct name) from people"))
    .toEqual([["1000000", "500000500000", "Zoë, number 1 of a long list of names", "1000000"]]);
});

test("a lost part and a lost answer neither lose rows nor write them twice", async ({ workspace: page, backend }) => {
  test.setTimeout(60_000);
  await start(page, backend);
  const sent: string[] = [];
  await page.route(PARTS, async (route) => {
    const number = route.request().url().split("/").at(-1)!;
    sent.push(number);
    const first = sent.filter((n) => n === number).length === 1;
    // The answer to the first part is lost, and the second part itself.
    if (first && number === "0") await route.fetch();
    if (first && number < "2") return route.abort();
    await route.continue();
  });
  const rows = 200_000;
  await begin(page, "people.csv", `id,name\n${Array.from({ length: rows }, (_, i) => `${i + 1},${"x".repeat(40)}\n`).join("")}`);
  await expect(screen(page).getByRole("alert")).toContainText("Rustgres is not answering. Trying again…");
  await expect(ended(page, SAVED)).toBeVisible({ timeout: 40_000 });
  expect(sent).toEqual(["0", "0", "1", "1", "2"]);
  await expect(screen(page)).toContainText("200,000 rows added");
  expect(await count(backend)).toBe(rows);
});

test("without any answer it waits, and goes on when the user wants", async ({ workspace: page, backend }) => {
  test.setTimeout(60_000);
  await start(page, backend);
  let lost = true;
  await page.route(PARTS, (route) => (lost ? route.abort() : route.continue()));
  await begin(page, "people.csv", TWO);
  await expect(button(page, "Try again")).toBeVisible({ timeout: 25_000 });
  await expect(screen(page)).toContainText("It keeps what it has for 10 minutes.");
  lost = false;
  await button(page, "Try again").click();
  await expect(ended(page, SAVED)).toBeVisible();
  expect(await count(backend)).toBe(2);
});

test("a lost answer to the end is asked for again", async ({ workspace: page, backend }) => {
  await start(page, backend);
  let asked = 0;
  await page.route(FINISH, async (route) => {
    if (asked++) return route.continue();
    await route.fetch();
    await route.abort();
  });
  await begin(page, "people.csv", TWO);
  await expect(ended(page, SAVED)).toBeVisible();
  await expect(screen(page)).toContainText("2 rows added");
  expect(asked).toBe(2);
  expect(await count(backend)).toBe(2);
});

test("an end that nobody knows is neither a success nor a failure", async ({ workspace: page, backend }) => {
  await start(page, backend);
  let asked = 0;
  await page.route(FINISH, async (route) => {
    if (!asked++) {
      await route.fetch();
      return route.abort();
    }
    // Rustgres was started again meanwhile, and has forgotten the import.
    await route.fulfill({ status: 410, json: { error: { code: "import_ended", message: "This import has ended and cannot go on." } } });
  });
  await begin(page, "people.csv", TWO);
  await expect(ended(page, UNKNOWN)).toBeFocused();
  await expect(screen(page)).toContainText("Look into the table before you import the file again.");
  await expect(screen(page)).not.toContainText("added");
  await button(page, "Open table").click();
  await expect(cell(page, "Zoë")).toBeVisible();
});

test("after an end that nobody knows, the next import deletes nothing by itself", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (7, 'old')`);
  const radio = (name: string) => screen(page).getByRole("radio", { name });
  await page.route(FINISH, async (route) => {
    await route.fetch();
    await route.fulfill({ status: 500, json: { error: { code: "internal", message: "Something went wrong." } } });
    // Then Rustgres was started again, and has forgotten the import.
    await page.unroute(FINISH);
    await page.route(FINISH, (again) =>
      again.fulfill({ status: 410, json: { error: { code: "import_ended", message: "This import has ended and cannot go on." } } }));
  });
  await give(page, "people.csv", TWO);
  await radio("Delete them all first").check();
  await reviewButton(page).click();
  await importButton(page).click();
  await button(page, "Replace all rows").click();
  await expect(ended(page, UNKNOWN)).toBeVisible();
  await button(page, "Back to the choices").click();
  await expect(radio("Keep them, and add the rows of the file")).toBeChecked();
  // The rows were saved, and somebody added one since. Reviewing again without a look keeps it.
  await backend.sql("insert into people values (9, 'newer')");
  await expect(reviewButton(page)).toBeEnabled();
  await reviewButton(page).click();
  await expect(page.getByRole("region", { name: "SQL to run" })).toContainText("INSERT INTO");
  await expect(page.getByRole("region", { name: "SQL to run" })).not.toContainText("DELETE");
});

test("while the end is not known, nothing is claimed", async ({ workspace: page, backend }) => {
  test.setTimeout(60_000);
  await start(page, backend);
  let lost = true;
  await page.route(FINISH, async (route) => {
    if (!lost) return route.continue();
    await route.fetch().catch(() => {});
    await route.abort();
  });
  await begin(page, "people.csv", TWO);
  await expect(button(page, "Try again")).toBeVisible({ timeout: 25_000 });
  await expect(writing(page)).toBeVisible();
  for (const name of [SAVED, "Nothing was imported", "The import was cancelled", UNKNOWN]) await expect(ended(page, name)).toHaveCount(0);
  lost = false;
  await button(page, "Try again").click();
  await expect(screen(page)).toContainText("2 rows added");
  expect(await count(backend)).toBe(2);
});

test("a connection lost while Postgres saves is uncertain, and before that it is not", async ({ workspace: page, backend }) => {
  const kill = "select pg_terminate_backend(pid) from pg_stat_activity where wait_event = 'PgSleep' and datname = current_database()";
  await start(page, backend, `${PEOPLE};${SLOW}`);
  await begin(page, "people.csv", TWO);
  await sleeping(backend);
  await backend.sql(kill);
  await expect(ended(page, "Nothing was imported")).toBeVisible();
  // This one sleeps during COMMIT.
  await backend.sql(`drop trigger slow on people;
    create constraint trigger slow after insert on people deferrable initially deferred for each row execute function slow()`);
  await button(page, "Back to the choices").click();
  await reviewButton(page).click();
  await importButton(page).click();
  await sleeping(backend);
  await backend.sql(kill);
  await expect(ended(page, UNKNOWN)).toBeVisible();
  await expect(screen(page).getByRole("alert")).toContainText("may be in the table or not");
});

test("what Postgres refuses is shown in its words", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE}; insert into people values (2, 'old')`);
  await begin(page, "people.csv", TWO);
  await expect(ended(page, "Nothing was imported")).toBeFocused();
  await expect(screen(page).getByRole("alert")).toContainText('duplicate key value violates unique constraint "people_pkey"');
  await expect(screen(page).getByRole("alert")).toContainText("Key (id)=(2) already exists.");
  expect(await backend.sql("select * from people")).toEqual([["2", "old"]]);
  await expect.poll(() => openImports(backend)).toBe(0);
});

test("cancelling while the file is sent writes nothing", async ({ workspace: page, backend }) => {
  await start(page, backend);
  const release = await hold(page);
  await begin(page, "people.csv", TWO);
  await expect(cancel(page)).toBeFocused();
  await expect(screen(page).getByRole("heading", { name: "Sending the file…" })).toBeVisible();
  expect(await openImports(backend)).toBe(1);
  await cancel(page).click();
  await expect(ended(page, "The import was cancelled")).toBeFocused();
  await expect(screen(page)).toContainText("Nothing was written to public.people.");
  await expect.poll(() => openImports(backend)).toBe(0);
  release();
  // The file and the choices are still there.
  await button(page, "Back to the choices").click();
  await reviewButton(page).click();
  await importButton(page).click();
  await expect(ended(page, SAVED)).toBeVisible();
  expect(await count(backend)).toBe(2);
});

test("cancelling while Postgres writes stops it", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE};${SLOW}`);
  await begin(page, "people.csv", TWO);
  await expect(writing(page)).toBeVisible();
  await sleeping(backend);
  // Nobody can say how far Postgres is, so it must not be told as 0%.
  await expect(progress(page)).not.toHaveAttribute("value");
  await page.keyboard.press("Escape");
  await expect(ended(page, "The import was cancelled")).toBeVisible();
  await expect.poll(() => openImports(backend)).toBe(0);
  expect(await count(backend)).toBe(0);
});

test("cancelling too late says that the rows were saved", async ({ workspace: page, backend }) => {
  await start(page, backend);
  const { open, opened } = gate();
  let asked = 0;
  await page.route(FINISH, async (route) => {
    if (asked++) return route.continue();
    const response = await route.fetch();
    await opened;
    await route.fulfill({ response }).catch(() => {});
  });
  await begin(page, "people.csv", TWO);
  await expect.poll(() => count(backend)).toBe(2);
  await expect(writing(page)).toBeVisible();
  await cancel(page).click();
  await expect(screen(page)).toContainText("It was too late to cancel: the rows had been saved already.");
  await expect(screen(page)).toContainText("2 rows added");
  await expect(ended(page, "The import was cancelled")).toHaveCount(0);
  open();
});

test("closing the tab asks first, and undoes the import", async ({ workspace: page, backend }) => {
  await start(page, backend);
  const release = await hold(page);
  await begin(page, "people.csv", TWO);
  await expect(cancel(page)).toBeVisible();
  const close = page.getByRole("button", { name: "Close Import into people" });
  await close.click();
  await expect(question(page)).toContainText("Closing the tab stops it, and nothing is written to the table.");
  await question(page).getByRole("button", { name: "Cancel" }).click();
  await expect(cancel(page)).toBeVisible();
  expect(await openImports(backend)).toBe(1);
  await close.click();
  await question(page).getByRole("button", { name: "Stop the import" }).click();
  await expect(screen(page)).toHaveCount(0);
  await expect.poll(() => openImports(backend)).toBe(0);
  release();
  expect(await count(backend)).toBe(0);
});

test("a tab closed too late says that the rows were saved", async ({ workspace: page, backend }) => {
  await start(page, backend);
  let asked = 0;
  const { open, opened } = gate();
  await page.route(FINISH, async (route) => {
    if (asked++) return route.continue();
    const response = await route.fetch();
    await opened;
    await route.fulfill({ response }).catch(() => {});
  });
  await begin(page, "people.csv", TWO);
  await expect.poll(() => count(backend)).toBe(2);
  await page.getByRole("button", { name: "Close Import into people" }).click();
  await question(page).getByRole("button", { name: "Stop the import" }).click();
  await expect(page.getByText("It was too late to stop the import into people. Its rows were saved.")).toBeVisible();
  open();
});

test("logging out asks first, and undoes the import", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await hold(page);
  await begin(page, "people.csv", TWO);
  await expect(cancel(page)).toBeVisible();
  const logOut = async () => {
    await page.keyboard.press("Control+k");
    await page.keyboard.type("log out");
    await page.keyboard.press("Enter");
  };
  await logOut();
  await question(page).getByRole("button", { name: "Cancel" }).click();
  await expect(cancel(page)).toBeVisible();
  await logOut();
  await expect(question(page)).toContainText("Logging out stops it");
  await question(page).getByRole("button", { name: "Stop the import" }).click();
  await expect(page.getByLabel("Password")).toBeVisible();
  await expect.poll(() => openImports(backend)).toBe(0);
  expect(await count(backend)).toBe(0);
});

test("closing the page asks first, and undoes the import", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await hold(page);
  await begin(page, "people.csv", TWO);
  await expect(cancel(page)).toBeVisible();
  const asked = page.waitForEvent("dialog");
  await page.close({ runBeforeUnload: true });
  const dialog = await asked;
  expect(dialog.type()).toBe("beforeunload");
  expect(await openImports(backend)).toBe(1);
  const closed = page.waitForEvent("close");
  await dialog.accept();
  await closed;
  await expect.poll(() => openImports(backend)).toBe(0);
  expect(await count(backend)).toBe(0);
});

test("a page closed after the review leaves nothing open", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "people.csv", TWO);
  await reviewButton(page).click();
  await expect(importButton(page)).toBeEnabled();
  expect(await openImports(backend)).toBe(1);
  await page.close({ runBeforeUnload: true });
  await expect.poll(() => openImports(backend)).toBe(0);
});

test("it goes on while another tab is shown", async ({ workspace: page, backend }) => {
  await start(page, backend);
  const release = await hold(page);
  await begin(page, "people.csv", TWO);
  await expect(cancel(page)).toBeVisible();
  await page.getByRole("tab", { name: "query1" }).click();
  await expect(screen(page)).toHaveCount(0);
  release();
  await expect.poll(() => count(backend)).toBe(2);
  await page.getByRole("tab", { name: "Import into people" }).click();
  await expect(ended(page, SAVED)).toBeVisible();
});

test("a table tab offers to load the new rows, and keeps staged changes until then", async ({ workspace: page, backend }) => {
  await backend.sql(`${PEOPLE}; insert into people values (7, 'old')`);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "people").dblclick();
  await cell(page, "old").dblclick();
  await page.getByLabel("Edit value").fill("mine");
  await page.keyboard.press("Enter");
  await openImport(page, "people");
  await begin(page, "people.csv", TWO);
  await expect(ended(page, SAVED)).toBeVisible();
  const offer = page.getByText("Rows were imported after these were read.");
  await button(page, "Open table").click();
  await expect(offer).toBeVisible();
  await expect(cell(page, "mine")).toBeVisible();
  await expect(cell(page, "Zoë")).toHaveCount(0);
  await button(page, "Reload rows").click();
  const discard = page.getByRole("dialog", { name: "Discard 1 change?" });
  await discard.getByRole("button", { name: "Cancel" }).click();
  await expect(cell(page, "mine")).toBeVisible();
  await expect(offer).toBeVisible();
  await button(page, "Reload rows").click();
  await discard.getByRole("button", { name: "Discard changes" }).click();
  await expect(cell(page, "Zoë")).toBeVisible();
  await expect(offer).toHaveCount(0);
  await expect(cell(page, "mine")).toHaveCount(0);

  // Without changes of the user there is nothing to ask about.
  await page.getByRole("tab", { name: "Import into people" }).click();
  await button(page, "Import another file").click();
  await begin(page, "people.csv", "id,name\n3,Bob\n");
  await expect(ended(page, SAVED)).toBeVisible();
  await button(page, "Open table").click();
  await expect(cell(page, "Bob")).toBeVisible();
  await expect(offer).toHaveCount(0);
});

test("many invalid rows are listed, and the keyboard reaches the last", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await begin(page, "people.csv", `id,name\n1,Ann,more\n${"x,Bob\n".repeat(1500)}`);
  await expect(ended(page, "Nothing was imported")).toBeFocused();
  await expect(screen(page)).toContainText(/1,?501 rows are invalid, so nothing was imported\./);
  await expect(screen(page)).toContainText("The first 1,000 of 1,501 invalid rows:");
  await expect(screen(page)).toContainText("Correct the file, or go back and choose to skip invalid rows.");
  const list = page.getByRole("region", { name: "Invalid rows" });
  await expect(list.getByRole("row")).toHaveCount(1001);
  await expect(list.getByRole("row").nth(1).getByRole("cell")).toHaveText(["1", "2", "whole row", "The row has 3 values instead of 2."]);
  await expect(list.getByRole("row").nth(2)).toContainText('invalid input syntax for type integer: "x"');
  await list.focus();
  await page.keyboard.press("End");
  await expect(list.getByRole("row").last()).toBeInViewport();
  expect(await count(backend)).toBe(0);
});

for (const [name, answer] of [
  ["the page of a proxy", { status: 200, contentType: "text/html", body: "<html>Log in</html>" }],
  ["an answer of a proxy to something else", { status: 200, json: {} }],
  ["status 500 of a proxy", { status: 500, body: "oops" }],
  ["status 524 of a proxy", { status: 524, body: "timeout" }],
] as const) {
  test(`${name} in place of the end is not a failure`, async ({ workspace: page, backend }) => {
    await start(page, backend);
    let asked = 0;
    await page.route(FINISH, async (route) => {
      if (asked++) return route.continue();
      await route.fetch();
      await route.fulfill(answer);
    });
    await begin(page, "people.csv", TWO);
    await expect(ended(page, SAVED)).toBeVisible();
    await expect(screen(page)).toContainText("2 rows added");
    expect(asked).toBe(2);
    expect(await count(backend)).toBe(2);
  });
}

test("an answer that breaks off is asked for again", async ({ page, backend, baseURL }) => {
  // A real proxy, that hangs up in the middle of the first answer to a part and to the end.
  const cut = new Set<string>();
  const to = new URL(baseURL!);
  const proxy = createServer((request, response) => {
    const headers = { ...request.headers, host: to.host, ...(request.headers.origin && { origin: to.origin }) };
    const sent = forward({ host: to.hostname, port: to.port, method: request.method, path: request.url, headers }, (answer) => {
      const [what] = /chunks|finish$/.exec(request.url!) ?? [];
      if (!what || cut.has(what)) {
        response.writeHead(answer.statusCode!, answer.headers);
        return answer.pipe(response);
      }
      cut.add(what);
      response.writeHead(answer.statusCode!, { "content-type": "application/json", "content-length": "500" });
      response.write('{"read":2,');
      answer.resume().on("end", () => setTimeout(() => response.destroy(), 100));
    });
    sent.on("error", () => response.destroy());
    request.pipe(sent);
  });
  await new Promise<void>((done) => proxy.listen(0, "127.0.0.1", done));
  try {
    await backend.connect();
    await page.goto(`http://127.0.0.1:${(proxy.address() as AddressInfo).port}/`);
    await page.getByLabel("Password").fill(PASSWORD);
    await page.getByRole("button", { name: "Log in" }).click();
    await expect(treeItem(page, "public")).toBeVisible();
    await start(page, backend);
    await begin(page, "people.csv", TWO);
    await expect(ended(page, SAVED)).toBeVisible();
    expect([...cut]).toEqual(["chunks", "finish"]);
    expect(await count(backend)).toBe(2);
  } finally {
    proxy.closeAllConnections();
    proxy.close();
  }
});

/** Lets the end be reached on the server, and keeps the answer from the page. */
async function silence(page: Page) {
  await page.route(FINISH, async (route) => void (await route.fetch().catch(() => {})));
}

test("a page in place of the answer to a cancel is not a cancelled import", async ({ workspace: page, backend }) => {
  await start(page, backend);
  let asked = 0;
  await page.route(FINISH, async (route) => {
    if (asked++) return route.continue();
    await route.fetch();
  });
  let undone = 0;
  await page.route(ONE_IMPORT, (route) => (undone++ ? route.continue() : route.fulfill({ status: 200, body: "<html>Log in</html>" })));
  await begin(page, "people.csv", TWO);
  await expect.poll(() => count(backend)).toBe(2);
  await cancel(page).click();
  await expect(screen(page)).toContainText("It was too late to cancel: the rows had been saved already.");
});

test("cancelling without an answer ends with what is known", async ({ workspace: page, backend }) => {
  test.setTimeout(60_000);
  await start(page, backend);
  await silence(page);
  await page.route(ONE_IMPORT, (route) => route.abort());
  await begin(page, "people.csv", TWO);
  await expect.poll(() => count(backend)).toBe(2);
  await cancel(page).click();
  await expect(ended(page, UNKNOWN)).toBeVisible({ timeout: 30_000 });
});

test("a tab closed without an answer says that nobody knows", async ({ workspace: page, backend }) => {
  test.setTimeout(60_000);
  await start(page, backend);
  await silence(page);
  await page.route(ONE_IMPORT, (route) => route.abort());
  await begin(page, "people.csv", TWO);
  await expect.poll(() => count(backend)).toBe(2);
  await page.getByRole("button", { name: "Close Import into people" }).click();
  await question(page).getByRole("button", { name: "Stop the import" }).click();
  await expect(page.getByText("Nobody can tell whether the rows of the import into people were saved.")).toBeVisible({ timeout: 30_000 });
});

test("a tab closed after the login has run out says that nobody knows", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await silence(page);
  await page.route(ONE_IMPORT, (route) =>
    route.fulfill({ status: 401, json: { error: { code: "login_required", message: "Log in first." } } }));
  await begin(page, "people.csv", TWO);
  await expect.poll(() => count(backend)).toBe(2);
  await page.getByRole("button", { name: "Close Import into people" }).click();
  await question(page).getByRole("button", { name: "Stop the import" }).click();
  await expect(page.getByText("Nobody can tell whether the rows of the import into people were saved.")).toBeVisible();
});

test("an import that ends behind the question says that its rows were saved", async ({ workspace: page, backend }) => {
  await start(page, backend);
  const { open, opened } = gate();
  await page.route(FINISH, async (route) => {
    await opened;
    await route.continue();
  });
  await begin(page, "people.csv", TWO);
  await page.getByRole("button", { name: "Close Import into people" }).click();
  await expect(question(page)).toBeVisible();
  open();
  await expect(page.locator(".import h2")).toHaveText(SAVED);
  await question(page).getByRole("button", { name: "Stop the import" }).click();
  await expect(screen(page)).toHaveCount(0);
  await expect(page.getByText("It was too late to stop the import into people. Its rows were saved.")).toBeVisible();
});

test("a page closed while Postgres writes lets it finish", async ({ workspace: page, backend }) => {
  await start(page, backend, `${PEOPLE};${SLOW.replace("30", "2")}`);
  await begin(page, "people.csv", "id,name\n1,Ann\n");
  await sleeping(backend);
  const asked = page.waitForEvent("dialog");
  await page.close({ runBeforeUnload: true });
  await (await asked).accept();
  await expect.poll(() => count(backend)).toBe(1);
});

test("a table tab does not claim that rows were imported when nobody knows", async ({ workspace: page, backend }) => {
  await backend.sql(`${PEOPLE}; insert into people values (7, 'old')`);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "people").dblclick();
  await cell(page, "old").dblclick();
  await page.getByLabel("Edit value").fill("mine");
  await page.keyboard.press("Enter");
  await openImport(page, "people");
  let asked = 0;
  await page.route(FINISH, (route) =>
    asked++ ? route.fulfill({ status: 410, json: { error: { code: "import_ended", message: "This import has ended." } } }) : route.abort());
  await begin(page, "people.csv", TWO);
  await expect(ended(page, UNKNOWN)).toBeVisible();
  await button(page, "Open table").click();
  await expect(page.getByText("An import may have changed the table after these rows were read.")).toBeVisible();
  await expect(page.getByText("Rows were imported")).toHaveCount(0);
  await expect(cell(page, "mine")).toBeVisible();
  await expect(button(page, "Reload rows")).toBeVisible();
});

test("deleting the connection says that an import is stopped", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await hold(page);
  await begin(page, "people.csv", TWO);
  await expect(cancel(page)).toBeVisible();
  const choose = async () => {
    await page.keyboard.press("Control+k");
    await page.keyboard.type("delete connection");
    await page.keyboard.press("Enter");
  };
  await choose();
  const dialog = page.getByRole("dialog", { name: "Delete shop?" });
  await expect(dialog).toContainText("It also stops the import into people.");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await cancel(page).click();
  await expect(ended(page, "The import was cancelled")).toBeVisible();
  await choose();
  await expect(dialog).toBeVisible();
  await expect(dialog).not.toContainText("import");
});

test("a double click or a key that is held does not confirm the review", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await give(page, "people.csv", TWO);
  await expect(reviewButton(page)).toBeEnabled();
  const sent: string[] = [];
  page.on("request", (request) => sent.push(request.url()));
  const box = (await reviewButton(page).boundingBox())!;
  const at = [box.x + box.width * 0.75, box.y + box.height / 2] as const;
  await page.mouse.click(...at);
  await expect(importButton(page)).toBeEnabled();
  await page.mouse.click(...at, { clickCount: 2 });
  await page.waitForTimeout(300);
  await expect(importButton(page)).toBeVisible();

  await button(page, "Back to the choices").click();
  await reviewButton(page).focus();
  for (let i = 0; i < 20; i++) {
    await page.keyboard.down("Enter");
    await page.waitForTimeout(30);
  }
  await page.keyboard.up("Enter");
  await expect(importButton(page)).toBeFocused();
  expect(sent.filter((url) => url.includes("/chunks/"))).toEqual([]);
  await page.keyboard.press("Enter");
  await expect(ended(page, SAVED)).toBeVisible();
});

test("another file is asked for, and the old one is not ready again", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await begin(page, "people.csv", TWO);
  await expect(ended(page, SAVED)).toBeVisible();
  const chooser = page.waitForEvent("filechooser");
  await button(page, "Import another file").click();
  const files = await chooser;
  await expect(screen(page)).toContainText("Choose a file first.");
  await expect(screen(page)).not.toContainText("people.csv");
  await expect(reviewButton(page)).toBeDisabled();
  await files.setFiles({ name: "more.csv", mimeType: "", buffer: Buffer.from("id,name\n3,Bob\n") });
  await expect(target(page, "id")).toHaveValue("id");
  await expect(reviewButton(page)).toBeEnabled();
});

test("the focus stays when the button that had it is gone", async ({ workspace: page, backend }) => {
  test.setTimeout(60_000);
  await start(page, backend);
  await give(page, "people.csv", Buffer.from("id,name\n1,Zo\xeb\n", "latin1"));
  await button(page, "Read it as Windows-1252, Western European").press("Enter");
  await expect(target(page, "id")).toHaveValue("id");
  await expect(field(page, "Encoding")).toBeFocused();
  let lost = true;
  await page.route(PARTS, (route) => (lost ? route.abort() : undefined));
  await reviewButton(page).click();
  await importButton(page).click();
  await expect(button(page, "Try again")).toBeVisible({ timeout: 25_000 });
  lost = false;
  await button(page, "Try again").press("Enter");
  await expect(button(page, "Try again")).toHaveCount(0);
  await expect(cancel(page)).toBeFocused();
});
