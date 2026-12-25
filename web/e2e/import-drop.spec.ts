import { mkdirSync, writeFileSync } from "node:fs";
import type { Locator, Page } from "@playwright/test";
import { expect, test, type Backend } from "./fixtures";
import { button, editor, treeItem } from "./helpers";
import { begin, gate, openImport, rows, screen, target } from "./importing";

type Drop = { files?: string[]; text?: string };

/** Drags something from outside the browser over the middle of an element, as the system does. */
async function drag(page: Page, over: Locator, { files, text }: Drop, drop = true) {
  const box = (await over.boundingBox())!;
  const at = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  const items = text === undefined ? [] : [{ mimeType: "text/plain", data: text }];
  const data = { items, files, dragOperationsMask: 1 };
  const cdp = await page.context().newCDPSession(page);
  for (const type of ["dragEnter", "dragOver", ...(drop ? ["drop"] : [])] as const) {
    await cdp.send("Input.dispatchDragEvent", { type: type as "drop", ...at, data });
  }
}

const PEOPLE = "create table people(id int primary key, name text)";
const notice = (page: Page, text: string) => page.getByText(text, { exact: true });

/** Opens the rows of the table and writes a file to drop on them. */
async function start(page: Page, backend: Backend, path: string, content = "id,name\n1,Ann\n") {
  writeFileSync(path, content);
  await backend.sql(PEOPLE);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "people").dblclick();
  await expect(page.getByRole("tab", { name: "people", exact: true })).toBeVisible();
  // A drop is lost when what is under it is replaced at that moment.
  await expect(page.getByRole("grid", { name: "Rows" })).toBeVisible();
}

const table = (page: Page) => page.locator(".table[data-takes-files]");

test("a file dropped on a table opens the import into it", async ({ workspace: page, backend }, info) => {
  const file = info.outputPath("people.csv");
  await start(page, backend, file);
  const url = page.url();
  const marked = page.locator("[data-dropping]");
  await drag(page, table(page), { files: [file] }, false);
  await expect(table(page)).toHaveAttribute("data-dropping");
  await drag(page, page.getByRole("banner"), { files: [file] }, false);
  await expect(marked).toHaveCount(0);
  await drag(page, table(page), { files: [file] }, false);
  await expect(marked).toHaveCount(1);
  // A drag that a test makes cannot leave the window, so this event is not from the browser.
  await table(page).evaluate((element) => {
    const dataTransfer = new DataTransfer();
    dataTransfer.items.add(new File([], "a.csv"));
    element.dispatchEvent(new DragEvent("dragleave", { bubbles: true, dataTransfer }));
  });
  await expect(marked).toHaveCount(0);
  await expect(screen(page)).toHaveCount(0);

  await drag(page, table(page), { files: [file] });
  await expect(page.getByRole("tab", { name: "Import into people" })).toHaveAttribute("aria-selected", "true");
  await expect(rows(page)).toContainText("Ann");
  await expect(target(page, "name")).toHaveValue("name");
  await expect(marked).toHaveCount(0);

  // Its own screen takes another one, and so does the tab of the table, without a second screen.
  const other = info.outputPath("more.csv");
  writeFileSync(other, "id,name\n2,Bob\n");
  await drag(page, screen(page), { files: [other] });
  await expect(rows(page)).toContainText("Bob");
  await drag(page, page.getByRole("tab", { name: "people", exact: true }), { files: [file] });
  await expect(rows(page)).toContainText("Ann");
  await expect(page.getByRole("tab", { name: "Import into people" })).toHaveCount(1);
  expect(page.url()).toBe(url);
});

test("only one file is taken, and nothing that is not a file", async ({ workspace: page, backend }, info) => {
  const file = info.outputPath("people.csv");
  const other = info.outputPath("more.csv");
  writeFileSync(other, "id\n1\n");
  await start(page, backend, file);
  await drag(page, table(page), { files: [file, other] });
  await expect(notice(page, "Drop one file at a time.")).toBeVisible();
  await expect(screen(page)).toHaveCount(0);

  const folder = info.outputPath("folder.csv");
  mkdirSync(folder);
  await drag(page, table(page), { files: [folder] });
  await expect(notice(page, "That is a folder. Drop a file.")).toBeVisible();
  await expect(screen(page)).toHaveCount(0);

  await drag(page, table(page), { text: "some text" }, false);
  await expect(page.locator("[data-dropping]")).toHaveCount(0);
  await drag(page, table(page), { text: "some text" });
  await expect(screen(page)).toHaveCount(0);
});

