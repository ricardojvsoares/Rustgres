import type { Page } from "@playwright/test";
import { expect, login, PASSWORD, server, test } from "./fixtures";
import { button, editor } from "./helpers";
import { gate } from "./importing";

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

const reading = "**/connections/parse-url";

test("saving right after pasting an address waits until it is read", async ({ page, backend }) => {
  await login(page);
  const { open, opened } = gate();
  await page.route(reading, async (route) => {
    await opened;
    await route.continue();
  });
  await page.getByLabel("Address").fill(
    `postgres://${server.user}:${server.password}@${server.host}:${server.port}/${backend.database}?sslmode=disable`,
  );
  await button(page, "Save and connect").click();
  await expect(page.getByRole("status")).toHaveText("Connecting…");
  await expect(page.getByLabel("Database")).toHaveAccessibleDescription("");
  open();
  await expect(page.getByRole("combobox", { name: "Connection" })).toContainText(backend.database);
});

test("a wrong address is not saved as the one before it", async ({ page, backend }) => {
  await login(page);
  const { open, opened } = gate();
  await page.route(reading, async (route) => {
    if (route.request().postDataJSON().url === "http://wrong") await opened;
    await route.continue();
  });
  const address = page.getByLabel("Address");
  await address.fill(
    `postgres://${server.user}:${server.password}@${server.host}:${server.port}/${backend.database}?sslmode=disable`,
  );
  await expect(page.getByLabel("Database")).toHaveValue(backend.database);
  await address.fill("http://wrong");
  await button(page, "Save and connect").click();
  await expect(page.getByRole("status")).toHaveText("Connecting…");
  open();
  await expect(address).toHaveAttribute("aria-invalid", "true");
  await expect(button(page, "Save and connect")).toBeEnabled();
  await expect(address).toBeFocused();
  // Whoever saves with the error in view means the fields.
  await button(page, "Save and connect").click();
  await expect(page.getByRole("combobox", { name: "Connection" })).toContainText(backend.database);
});

/** Fills in everything but the name. */
async function fill(page: Page, database: string) {
  await page.getByLabel("Host", { exact: true }).fill(server.host);
  await page.getByLabel("Port", { exact: true }).fill(String(server.port));
  await page.getByLabel("Database").fill(database);
  await page.getByLabel("User", { exact: true }).fill(server.user);
  await page.getByLabel("Password", { exact: true }).fill(server.password);
  await page.getByLabel("SSL mode").selectOption("disable");
}

test("nothing in the form changes while it is saved, and the focus stays", async ({ page, backend }) => {
  await login(page);
  await fill(page, backend.database);
  const { open, opened } = gate();
  const sent: unknown[] = [];
  await page.route("**/connections/test", async (route) => {
    sent.push(route.request().postDataJSON());
    await opened;
    await route.continue();
  });
  await page.route("**/connections", async (route) => {
    if (route.request().method() === "POST") sent.push(route.request().postDataJSON());
    await route.continue();
  });
  await button(page, "Save and connect").focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status")).toHaveText("Connecting…");
  await expect(button(page, "Save and connect")).toBeFocused();
  await expect(button(page, "Save and connect")).toBeDisabled();
  await expect(button(page, "Test")).toBeDisabled();
  for (const label of ["Address", "Host", "Port", "Database", "User", "Password", "Name", "Default schema"]) {
    const field = page.getByLabel(label, { exact: true });
    const before = await field.inputValue();
    await field.click();
    await expect(field).toBeFocused();
    await page.keyboard.type("1");
    await page.keyboard.press("ArrowUp");
    await expect(field).toHaveValue(before);
  }
  const mode = page.getByLabel("SSL mode");
  await mode.focus();
  for (const key of ["ArrowDown", "r", "End"]) await page.keyboard.press(key);
  await mode.click({ force: true });
  await page.keyboard.press("ArrowUp");
  await expect(mode).toHaveValue("disable");
  await page.getByRole("radio", { name: "Red" }).click({ force: true });
  await page.getByRole("radio", { name: "None" }).focus();
  await page.keyboard.press("ArrowDown");
  await expect(page.getByRole("radio", { name: "None" })).toBeChecked();
  await page.getByRole("checkbox", { name: "Read-only" }).click({ force: true });
  await expect(page.getByRole("checkbox", { name: "Read-only" })).not.toBeChecked();
  // Tab still leads out of the list.
  await mode.focus();
  await page.keyboard.press("Tab");
  await expect(page.getByLabel("Name", { exact: true })).toBeFocused();
  open();
  await expect(page.getByRole("combobox", { name: "Connection" })).toContainText(backend.database);
  // What was saved is what was tested.
  expect(sent).toHaveLength(2);
  expect({ ...(sent[1] as object), id: undefined }).toEqual({ ...(sent[0] as object), id: undefined });
});

