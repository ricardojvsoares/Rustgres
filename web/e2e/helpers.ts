import type { Locator, Page } from "@playwright/test";
import { expect } from "./fixtures";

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