test("a file dropped elsewhere does not make the browser leave", async ({ workspace: page, backend }, info) => {
  const file = info.outputPath("people.csv");
  await start(page, backend, file);
  let left = false;
  page.on("framenavigated", () => (left = true));
  page.context().on("page", () => (left = true));
  const places = [page.getByRole("tree", { name: "Schema tree" }), page.getByRole("banner")];
  for (const place of places) await drag(page, place, { files: [file] });
  await page.keyboard.press("Control+,");
  await drag(page, page.getByRole("dialog", { name: "Settings" }), { files: [file] });
  await page.keyboard.press("Escape");
  await button(page, "Add connection").click();
  await expect(page.getByLabel("Database")).toBeVisible();
  await drag(page, page.getByLabel("Database"), { files: [file] });
  await page.waitForTimeout(300);
  expect(left).toBe(false);
  await expect(screen(page)).toHaveCount(0);
  await expect(page.getByLabel("Database")).toBeVisible();
});

test("a covered workspace takes no file", async ({ workspace: page, backend }, info) => {
  const file = info.outputPath("people.csv");
  await start(page, backend, file);
  const at = await table(page).boundingBox();
  const behind = async (cover: Locator) => {
    await expect(cover).toBeVisible();
    // Where the lower left corner of the table was.
    const place = { boundingBox: async () => ({ x: at!.x, y: at!.y + at!.height - 40, width: 40, height: 40 }) } as Locator;
    await drag(page, place, { files: [file] }, false);
    await expect(page.locator("[data-dropping]")).toHaveCount(0);
    await drag(page, place, { files: [file] });
  };
  const command = async (name: string) => {
    await page.keyboard.press("Control+k");
    await page.keyboard.type(name);
    await page.keyboard.press("Enter");
  };
  await page.keyboard.press("Control+,");
  await behind(page.getByRole("dialog", { name: "Settings" }));
  await page.keyboard.press("Escape");
  await command("Manage connections");
  await behind(page.getByRole("heading", { name: "Connections" }));
  await button(page, "Open shop").click();
  await button(page, "Add connection").click();
  await behind(page.getByLabel("Database"));
  await button(page, "Cancel").click();
  await expect(table(page)).toBeVisible();
  await expect(page.getByRole("tab", { name: "Import into people" })).toHaveCount(0);
});

test("a dropped file is kept when the screen cannot be loaded at first", async ({ workspace: page, backend }, info) => {
  const file = info.outputPath("people.csv");
  await start(page, backend, file);
  await page.route("**/assets/*", (route) => route.abort());
  await drag(page, table(page), { files: [file] });
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  await page.unroute("**/assets/*");
  await button(page, "Try again").click();
  await expect(rows(page)).toContainText("Ann");
});

test("the editor still takes a dropped file as text", async ({ workspace: page }, info) => {
  const file = info.outputPath("query.sql");
  writeFileSync(file, "select 'dropped'");
  await drag(page, editor(page), { files: [file] });
  await expect(editor(page)).toContainText("select 'dropped'");
  await expect(screen(page)).toHaveCount(0);
});

test("a file dropped while an import runs does not disturb it", async ({ workspace: page, backend }, info) => {
  const file = info.outputPath("more.csv");
  await start(page, backend, file, "id,name\n9,Eve\n");
  await openImport(page, "people");
  const { open, opened } = gate();
  await page.route("**/imports/*/chunks/*", async (route) => {
    await opened;
    await route.continue();
  });
  await begin(page, "people.csv", "id,name\n1,Ann\n");
  await expect(screen(page).getByRole("progressbar")).toBeVisible();
  await drag(page, screen(page), { files: [file] });
  await expect(notice(page, "This tab is still busy with another file.")).toBeVisible();
  // The table can take the next file already, in a screen of its own.
  await page.getByRole("tab", { name: "people", exact: true }).click();
  await drag(page, table(page), { files: [file] });
  await expect(rows(page)).toContainText("Eve");
  await expect(page.getByRole("tab", { name: "Import into people" })).toHaveCount(2);
  open();
  await expect.poll(() => backend.sql("select * from people")).toEqual([["1", "Ann"]]);
  await page.getByRole("tab", { name: "Import into people" }).first().click();
  await expect(screen(page)).toContainText("1 row added");
});
