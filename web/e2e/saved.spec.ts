import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures";
import { button, cell, editor, justBeforeClosed, menuItem } from "./helpers";

const list = (page: Page) => page.getByRole("region", { name: "Saved queries" });
const dialog = (page: Page) => page.getByRole("dialog");
const row = (page: Page, name: string) => list(page).getByRole("listitem").filter({ hasText: name });

async function save(page: Page, sql: string, name: string, folder = "") {
  await editor(page).fill(sql);
  await page.keyboard.press("Control+s");
  await dialog(page).getByLabel("Name").fill(name);
  await dialog(page).getByLabel("Folder").fill(folder);
  await dialog(page).getByRole("button", { name: "Save", exact: true }).click();
  await expect(dialog(page)).toHaveCount(0);
}

test("queries are saved, found, opened and run", async ({ workspace: page }) => {
  await save(page, "select 'revenue'", "Revenue", "Reports");
  await expect(page.getByRole("tab", { name: "Revenue" })).toBeVisible();
  await page.keyboard.press("Alt+n");
  await save(page, "select 'stock'", "Stock level");
  await page.getByRole("tab", { name: "Saved" }).click();
  await expect(list(page).getByRole("listitem")).toHaveCount(2);
  await expect(list(page)).toContainText("Reports");
  await list(page).getByRole("searchbox", { name: "Search saved queries" }).fill("rev");
  await expect(list(page).getByRole("listitem")).toHaveCount(1);
  await row(page, "Revenue").getByRole("button", { name: /^Revenue/ }).click();
  await expect(editor(page)).toHaveText("select 'revenue'");
  await row(page, "Revenue").click({ button: "right" });
  await menuItem(page, "Run").click();
  await expect(cell(page, "revenue")).toBeVisible();
  await page.reload();
  await expect(list(page).getByRole("listitem")).toHaveCount(2);
});

test("a shortcut works right after a query was saved", async ({ workspace: page }) => {
  await editor(page).fill("select 'first'");
  await page.keyboard.press("Control+s");
  await dialog(page).getByLabel("Name").fill("First");
  await justBeforeClosed(dialog(page), { code: "KeyN", altKey: true });
  await dialog(page).getByRole("button", { name: "Save", exact: true }).click();
  await expect(dialog(page)).toHaveCount(0);
  // Without a new tab, this would replace the first query.
  await save(page, "select 'second'", "Second");
  await page.getByRole("tab", { name: "Saved" }).click();
  await expect(list(page).getByRole("listitem")).toHaveCount(2);
});

test("a saved query is changed, made a favourite and deleted", async ({ workspace: page }) => {
  await save(page, "select 1", "Daily check");
  await editor(page).fill("select 2");
  await page.keyboard.press("Control+s");
  await expect(dialog(page).getByLabel("Name")).toHaveValue("Daily check");
  await dialog(page).getByRole("button", { name: "Save", exact: true }).click();
  await page.getByRole("tab", { name: "Saved" }).click();
  await expect(list(page).getByRole("listitem")).toHaveCount(1);

  await row(page, "Daily check").click({ button: "right" });
  await menuItem(page, "Edit…").click();
  await dialog(page).getByLabel("Name").fill("Morning check");
  await expect(dialog(page).getByLabel("SQL")).toHaveValue("select 2");
  await dialog(page).getByRole("button", { name: "Save", exact: true }).click();
  await row(page, "Morning check").getByRole("button", { name: "Add to favourites" }).click();
  await expect(list(page).getByRole("heading", { name: "Favourites" })).toBeVisible();

  await row(page, "Morning check").first().click({ button: "right" });
  await menuItem(page, "Delete…").click();
  await dialog(page).getByRole("button", { name: "Delete query" }).click();
  await expect(list(page)).toContainText("No saved queries yet");
});

test("a query needs a name", async ({ workspace: page }) => {
  await editor(page).fill("select 1");
  await button(page, "Save").click();
  await dialog(page).getByLabel("Name").fill("  ");
  await dialog(page).getByRole("button", { name: "Save", exact: true }).click();
  await expect(dialog(page).getByLabel("Name")).toHaveAccessibleDescription("Enter a name.");
});
