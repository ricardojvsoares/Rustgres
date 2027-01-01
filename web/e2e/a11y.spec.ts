import AxeBuilder from "@axe-core/playwright";
import type { Page } from "@playwright/test";
import { expect, login, test } from "./fixtures";
import { button, cell, expire, exportPanel, menuItem, run, treeItem } from "./helpers";
import {
  ended, field, forget, give, importButton, openImport, reviewButton, screen, target,
} from "./importing";
import { compared, connectThrough, fillDatabase, fillServer, made, no, privateKey, question, tunnel } from "./tunnel";

// Colours are measured once nothing fades in any more.
test.use({ contextOptions: { reducedMotion: "reduce" } });

async function check(page: Page, screen: string) {
  const { violations } = await new AxeBuilder({ page }).analyze();
  const found = violations
    .filter((v) => v.impact === "serious" || v.impact === "critical")
    .map((v) => `${v.id}: ${v.nodes.map((n) => `${n.target} ${n.any[0]?.message ?? ""}`).join("; ")}`);
  expect.soft(found, screen).toEqual([]);
}

for (const theme of ["dark", "light"] as const) {
  test(`no serious accessibility problems in the ${theme} theme`, async ({ page, backend }) => {
    test.setTimeout(60_000);
    await page.emulateMedia({ colorScheme: theme });
    await page.goto("/");
    await expect(page.getByLabel("Password")).toBeVisible();
    await check(page, "login");
    await login(page);
    await page.getByRole("button", { name: "Save and connect" }).click();
    await expect(page.getByLabel("Database")).toHaveAccessibleDescription("Enter the database.");
    await check(page, "connection form with errors");

    await backend.sql("create table t(id int primary key, name text); insert into t values (1, 'a'), (2, null), (3, 'c')");
    await backend.connect();
    await page.reload();
    const editor = page.getByRole("textbox", { name: "SQL" });
    await editor.fill("select 1 as n, null as nothing, 'text' as t -- note");
    await page.keyboard.press("Control+Enter");
    await expect(page.getByRole("gridcell").first()).toBeVisible();
    await check(page, "query result");
    await editor.fill("select nope");
    await page.keyboard.press("Control+Enter");
    await expect(page.getByRole("alert")).toBeVisible();
    await check(page, "query error");
    await editor.fill("select 1");
    await page.keyboard.press("Alt+Shift+E");
    await expect(page.getByRole("region", { name: "Plan" })).toBeVisible();
    await check(page, "plan");

    await page.keyboard.press("Control+p");
    await page.keyboard.type("t");
    await page.getByRole("option", { name: /^t\b/ }).first().click();
    await page.getByRole("gridcell", { name: "a", exact: true }).dblclick();
    await page.getByLabel("Edit value").fill("changed");
    await page.keyboard.press("Enter");
    await page.getByRole("gridcell", { name: "c", exact: true }).click();
    await page.getByRole("button", { name: "Delete row" }).click();
    await page.getByRole("button", { name: "Add row" }).click();
    await check(page, "staged changes");
    await page.getByRole("button", { name: "Review 3 changes" }).click();
    await expect(page.getByRole("region", { name: "Review" })).toBeVisible();
    await check(page, "review");
    await page.route("**/edits/apply", (route) => route.fulfill({ status: 504 }), { times: 1 });
    await page.getByRole("button", { name: "Apply" }).click();
    await expect(page.getByRole("button", { name: "Reload rows" })).toBeFocused();
    await check(page, "review of changes that may be saved");
    await page.getByRole("button", { name: "Back to rows" }).click();
    await expect(page.getByText("may be in the table already")).toBeVisible();
    await check(page, "changes that may be saved");
    await page.getByRole("tab", { name: "Details" }).click();
    await expect(page.getByText("CREATE TABLE")).toBeVisible();
    await check(page, "details");
    await page.keyboard.press("Control+k");
    await expect(page.getByRole("listbox")).toBeVisible();
    await check(page, "palette");
  });

  test(`a review of many changes has none in the ${theme} theme`, async ({ page, backend }) => {
    await page.emulateMedia({ colorScheme: theme });
    await backend.sql("create table many(note text, id int primary key); insert into many select 'note ' || g, g from generate_series(1, 202) g");
    await backend.connect();
    await login(page);
    await treeItem(page, "many").click();
    await page.getByRole("gridcell", { name: "note 1", exact: true }).click();
    await page.keyboard.press("Control+End");
    await expect(page.getByRole("gridcell", { name: "note 202", exact: true })).toBeVisible();
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("Control+Shift+Home");
    await button(page, "Set NULL").click();
    await expect(page.getByRole("button", { name: "Review 202 changes" })).toBeVisible();
    await page.getByRole("gridcell", { name: "NULL", exact: true }).first().dblclick();
    await page.getByLabel("Edit value").fill("x".repeat(21_000));
    await page.keyboard.press("Enter");
    await page.getByRole("button", { name: "Review 202 changes" }).click();
    await expect(page.getByRole("button", { name: /^Show all/ })).toBeVisible();
    await check(page, "review in parts");
  });

  test(`the other screens have none either in the ${theme} theme`, async ({ page, backend }) => {
    test.setTimeout(60_000);
    await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    await backend.sql("create table a(id int primary key); create table b(id int primary key, a int references a)");
    await backend.connect();
    await login(page);
    await expect(treeItem(page, "public")).toBeVisible();
    await run(page, "select 1 as n, true as b");
    await run(page, "select 1 as n, true as b");
    await button(page, "Filter").click();
    await page.getByRole("gridcell").first().click({ button: "right" });
    await expect(page.getByRole("menu")).toBeVisible();
    await check(page, "results with filters and a menu");
    await page.keyboard.press("Escape");
    await run(page, "select nope");
    await page.getByRole("tab", { name: "History" }).click();
    await expect(page.getByRole("list", { name: "Recent statements" }).getByRole("listitem")).toHaveCount(3);
    await button(page, "Open the full history").click();
    await expect(page.getByRole("region", { name: "History" }).getByRole("listitem")).toHaveCount(3);
    await check(page, "history");
    await button(page, "Clear history").click();
    await check(page, "question");
    await button(page, "Cancel").click();

    await page.getByRole("tab", { name: "query1" }).click();
    await page.keyboard.press("Control+s");
    await expect(page.getByRole("dialog")).toBeVisible();
    await check(page, "save dialog");
    await page.getByRole("dialog").getByRole("button", { name: "Save", exact: true }).click();
    await page.getByRole("tab", { name: "Saved" }).click();
    await expect(page.getByRole("region", { name: "Saved queries" }).getByRole("listitem")).toHaveCount(1);
    await page.keyboard.press("Control+k");
    await page.keyboard.type("query statistics");
    await page.keyboard.press("Enter");
    await page.getByRole("region", { name: "Statistics" }).getByRole("row", { name: /true as b/ }).getByRole("button").click();
    await expect(page.getByRole("region", { name: "Runs" }).getByRole("listitem")).toHaveCount(2);
    await check(page, "saved queries and statistics");

    await page.getByRole("tab", { name: "Explorer" }).click();
    await treeItem(page, "public").click({ button: "right" });
    await menuItem(page, "Open diagram").click();
    await expect(page.getByRole("region", { name: "Diagram" }).getByRole("group")).toHaveCount(2);
    await check(page, "diagram");
    await button(page, "Choose tables").click();
    await check(page, "tables of the diagram");
    await page.keyboard.press("Escape");

    await page.keyboard.press("Control+,");
    const settings = page.getByRole("dialog", { name: "Settings" });
    for (const name of ["General", "Editor", "Execution", "Results", "Connections", "Shortcuts"]) {
      await settings.getByRole("tab", { name }).click();
      await check(page, `settings: ${name}`);
    }
    await page.keyboard.press("Escape");
    await page.keyboard.press("Control+k");
    await page.keyboard.type("manage connections");
    await page.keyboard.press("Enter");
    await expect(page.getByRole("heading", { name: "Connections" })).toBeVisible();
    await check(page, "connections");
  });

  test(`the export panel has none either in the ${theme} theme`, async ({ workspace: page, backend }) => {
    await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    await run(page, "select 1::money as price, g as n from generate_series(1, 2000) g");
    const panel = await exportPanel(page);
    await check(page, "export as CSV");
    await panel.getByRole("radio", { name: "INSERT" }).check();
    await expect(panel).toContainText("“price”");
    await page.keyboard.press("Enter");
    await expect(panel.getByLabel("Schema")).toBeFocused();
    await check(page, "export as a script without a table");
    await panel.getByLabel("Schema").fill("public");
    await panel.getByLabel("Table").fill("t");
    await page.keyboard.press("Enter");
    await expect(panel.getByRole("alert")).toBeVisible();
    await check(page, "export that is refused");
    await expire(backend);
    await panel.getByRole("radio", { name: "Markdown" }).check();
    await page.keyboard.press("Enter");
    await expect(button(page, "Read again and export")).toBeVisible();
    await check(page, "export of an expired result");
  });

  test(`the export of a selection has none either in the ${theme} theme`, async ({ workspace: page, backend }) => {
    await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    await backend.sql("create table t(id int primary key, a text); insert into t select g, 'a' || g from generate_series(1, 9) g");
    await button(page, "Refresh all schemas").click();
    await treeItem(page, "t").click();
    await cell(page, "a2").click();
    await page.keyboard.press("Control+Delete");
    await button(page, "Add row").click();
    const rows = page.getByRole("dialog").getByRole("group", { name: "Rows" });
    const open = async () => {
      await page.keyboard.press("Shift+F10");
      await menuItem(page, "Export selection…").click();
      await expect(rows.getByRole("radio", { name: /^Selection/ })).toBeChecked();
    };
    // From the new row to the one that is marked as deleted.
    await cell(page, "default").last().click();
    await cell(page, "a2").click({ modifiers: ["Shift"] });
    await open();
    await expect(page.getByRole("dialog")).toContainText("1 selected row has changes");
    await check(page, "export of a selection");
    await page.keyboard.press("Escape");
    await cell(page, "default").last().click();
    await open();
    await check(page, "export of a new row");
    await page.keyboard.press("Enter");
    await expect(page.getByRole("dialog").getByRole("alert")).toBeVisible();
    await check(page, "export of a new row that is refused");
  });

  test(`importing a file has none either in the ${theme} theme`, async ({ workspace: page, backend }) => {
    test.setTimeout(60_000);
    await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    // Long names must not widen the question.
    const others = Array.from({ length: 5 }, (_, i) => `${i}${"_long".repeat(12)}`);
    await backend.sql(["create table people(id int primary key, name text not null, price numeric(6, 2))",
      ...others.map((name, i) => `create table "${name}"(id int references people on delete ${i ? "cascade" : "set null"})`)].join(";"));
    await openImport(page, "people");
    await check(page, "import without a file");
    await give(page, "people.csv", Buffer.from("id,name\n1,Zo\xeb\n", "latin1"));
    await expect(screen(page).getByRole("alert")).toBeVisible();
    await check(page, "import of a file that cannot be read");
    await give(page, "people.csv", "id,name,price,color\n1,Ann,12.345,\nx,Bob,1,red\n3,Eve\n");
    await screen(page).getByText("do not fit").click();
    await screen(page).getByRole("radio", { name: "Update those with the same key" }).check();
    const ready = () => expect(page.getByRole("region", { name: "Preview" })).toHaveAttribute("aria-busy", "false");
    await expect(screen(page)).toContainText("2 rows do not fit");
    await ready();
    await check(page, "import with warnings");
    await target(page, "name").selectOption("");
    await expect(screen(page)).toContainText("needs a value and gets none");
    await ready();
    await check(page, "import without a value that is needed");
    await target(page, "name").selectOption("name");
    await screen(page).getByRole("radio", { name: "Delete them all first" }).check();
    await reviewButton(page).click();
    await expect(importButton(page)).toBeEnabled();
    await expect(screen(page)).toContainText("that refer to the old rows are deleted too");
    await check(page, "import review");
    let lost = true;
    await page.route("**/imports/*/chunks/*", (route) => (lost ? route.abort() : route.fallback()));
    await importButton(page).click();
    await expect(page.getByRole("dialog")).toContainText("the reference is set to NULL");
    expect(await page.getByRole("dialog").evaluate((dialog) => dialog.scrollWidth - dialog.clientWidth)).toBe(0);
    await check(page, "import question");
    await button(page, "Replace all rows").click();
    await expect(screen(page)).toContainText("Trying again…");
    await check(page, "import progress");
    lost = false;
    await expect(ended(page, "Nothing was imported")).toBeVisible();
    await check(page, "import that failed");
    await button(page, "Back to the choices").click();
    await field(page, "Skip invalid rows, and list them at the end").check();
    await reviewButton(page).click();
    await importButton(page).click();
    await button(page, "Replace all rows").click();
    await expect(ended(page, "public.people has the rows of the file")).toBeVisible();
    await check(page, "import that ended well");
  });

  test(`a new table from a file has none either in the ${theme} theme`, async ({ workspace: page, backend }) => {
    test.setTimeout(60_000);
    await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    await backend.sql("create table people(id int)");
    await openImport(page, "people");
    await field(page, "Table").selectOption("New table…");
    const lines = Array.from({ length: 120 }, (_, i) => `${i},Ann,${i < 110 ? i : "x"},1`);
    await give(page, "people.csv", ["id,name,price,color", ...lines].join("\n"));
    await page.getByLabel("Type for name").selectOption("date");
    await page.getByLabel("Type for color").selectOption("Leave out");
    await expect(screen(page)).toContainText("has a table with the name people already");
    await expect(screen(page)).toContainText("100 rows do not fit");
    const ready = () => expect(page.getByRole("region", { name: "Preview" })).toHaveAttribute("aria-busy", "false");
    await ready();
    await check(page, "import into a new table");
    await page.getByLabel("Type for name").selectOption("text");
    await field(page, "Name of the new table").fill("persons");
    await reviewButton(page).click();
    await expect(importButton(page)).toBeEnabled();
    await check(page, "review of a new table");
    await importButton(page).click();
    await expect(screen(page)).toContainText("Go back to choose another type for price");
    await check(page, "import into a new table that failed");
    await button(page, "Back to the choices").click();
    await expect(screen(page)).toContainText("The last import stopped");
    await ready();
    await check(page, "import into a new table after it failed");
    await field(page, "Skip invalid rows, and list them at the end").check();
    await forget(page, false);
    await reviewButton(page).click();
    await importButton(page).click();
    await button(page, "Look for the table").click();
    await expect(screen(page)).toContainText("There is no table public.persons at the moment.");
    await check(page, "look for a new table");
  });

  test(`a connection through SSH has none either in the ${theme} theme`, async ({ page, backend }) => {
    test.setTimeout(60_000);
    await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    const [key, hostKey] = await made(backend, "ed25519-openssh.plain", "host-b-ed25519.pub");
    await login(page);
    await tunnel(page).check();
    await button(page, "Save and connect").click();
    await expect(privateKey(page)).toHaveAccessibleDescription(/Enter the private key/);
    await check(page, "SSH server with errors");
    await fillDatabase(page, backend);
    await fillServer(page);
    await privateKey(page).fill(key!);
    await button(page, "Test").click();
    await expect(question(page)).toBeVisible();
    await check(page, "question about a key");
    await compared(page).check();
    await check(page, "question about a key that was compared");
    await no(page).click();
    await page.getByRole("radio", { name: "Password" }).check();
    await check(page, "SSH server with a password");

    // The server has another key than this one.
    await connectThrough(backend, { privateKey: key, approvedKey: hostKey });
    await page.reload();
    await page.getByRole("textbox", { name: "SQL" }).fill("select 1");
    await page.keyboard.press("Control+Enter");
    await expect(page.getByRole("region", { name: "Results" }).getByRole("alert")).toContainText("has changed");
    await expect(page.getByRole("complementary").getByRole("alert")).toContainText("has changed");
    await check(page, "changed key in the workspace");
    await page.getByRole("region", { name: "Results" }).getByRole("button", { name: "Edit connection" }).click();
    await expect(page.getByText("Confirmed key of the server")).toBeVisible();
    await check(page, "saved SSH server");
    await button(page, "Test").click();
    await expect(question(page)).toContainText("Shown now");
    await check(page, "question about a changed key");
    await no(page).click();

    await button(page, "Add a jump host").click();
    await button(page, "Add a jump host").click();
    await expect(button(page, "Remove jump host 2")).toBeVisible();
    await check(page, "jump hosts");
    await button(page, "Test").click();
    await expect(page.getByRole("group", { name: "Jump host 1" }).getByLabel("SSH host")).toBeFocused();
    await check(page, "jump hosts with errors");
  });
}
