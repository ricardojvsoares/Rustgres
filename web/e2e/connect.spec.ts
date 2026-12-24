import type { Page } from "@playwright/test";
import { expect, login, PASSWORD, server, test } from "./fixtures";
import { button, editor } from "./helpers";

test("a wrong password is explained beside the field", async ({ page, backend }) => {
  void backend;
  await page.goto("/");
  await expect(page.getByLabel("Password")).toBeFocused();
  await page.keyboard.type("wrong");
  await page.keyboard.press("Enter");
  await expect(page.getByLabel("Password")).toHaveAccessibleDescription("That password is not right.");
  await page.getByLabel("Password").fill(PASSWORD);
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { name: "Connect to Postgres" })).toBeVisible();
});

test("a pasted address fills the form, which tests and saves", async ({ page, backend }) => {
  await login(page);
  await expect(page.getByRole("button")).toHaveText(["Test", "Save and connect"]);
  await page.getByLabel("Address").fill(
    `postgres://${server.user}:${server.password}@${server.host}:${server.port}/${backend.database}?sslmode=disable`,
  );
  await expect(page.getByLabel("Host")).toHaveValue(server.host);
  await expect(page.getByLabel("Database")).toHaveValue(backend.database);
  await expect(page.getByLabel("Password")).toHaveValue(server.password);
  await expect(page.getByLabel("SSL mode")).toHaveValue("disable");
  await page.getByRole("button", { name: "Test" }).click();
  await expect(page.getByRole("status")).toContainText("Connected to Postgres 19");
  await page.getByRole("button", { name: "Save and connect" }).click();
  await expect(page.getByRole("combobox", { name: "Connection" })).toContainText(backend.database);
});

test("problems are shown and nothing is saved", async ({ page, backend }) => {
  await login(page);
  await page.getByRole("button", { name: "Save and connect" }).click();
  await expect(page.getByLabel("Database")).toHaveAccessibleDescription("Enter the database.");
  await expect(page.getByLabel("Database")).toBeFocused();
  await page.getByLabel("Database").fill("x");
  await page.getByLabel("User").fill("postgres");
  await page.getByLabel("Host").fill(server.host);
  await page.getByLabel("Port").fill(String(server.port));
  await page.getByLabel("Password").fill("wrong");
  await page.getByRole("button", { name: "Save and connect" }).click();
  await expect(page.getByRole("alert")).toContainText("password authentication failed");
  expect(await (await backend.api.get("/api/connections")).json()).toEqual([]);
});

