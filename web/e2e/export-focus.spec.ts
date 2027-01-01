import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures";
import { button, cell, command, editor, exportPanel, expire, run, status, treeItem } from "./helpers";

// An export takes the focus from nobody, and leaves nobody without one.

const grid = (page: Page) => page.getByRole("grid");
const MANY = "select g as n, 'row ' || g as label from generate_series(1, 3000) g";
/** Goes on until it is stopped. */
const SLOW = "select g, case when g > 1500 then pg_sleep(20) end from generate_series(1, 3000) g";
const exporting = (page: Page) => expect(status(page)).toContainText("Exporting");
const ended = (page: Page) => expect(status(page)).not.toContainText(/Exporting|Stopping/);

test("closing the panel gives the focus back to where it was", async ({ workspace: page }) => {
  await run(page, MANY);
  for (const [place, focus] of [[grid(page), () => cell(page, "row 2").click()], [editor(page), () => editor(page).focus()]] as const) {
    await focus();
    await command(page, "Export…");
    await expect(page.getByRole("dialog", { name: "Export query1" })).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(place).toBeFocused();
  }
  await exportPanel(page);
  await button(page, "Cancel").click();
  await expect(button(page, "Export…")).toBeFocused();
});

for (const kind of ["query", "table"] as const) {
  test(`the grid of a ${kind} has the focus while an export from the panel goes on, and after it`, async ({ workspace: page, backend }) => {
    if (kind === "query") await run(page, MANY);
    else {
      await backend.sql("create table t(id int primary key); insert into t select generate_series(1, 3000)");
      await button(page, "Refresh all schemas").click();
      await treeItem(page, "t").click();
    }
    await expect(grid(page)).toBeVisible();
    let go = () => {};
    const held = new Promise<void>((resolve) => (go = resolve));
    await page.route(/exports\/[^/]+$/, async (route) => {
      await held;
      await route.continue();
    });
    await exportPanel(page);
    const file = page.waitForEvent("download");
    await page.keyboard.press("Enter");
    await file;
    await exporting(page);
    await expect(grid(page)).toBeFocused();
    await page.keyboard.press("ArrowDown");
    go();
    await ended(page);
    await expect(grid(page)).toBeFocused();
    await expect(page.locator("[role=gridcell].active")).toHaveText("2");
  });
}

test("the end of an export leaves the focus where the user went", async ({ workspace: page, backend }) => {
  await run(page, SLOW);
  await exportPanel(page);
  await page.keyboard.press("Enter");
  await exporting(page);
  await editor(page).press("Control+End");
  await page.keyboard.type(" -- a");
  // Stopped from outside, so that no key does it here.
  await expect.poll(async () => {
    const [tab] = await (await backend.api.get("/api/tabs")).json();
    return !!tab && (await backend.api.post(`/api/tabs/${tab.id}/cancel`)).ok();
  }).toBe(true);
  await ended(page);
  await page.keyboard.type("b");
  await expect(editor(page)).toHaveText(`${SLOW} -- ab`);
});

test("Stop leaves the focus where it was", async ({ workspace: page }) => {
  for (const [place, focus] of [[grid(page), () => cell(page, "2").click()], [editor(page), () => editor(page).focus()]] as const) {
    for (const stop of [() => page.keyboard.press("Escape"), () => button(page, "Stop Esc").click(), () => button(page, "Stop").click()]) {
      await run(page, SLOW);
      await focus();
      await command(page, "Export CSV");
      await exporting(page);
      // Not before Postgres works on it.
      await page.waitForTimeout(300);
      await stop();
      await ended(page);
      await expect(place).toBeFocused();
    }
  }
});

test("a panel that is closed while the rows are read again leaves the focus beside them", async ({ workspace: page, backend }) => {
  await backend.sql("create table t as select generate_series(1, 3000) as a");
  await run(page, "select * from t");
  await expire(backend);
  const connectionId = await backend.connect({ name: "holder" });
  const hold = (script: string) => backend.api.post("/api/tabs/holder/run", { data: { connectionId, script } });
  await (await hold("begin; lock table t")).text();
  const panel = await exportPanel(page);
  await page.keyboard.press("Enter");
  // The first try finds out that the result is closed.
  await button(page, "Read again and export").click();
  await expect(panel.getByRole("status")).toHaveText("Reading the rows again…");
  await page.keyboard.press("Escape");
  await expect(status(page)).toContainText("Cancelled");
  await hold("rollback");
  await expect(grid(page)).toBeFocused();
});

test("rows that were read again for an export have the focus", async ({ workspace: page, backend }) => {
  await run(page, MANY);
  await expire(backend);
  await cell(page, "row 2").click();
  await command(page, "Export CSV");
  const file = page.waitForEvent("download");
  await button(page, "Read again and export").click();
  await file;
  await ended(page);
  await expect(grid(page)).toBeFocused();
});
