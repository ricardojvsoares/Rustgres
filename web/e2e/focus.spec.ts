import type { Page } from "@playwright/test";
import { expect, test, type Backend } from "./fixtures";
import { button, cell, cells, treeItem } from "./helpers";

// The focus stays in the grid, or goes where the user went. Without it, the keys do nothing.

const grid = (page: Page) => page.getByRole("grid");
const active = (page: Page) => page.locator("[role=gridcell].active");
const input = (page: Page) => page.getByRole("textbox", { name: "Edit value" });
const review = (page: Page) => page.getByRole("button", { name: /^Review/ });

const PEOPLE = `create table people(id int primary key, name text, twice int generated always as (id * 2) stored);
  insert into people select g, 'name ' || g from generate_series(1, 5) g`;

async function openTable(page: Page, backend: Backend, script = PEOPLE, name = "people") {
  await backend.sql(script);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, name).click();
  await expect(cells(page).first()).toBeVisible();
}

test("Escape in the field of a cell gives the focus to the grid", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "name 2").click();
  await page.keyboard.type("dropped");
  await page.keyboard.press("Escape");
  await expect(input(page)).toHaveCount(0);
  await expect(grid(page)).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(active(page)).toHaveText("name 3");
  await page.keyboard.press("F2");
  await expect(input(page)).toHaveValue("name 3");
  await page.keyboard.press("Escape");
  await page.keyboard.type("kept");
  await page.keyboard.press("Enter");
  await expect(cell(page, "kept")).toHaveClass(/changed/);
  await expect(review(page)).toHaveText("Review 1 change");
});
