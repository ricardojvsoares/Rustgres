import type { Page } from "@playwright/test";
import { expect, PASSWORD, server, test } from "./fixtures";
import { button, cell, cells, editor, run, treeItem } from "./helpers";

// Browsers have an interface for the clipboard only over HTTPS and on this computer. As in
// plain-http.spec.ts, this name leads to the same server, but is any other name.
const NAME = "rustgres.test";
test.use({ launchOptions: { args: [`--host-resolver-rules=MAP ${NAME} 127.0.0.1`] } });

const LONG = 1_100_000;
const input = (page: Page) => page.getByRole("textbox", { name: "Edit value" });

test("over plain HTTP a copy that ends late leaves what is typed alone", async ({ page, backend, baseURL }) => {
  test.slow();
  await backend.sql(`create table notes(id int primary key, body text, name text);
    insert into notes select g, g || repeat('x', ${LONG}), 'name ' || g from generate_series(1, 5) g`);
  const address = new URL(baseURL!);
  address.hostname = NAME;
  await page.goto(address.href);
  expect(await page.evaluate(() => [isSecureContext, typeof navigator.clipboard])).toEqual([false, "undefined"]);
  await page.getByLabel("Password").fill(PASSWORD);
  await button(page, "Log in").click();
  await page.getByLabel("Address").fill(
    `postgres://${server.user}:${server.password}@${server.host}:${server.port}/${backend.database}?sslmode=disable`,
  );
  await button(page, "Save and connect").click();
  await expect(treeItem(page, "notes")).toBeVisible();

  /** Holds the long values until `go` is called. */
  const hold = async () => {
    let go = () => {};
    const open = new Promise<void>((done) => (go = done));
    await page.route("**/cells", async (route) => {
      await open;
      await route.continue();
    }, { times: 1 });
    const asked = page.waitForRequest("**/cells");
    return { asked, go: async () => {
      const answer = page.waitForResponse("**/cells");
      go();
      await (await answer).finished();
    } };
  };

  // In the editor of a cell.
  await treeItem(page, "notes").click();
  await cells(page).nth(4).click();
  const first = await hold();
  await page.keyboard.press("Control+c");
  await first.asked;
  await cell(page, "name 4").click();
  await page.keyboard.type("half");
  await first.go();
  await page.waitForTimeout(300);
  await page.keyboard.type(" done");
  await expect(input(page)).toBeFocused();
  await expect(input(page)).toHaveValue("half done");
  await expect(page.getByRole("alert")).toHaveCount(0);
  await page.keyboard.press("Enter");
  await expect(cell(page, "half done")).toBeVisible();
  // Reading the clipboard is not possible here, so the copy is pasted.
  await cell(page, "name 5").click();
  await page.keyboard.press("F2");
  await page.keyboard.press("Control+a");
  await page.keyboard.press("Control+v");
  expect(await input(page).inputValue()).toBe(`2${"x".repeat(LONG)}`);
  await page.keyboard.press("Escape");

  // In the SQL editor, which has its own way to copy, with and without a selection.
  await page.keyboard.press("Alt+n");
  await run(page, `select repeat('y', ${LONG}) as body`);
  for (const keys of [[], ["Control+a"]]) {
    await cells(page).first().click();
    const second = await hold();
    await page.keyboard.press("Control+c");
    await second.asked;
    await editor(page).fill("select 1");
    for (const key of keys) await page.keyboard.press(key);
    await second.go();
    await page.waitForTimeout(300);
    await expect(editor(page)).toBeFocused();
    await page.keyboard.type("2");
    await expect(editor(page)).toHaveText(keys.length ? "2" : "select 12");
    await expect(page.getByRole("alert")).toHaveCount(0);
    await page.keyboard.press("Control+a");
    await page.keyboard.press("Control+v");
    await expect.poll(async () => (await editor(page).textContent())!.startsWith("yyyyyyyy")).toBe(true);
  }
});