test("a save that was cancelled saves nothing and closes no other form", async ({ page, backend }) => {
  await backend.connect();
  await login(page);
  await expect(editor(page)).toBeVisible();
  const saved = async () => (await (await backend.api.get("/api/connections")).json()).map((c: { name: string }) => c.name);
  for (const how of ["Cancel", "Escape"]) {
    await page.getByRole("button", { name: "Add connection" }).click();
    await fill(page, backend.database);
    await page.getByLabel("Name", { exact: true }).fill("cancelled");
    const { open, opened } = gate();
    let answered = () => {};
    const answer = new Promise<void>((done) => (answered = done));
    await page.route("**/connections/test", async (route) => {
      await opened;
      await route.continue().catch(() => {});
      answered();
    });
    await button(page, "Save and connect").click();
    await expect(page.getByRole("status")).toHaveText("Connecting…");
    if (how === "Cancel") await button(page, how).click();
    else await page.keyboard.press(how);
    await expect(editor(page)).toBeVisible();
    await page.getByRole("button", { name: "Edit connection" }).click();
    await page.getByLabel("Name", { exact: true }).fill("still being written");
    open();
    await answer;
    await page.waitForTimeout(1000);
    await expect(page.getByLabel("Name", { exact: true })).toHaveValue("still being written");
    expect(await saved()).toEqual(["shop"]);
    await page.unroute("**/connections/test");
    await button(page, "Cancel").click();
  }
});

test("a form stays open when another connection is deleted", async ({ page, backend }) => {
  await backend.connect();
  await backend.connect({ name: "other" });
  await login(page);
  await expect(editor(page)).toBeVisible();
  await page.getByRole("button", { name: "Add connection" }).click();
  await page.getByLabel("Name", { exact: true }).fill("still being written");
  await page.keyboard.press("Control+k");
  await page.keyboard.type("Delete connection");
  await page.keyboard.press("Enter");
  await page.getByRole("dialog").getByRole("button", { name: "Delete connection" }).click();
  await expect(page.getByRole("combobox", { name: "Connection" }).locator("option")).toHaveCount(1);
  await expect(page.getByLabel("Name", { exact: true })).toHaveValue("still being written");
});

for (const [kind, old] of [["one", "postgres://ana@db/old"], ["a wrong one", "http://old"]] as const) {
  test(`only the last address counts, when ${kind} from before is read later`, async ({ page, backend }) => {
    void backend;
    await login(page);
    const { open, opened } = gate();
    await page.route(reading, async (route) => {
      if (route.request().postDataJSON().url === old) await opened;
      await route.continue();
    });
    const address = page.getByLabel("Address");
    await address.fill(old);
    await address.fill("postgres://ana@db/new");
    await expect(page.getByLabel("Database")).toHaveValue("new");
    const late = page.waitForResponse((r) => r.url().endsWith("/parse-url") && r.request().postDataJSON().url === old);
    open();
    await (await late).finished();
    // What the page does with an answer is done before it draws again.
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => setTimeout(done))));
    await expect(page.getByLabel("Database")).toHaveValue("new");
    await expect(address).toHaveAccessibleDescription(/^Paste an address/);
  });
}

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

for (const theme of ["light", "dark"] as const) {
  test(`buttons that rest look the same as disabled ones in the ${theme} theme, and a save leads to the tab`, async ({ page, backend }) => {
    await page.emulateMedia({ colorScheme: theme });
    await login(page);
    await fill(page, backend.database);
    const { open, opened } = gate();
    let tests = 0;
    await page.route("**/connections/test", async (route) => {
      tests++;
      await opened;
      await route.continue();
    });
    const save = button(page, "Save and connect");
    /** How it looks under the mouse, once every transition is over. */
    const look = async (name: string) => {
      await button(page, name).hover({ force: true });
      return button(page, name).evaluate(async (e) => {
        await Promise.all(e.getAnimations().map((animation) => animation.finished));
        const { opacity, cursor, backgroundColor, filter } = getComputedStyle(e);
        return { opacity, cursor, backgroundColor, filter };
      });
    };
    const usable = { Test: await look("Test"), "Save and connect": await look("Save and connect") };
    await page.mouse.move(0, 0);
    await save.focus();
    await page.keyboard.down("Enter");
    await expect(page.getByRole("status")).toHaveText("Connecting…");
    for (const name of ["Test", "Save and connect"] as const) {
      const resting = await look(name);
      expect(resting).toMatchObject({ opacity: "0.5", cursor: "default" });
      expect(resting.backgroundColor).not.toBe(usable[name].backgroundColor);
      // Exactly what `disabled` would give it.
      await button(page, name).evaluate((e: HTMLButtonElement) => (e.disabled = true));
      expect(await look(name)).toEqual(resting);
      await button(page, name).evaluate((e: HTMLButtonElement) => (e.disabled = false));
      await button(page, name).click({ force: true });
    }
    await save.focus();
    // The key is still held down when the form goes away.
    await page.keyboard.down("Enter");
    open();
    await expect(page.getByRole("combobox", { name: "Connection" })).toContainText(backend.database);
    await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    expect(tests).toBe(1);
    // Nothing had the focus once the form was gone, so the tab got it, and from there the editor.
    await expect.poll(() => page.evaluate(() => document.activeElement !== document.body)).toBe(true);
  });
}
