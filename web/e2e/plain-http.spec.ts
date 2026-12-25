import { readFile } from "node:fs/promises";
import { expect, PASSWORD, server, test } from "./fixtures";
import { button, cell, editor, run, treeItem } from "./helpers";
import { give, openImport, rows } from "./importing";

// Browsers keep some functions for HTTPS and for this computer. The other tests use an address of
// this computer, so they always have them. This name leads to the same server, but is any other name.
const NAME = "rustgres.test";
test.use({ launchOptions: { args: [`--host-resolver-rules=MAP ${NAME} 127.0.0.1`] } });

test("everything works over plain HTTP from another computer", async ({ page, backend, baseURL }) => {
  test.slow();
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await backend.sql("create table people(id int primary key, name text); insert into people values (1, 'Ann'), (2, 'Bob')");

  const address = new URL(baseURL!);
  address.hostname = NAME;
  await page.goto(address.href);
  expect(await page.evaluate(() => isSecureContext)).toBe(false);
  await page.getByLabel("Password").fill(PASSWORD);
  await button(page, "Log in").click();
  await page.getByLabel("Address").fill(
    `postgres://${server.user}:${server.password}@${server.host}:${server.port}/${backend.database}?sslmode=disable`,
  );
  await button(page, "Save and connect").click();
  await expect(treeItem(page, "people")).toBeVisible();
  expect(errors).toEqual([]);
  await run(page, "select 'row ' || g as word from generate_series(1, 2000) g");

  // Reading the clipboard is not possible here, so the copy is pasted.
  await cell(page, "row 2").click();
  await page.keyboard.press("Control+c");
  await editor(page).press("Control+a");
  await page.keyboard.press("Control+v");
  await expect(editor(page)).toHaveText("row 2");

  // Only a result of several pages is exported by the server, under an id of its own.
  const waiting = page.waitForEvent("download");
  await button(page, "Export CSV").click();
  expect(await readFile(await (await waiting).path(), "utf8")).toMatch(/^word\r\nrow 1\r\n[^]*\r\nrow 2000\r\n$/);

  await treeItem(page, "people").click();
  await cell(page, "Bob").dblclick();
  await page.getByLabel("Edit value").fill("Zoë");
  await page.keyboard.press("Enter");
  await button(page, "Add row").click();
  await button(page, "Review 2 changes").click();
  await expect(page.getByRole("region", { name: "Review" })).toContainText(`SET "name" = 'Zoë'`);

  await openImport(page, "people");
  await give(page, "people.csv", "id,name\n3,Eve\n");
  await expect(rows(page)).toContainText("Eve");
  await expect(page.getByRole("alert")).toHaveCount(0);
  expect(errors).toEqual([]);
});
