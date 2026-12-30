import { expect, PASSWORD, server, test } from "./fixtures";
import { button, cell, menuItem, treeItem } from "./helpers";

// Browsers have an interface for the clipboard only over HTTPS and on this computer. As in
// plain-http.spec.ts, this name leads to the same server, but is any other name.
const NAME = "rustgres.test";
test.use({ launchOptions: { args: [`--host-resolver-rules=MAP ${NAME} 127.0.0.1`] } });

test("over plain HTTP the key pastes, and the menu says so", async ({ page, backend, baseURL }) => {
  await backend.sql("create table people(id int primary key, name text); insert into people select g, 'name ' || g from generate_series(1, 5) g");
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
  await treeItem(page, "people").click();
  await cell(page, "name 1").click();
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("Control+c");
  await cell(page, "name 3").click({ button: "right" });
  await menuItem(page, "Paste").click();
  await expect(page.getByRole("alert")).toContainText("Select the cell and press Ctrl+V.");
  await cell(page, "name 3").click();
  await page.keyboard.press("Control+v");
  await expect(cell(page, "name 1")).toHaveCount(2);
  await expect(cell(page, "name 2")).toHaveCount(2);
});