test("localhost refusal explains containers and offers the fix", async ({ page, backend }) => {
  void backend;
  await login(page);
  await page.getByLabel("Host").fill("localhost");
  await page.getByLabel("Port").fill("1");
  await page.getByLabel("Database").fill("x");
  await page.getByLabel("User").fill("x");
  await page.getByRole("button", { name: "Test" }).click();
  await expect(page.getByRole("alert")).toContainText("means the Rustgres container itself");
  await page.getByRole("button", { name: "Use host.docker.internal" }).click();
  await expect(page.getByLabel("Host")).toHaveValue("host.docker.internal");
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("the form works by keyboard alone", async ({ page, backend }) => {
  await login(page);
  await expect(page.getByLabel("Address")).toBeFocused();
  const type = async (label: string, text: string) => {
    for (let i = 0; i < 20; i++) {
      if (await page.getByLabel(label, { exact: true }).evaluate((e) => e === document.activeElement)) break;
      await page.keyboard.press("Tab");
    }
    await page.keyboard.press("Control+a");
    await page.keyboard.type(text);
  };
  await type("Host", server.host);
  await type("Port", String(server.port));
  await type("Database", backend.database);
  await type("User", server.user);
  await type("Password", server.password);
  await page.keyboard.press("Enter");
  await expect(page.getByRole("combobox", { name: "Connection" })).toBeVisible();
});

test("the theme follows the system until one is chosen", async ({ workspace: page }) => {
  const theme = () => page.evaluate(() => document.documentElement.dataset.theme);
  expect(await theme()).toBe("dark");
  await page.emulateMedia({ colorScheme: "light" });
  await expect.poll(theme).toBe("light");
  await page.getByRole("button", { name: "Theme: system" }).click();
  await page.getByRole("button", { name: "Theme: dark" }).click();
  await expect(page.getByRole("button", { name: "Theme: light" })).toBeVisible();
  await page.emulateMedia({ colorScheme: "dark" });
  expect(await theme()).toBe("light");
  await page.reload();
  await expect(page.getByRole("button", { name: "Theme: light" })).toBeVisible();
  expect(await theme()).toBe("light");
});

test("read-only and colour choices are saved and can be edited", async ({ page, backend }) => {
  await backend.connect({ readOnly: true, color: "red" });
  await login(page);
  await page.getByRole("button", { name: "Edit connection" }).click();
  await expect(page.getByLabel("Read-only")).toBeChecked();
  await expect(page.getByText("not a security boundary")).toBeVisible();
  await expect(page.getByRole("radio", { name: "Red" })).toBeChecked();
  await page.getByLabel("Name").fill("production");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByRole("combobox", { name: "Connection" })).toContainText("production");
});

const tabNames = (page: Page) => page.getByRole("tab", { name: /^query/ });
const search = (page: Page) => page.getByRole("combobox", { name: "Search commands" });

/** What the palette offers now. */
async function offered(page: Page) {
  await page.keyboard.press("Control+k");
  await expect(search(page)).toBeFocused();
  const names = await page.locator("[role=option]:not([aria-disabled=true]) .title").allTextContents();
  await page.keyboard.press("Escape");
  await expect(search(page)).toHaveCount(0);
  return names;
}

test("shortcuts leave the workspace behind the connection screens alone", async ({ workspace: page }) => {
  await editor(page).fill("select 1");
  await page.keyboard.press("Alt+n");
  await expect(tabNames(page)).toHaveText([/query1/, /query2/]);
  const nothingHappens = async () => {
    for (const keys of ["Alt+w", "Alt+n", "Control+p", "Alt+h", "Control+s", "Control+Shift+f", "Alt+e", "Alt+j", "Alt+b"]) {
      await page.keyboard.press(keys);
      await expect(page.getByRole("dialog"), keys).toHaveCount(0);
    }
  };

  await button(page, "Add connection").click();
  await page.getByLabel("Name").fill("half written");
  await nothingHappens();
  await expect(page.getByLabel("Name")).toHaveValue("half written");
  await button(page, "Cancel").click();
  await expect(tabNames(page)).toHaveText([/query1/, /query2/]);
  await expect(page.getByRole("tree")).toBeVisible();

  await page.keyboard.press("Control+k");
  await page.keyboard.type("Manage connections");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { name: "Connections" })).toBeVisible();
  await nothingHappens();
  await button(page, "Open shop").click();
  await expect(tabNames(page)).toHaveText([/query1/, /query2/]);
  await expect(page.getByRole("tree")).toBeVisible();
});

test("the palette offers only what works on the connection screens", async ({ page, backend }) => {
  await backend.connect({ name: "west" });
  await backend.connect();
  await login(page);
  await editor(page).fill("select 1");
  await expect.poll(() => offered(page)).toContain("Close tab");
  const everywhere = [
    "Settings", "Change theme", "Manage connections", "Add connection", "Edit connection", "Delete connection",
    "Search commands", "Log out",
  ];
  await button(page, "Add connection").click();
  expect(await offered(page)).toEqual([...everywhere, expect.stringMatching(/^Switch to (west|shop)$/)]);
  await page.keyboard.press("Control+k");
  await page.keyboard.type("Switch to");
  await page.keyboard.press("Enter");
  await expect(editor(page)).toBeVisible();
  expect(await offered(page)).toContain("Close tab");
});

test("leaving the palette or Settings with Escape keeps what the form holds", async ({ workspace: page }) => {
  await button(page, "Add connection").click();
  const name = page.getByLabel("Name");
  await name.fill("half written");
  for (const [keys, title] of [["Control+k", "Search commands"], ["Control+,", "Settings"]] as const) {
    await page.keyboard.press(keys);
    const dialog = page.getByRole("dialog", { name: title });
    await expect(dialog).toBeVisible();
    // A click beside the controls takes the focus out of the dialog.
    if (title === "Settings") await dialog.getByRole("heading").first().click();
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(name).toHaveValue("half written");
  }
  await page.keyboard.press("Escape");
  await expect(editor(page)).toBeVisible();
});
