import type { Locator, Page } from "@playwright/test";
import { expect, type Backend } from "./fixtures";

export const editor = (page: Page) => page.getByRole("textbox", { name: "SQL" });
export const status = (page: Page) => page.getByRole("status", { name: "Tab status" });
export const cell = (page: Page, name: string) => page.getByRole("gridcell", { name, exact: true });
export const cells = (page: Page) => page.getByRole("gridcell");
export const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });
export const treeItem = (page: Page, name: string) => page.getByRole("treeitem", { name, exact: true });
export const menuItem = (page: Page, name: string) => page.getByRole("menuitem", { name, exact: true });

export async function run(page: Page, sql: string) {
  // The editor keeps a selection of its own, which it puts back when it gets the focus.
  await editor(page).press("Control+a");
  await editor(page).fill(sql);
  const reply = page.waitForResponse((r) => r.url().endsWith("/run"));
  await page.keyboard.press("Control+Shift+Enter");
  await (await reply).finished();
  await expect(status(page)).toContainText(" ms");
}

/** Has the server close the result of the first tab, as it does after five minutes without use. The page is not told. */
export async function expire(backend: Backend) {
  let tab: { id: string; connectionId: string } | undefined;
  // A new tab is saved after a short pause.
  await expect.poll(async () => ([tab] = await (await backend.api.get("/api/tabs")).json())).not.toHaveLength(0);
  const { id, connectionId } = tab!;
  const reply = await backend.api.post(`/api/tabs/${id}/run`, { data: { connectionId, script: "select 'something else'" } });
  expect(await reply.text()).toContain("something else");
}

/** Waits until Postgres itself sleeps in a statement. A stop before that is told in other words. */
export const sleeping = (backend: Backend) =>
  expect.poll(() => backend.sql("select count(*) from pg_stat_activity where wait_event = 'PgSleep' and datname = current_database()")).toEqual([["1"]]);

/** Runs a command by its name. */
export async function command(page: Page, name: string) {
  await page.keyboard.press("Control+k");
  await page.keyboard.type(name);
  await page.keyboard.press("Enter");
}

/** Opens the panel for exports. */
export async function exportPanel(page: Page) {
  await button(page, "Export…").click();
  const panel = page.getByRole("dialog", { name: /^Export / });
  await expect(panel).toBeVisible();
  return panel;
}

/** Waits until reviewed changes are saved and the rows are back. The button that opened the review is gone long before. */
export async function applied(page: Page) {
  await expect(page.getByRole("region", { name: "Review" })).toHaveCount(0);
  await expect(cells(page).first()).toBeVisible();
}

/** Settings are saved after a short pause. */
export const saved = (page: Page, name: string) =>
  page.waitForResponse((r) => r.request().method() === "PUT" && r.url().endsWith(`/settings/${name}`) && r.ok());

/** Waits until a tab is saved with such a text. A new tab is saved while it is still empty, too. */
export const textSaved = (page: Page, matches: (sql: string) => boolean) =>
  page.waitForResponse(
    (r) => r.request().method() === "PUT" && r.url().includes("/api/tabs/") && matches(r.request().postDataJSON().sql) && r.ok(),
  );

/** Changes something in Settings and waits until it is kept. */
export async function setting(page: Page, category: string, change: (dialog: ReturnType<Page["getByRole"]>) => Promise<unknown>) {
  await page.keyboard.press("Control+,");
  const dialog = page.getByRole("dialog", { name: "Settings" });
  await dialog.getByRole("tab", { name: category }).click();
  const kept = saved(page, "preferences");
  await change(dialog);
  await kept;
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
}

/**
 * Presses a shortcut after a dialog was closed, but before the page is told so. The browser does that
 * a little later, and keys can come first.
 */
export const justBeforeClosed = (dialog: Locator, keys: { code: string; altKey?: boolean; ctrlKey?: boolean }) =>
  dialog.evaluate((element, keys) => {
    const press = () => window.dispatchEvent(new KeyboardEvent("keydown", keys));
    element.addEventListener("close", press, { capture: true, once: true });
  }, keys);
