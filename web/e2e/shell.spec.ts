import type { Page } from "@playwright/test";
import { expect, login, test } from "./fixtures";
import { sleeping } from "./helpers";

const editor = (page: Page) => page.getByRole("textbox", { name: "SQL" });
const status = (page: Page) => page.getByRole("status", { name: "Tab status" });
const toolbar = (page: Page) => page.getByRole("toolbar", { name: "Query" });
/** Settings are saved after a short pause. */
const saved = (page: Page, name: string) =>
  page.waitForResponse((r) => r.request().method() === "PUT" && r.url().endsWith(`/settings/${name}`) && r.ok());

test("the toolbar runs, runs everything and stops", async ({ workspace: page, backend }) => {
  await editor(page).fill("select 'one';\nselect 'two';");
  await toolbar(page).getByRole("button", { name: "Run", exact: true }).click();
  await expect(page.getByRole("gridcell", { name: "two" })).toBeVisible();
  await expect(page.getByRole("tab", { name: "Result 1" })).toHaveCount(0);
  await toolbar(page).getByRole("button", { name: "Run all" }).click();
  await expect(page.getByRole("tab", { name: "Result 1" })).toBeVisible();

  const stop = toolbar(page).getByRole("button", { name: "Stop" });
  await expect(stop).toBeDisabled();
  await editor(page).fill("select pg_sleep(30)");
  await toolbar(page).getByRole("button", { name: "Run", exact: true }).click();
  await expect(status(page)).toContainText("Running");
  await sleeping(backend);
  await stop.click();
  await expect(status(page)).toContainText("Cancelled");
  await expect(page.getByRole("alert")).toContainText("The statement was cancelled.");
  await expect(stop).toBeDisabled();
});

test("the sidebar switches between its lists and remembers the last one", async ({ workspace: page }) => {
  const lists = page.getByRole("tablist", { name: "Sidebar" });
  await expect(lists.getByRole("tab", { name: "Explorer" })).toHaveAttribute("aria-selected", "true");
  const kept = saved(page, "layout");
  await lists.getByRole("tab", { name: "History" }).click();
  await expect(page.getByRole("tree")).toHaveCount(0);
  await kept;
  await page.reload();
  await expect(lists.getByRole("tab", { name: "History" })).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("Tab");
  await lists.getByRole("tab", { name: "History" }).press("ArrowLeft");
  await expect(page.getByRole("tree")).toBeVisible();
});

test("the results panel can be put away and comes back with the next run", async ({ workspace: page }) => {
  const divider = page.getByRole("separator", { name: "Editor height" });
  await expect(divider).toBeVisible();
  const kept = saved(page, "layout");
  await page.getByRole("button", { name: "Hide results" }).click();
  await expect(divider).toHaveCount(0);
  await kept;
  await page.reload();
  await expect(page.getByRole("button", { name: "Show results" })).toBeVisible();
  await expect(divider).toHaveCount(0);
  await editor(page).fill("select 'back'");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("gridcell", { name: "back" })).toBeVisible();
  await page.keyboard.press("Alt+j");
  await expect(page.getByRole("gridcell", { name: "back" })).toHaveCount(0);
  await page.keyboard.press("Alt+j");
  await expect(page.getByRole("gridcell", { name: "back" })).toBeVisible();
});

test("light is the first theme, also on a dark system", async ({ page, backend }) => {
  await backend.connect();
  await page.route("**/api/settings/theme", (route) => route.fulfill({ json: { value: null } }));
  await login(page);
  await expect(editor(page)).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.dataset.theme)).toBe("light");
});

test("the interface uses its own fonts and nothing from elsewhere", async ({ workspace: page }) => {
  const loaded = await page.evaluate(async () => {
    await document.fonts.ready;
    return [...document.fonts].filter((font) => font.status === "loaded").map((font) => font.family.replaceAll('"', ""));
  });
  expect(loaded).toContain("Inter Variable");
  expect(loaded).toContain("JetBrains Mono Variable");
  const hosts = await page.evaluate(() => performance.getEntriesByType("resource").map((e) => new URL(e.name).host));
  expect([...new Set(hosts)]).toEqual([new URL(page.url()).host]);
});

test("the cursor's position is shown", async ({ workspace: page }) => {
  await editor(page).fill("select 1,\n  2");
  await expect(page.getByText("Ln 2, Col 4")).toBeVisible();
});
