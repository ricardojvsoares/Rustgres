import type { Page } from "@playwright/test";
import { expect, login, server, test } from "./fixtures";
import { button, editor } from "./helpers";
import { gate } from "./importing";
import {
  accept, compared, connectThrough, dbPassword, fillDatabase, fillServer, HOST, made, no, privateKey, question, save, sshHost, sshPort,
  sshUser, tunnel, USER,
} from "./tunnel";

const KEY = "ed25519-openssh.plain";
const [HOST_A, HOST_B] = ["host-a-ed25519.pub", "host-b-ed25519.pub"];
const edit = (page: Page) => page.getByRole("banner").getByRole("button", { name: "Edit connection" }).click();
const name = (page: Page) => page.getByLabel("Name", { exact: true });
const status = (page: Page) => page.getByRole("status");

/** Holds the answer to a test back until `open`, and counts the tests. */
async function holdTests(page: Page) {
  const { open, opened } = gate();
  const sent: { ssh: { approvedKey: string | null } }[] = [];
  await page.route("**/connections/test", async (route) => {
    sent.push(route.request().postDataJSON());
    if (sent.length === 1) await opened;
    await route.continue();
  });
  return { open, sent };
}

/** The form of a saved connection whose server has another key than the confirmed one. */
async function withChangedKey(page: Page, backend: Parameters<typeof made>[0]) {
  const [key, hostB] = await made(backend, KEY, HOST_B);
  await connectThrough(backend, { privateKey: key, approvedKey: hostB });
  await login(page);
  await edit(page);
  await expect(sshHost(page)).toBeVisible();
}

test("keys that were meant for the form accept no key", async ({ page, backend }) => {
  await withChangedKey(page, backend);
  for (const press of ["Space", "Enter"]) {
    const { open, sent } = await holdTests(page);
    await button(page, "Test").click();
    await name(page).click();
    await page.keyboard.type("my");
    open();
    await expect(no(page)).toBeFocused();
    // As somebody who does not look, now or after a pause.
    for (const wait of [0, 1500]) {
      await page.waitForTimeout(wait);
      await page.keyboard.press("Tab");
      await expect(button(page, "Use the new key")).toBeFocused();
      await page.keyboard.press(press);
      await expect(question(page)).toBeVisible();
      await page.keyboard.press("Tab");
      await page.keyboard.press("Enter");
      await expect(question(page)).toBeVisible();
      await no(page).focus();
    }
    // The box is no field of the form behind it, which Enter would save.
    await compared(page).focus();
    await page.keyboard.press("Enter");
    await expect(question(page)).toBeVisible();
    await expect(compared(page)).not.toBeChecked();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("alert")).toContainText("has changed. No login was sent.");
    expect(sent.length).toBe(1);
    await page.unroute("**/connections/test");
  }
});

test("a key can be accepted once somebody says that it was compared", async ({ page, backend }) => {
  await withChangedKey(page, backend);
  await button(page, "Test").click();
  const yes = button(page, "Use the new key");
  await expect(yes).toBeDisabled();
  await expect(yes).toHaveAccessibleDescription("First tick the box.");
  await expect(question(page).getByText("First tick the box.")).toBeVisible();
  // Neither does a click, wherever it was meant for.
  await yes.click({ force: true });
  await yes.dblclick({ force: true });
  await expect(question(page)).toBeVisible();
  await compared(page).check();
  await expect(yes).toBeEnabled();
  await expect(yes).toHaveAccessibleDescription("");
  await compared(page).uncheck();
  await expect(yes).toBeDisabled();
  await accept(page, "Use the new key");
  await expect(status(page)).toContainText("Connected to Postgres 19");
});

test("a second question in the same place starts afresh", async ({ page, backend }) => {
  const [key] = await made(backend, KEY);
  await login(page);
  await fillDatabase(page, backend);
  await fillServer(page);
  await privateKey(page).fill(key!);
  // Another server answers at the address each time.
  let port = 26;
  await page.route("**/connections/test", async (route) => {
    const body = route.request().postDataJSON();
    const reply = await route.fetch({ postData: JSON.stringify({ ...body, ssh: { ...body.ssh, port, approvedKey: null } }) });
    port = 22;
    await route.fulfill({ response: reply, body: (await reply.text()).replace(/"port":\d+/, '"port":22') });
  });
  await button(page, "Test").click();
  await compared(page).check();
  const box = (await button(page, "Trust this key").boundingBox())!;
  const place = [box.x + box.width / 2, box.y + box.height / 2] as const;
  await page.mouse.click(...place);
  await expect(button(page, "Trust this key")).toBeDisabled();
  await page.mouse.dblclick(...place);
  await expect(question(page)).toBeVisible();
  await expect(compared(page)).not.toBeChecked();
});

for (const [width, height] of [[1280, 800], [360, 400], [640, 360], [320, 256]] as const) {
  test(`a question in ${width}x${height} begins at its top, and the fingerprints have to be seen`, async ({ page, backend }) => {
    await withChangedKey(page, backend);
    await page.setViewportSize({ width, height });
    await button(page, "Test").click();
    await expect(no(page)).toBeFocused();
    expect(await question(page).evaluate((dialog) => dialog.scrollTop)).toBe(0);
    await expect(question(page).getByRole("heading")).toBeInViewport({ ratio: 1 });
    const prints = question(page).getByRole("definition");
    const yes = button(page, "Use the new key");
    // Going to the box with the keyboard skips the fingerprints where they do not fit.
    const fits = await prints.last().evaluate((e) => e.getBoundingClientRect().bottom <= innerHeight);
    if (!fits) {
      await question(page).evaluate((dialog) => (dialog.scrollTop = dialog.scrollHeight));
      await compared(page).check();
      await expect(yes).toHaveAccessibleDescription("First look at the fingerprints above.");
      await yes.click({ force: true });
      await expect(question(page)).toBeVisible();
      for (const print of await prints.all()) {
        await print.evaluate((e) => e.scrollIntoView({ block: "center" }));
        await expect(print).toBeInViewport({ ratio: 0.9 });
      }
    } else await compared(page).check();
    await expect(yes).toHaveAccessibleDescription("");
    await yes.click();
    await expect(status(page)).toContainText("Connected to Postgres 19");
  });
}

test("a screen reader gets the fingerprints with the question", async ({ page, backend }) => {
  await withChangedKey(page, backend);
  await button(page, "Test").click();
  await expect(question(page)).toHaveAccessibleDescription(/No login was sent.*Confirmed before.*SHA256:\S+.*Shown now.*SHA256:\S+/);
});

test("a file that is no key is announced, and its field is marked", async ({ page, backend }) => {
  void backend;
  await login(page);
  await tunnel(page).check();
  await expect(privateKey(page)).toHaveAttribute("aria-invalid", "false");
  const file = page.locator("input[type=file]");
  await file.setInputFiles({ name: "backup.tar", mimeType: "", buffer: Buffer.alloc(64 * 1024 + 1, "x") });
  const problem = page.locator("[aria-live=polite]").filter({ hasText: "backup.tar is too large for a private key." });
  await expect(problem).toBeVisible();
  await expect(privateKey(page)).toHaveAttribute("aria-invalid", "true");
  await expect(privateKey(page)).toHaveAccessibleDescription(/backup\.tar is too large/);
  await file.setInputFiles({ name: "id", mimeType: "", buffer: Buffer.from("not a key") });
  await expect(privateKey(page)).toHaveAttribute("aria-invalid", "false");
  // It was removed after it was chosen.
  await page.evaluate(() => (File.prototype.text = () => Promise.reject(new Error("gone"))));
  await file.setInputFiles({ name: "id2", mimeType: "", buffer: Buffer.from("x") });
  await expect(page.locator("[aria-live=polite]").filter({ hasText: "id2 could not be read." })).toBeVisible();
  await expect(privateKey(page)).toHaveAttribute("aria-invalid", "true");
});

test("the fields of the SSH server do not change while a test runs", async ({ page, backend }) => {
  const [key, hostA] = await made(backend, KEY, HOST_A);
  await connectThrough(backend, { privateKey: key, approvedKey: hostA });
  await login(page);
  await edit(page);
  await expect(sshHost(page)).toBeVisible();
  const { open } = await holdTests(page);
  await button(page, "Test").focus();
  await page.keyboard.press("Enter");
  await expect(status(page)).toHaveText("Connecting…");
  await expect(button(page, "Test")).toBeFocused();
  for (const field of [sshHost(page), sshPort(page), sshUser(page), privateKey(page), page.getByLabel("Passphrase")]) {
    const before = await field.inputValue();
    await field.click();
    await expect(field).toBeFocused();
    await page.keyboard.type("1");
    await page.keyboard.press("ArrowUp");
    await expect(field).toHaveValue(before);
  }
  await page.getByRole("radio", { name: "Password" }).click({ force: true });
  await expect(page.getByRole("radio", { name: "Private key" })).toBeChecked();
  await page.getByRole("radio", { name: "Private key" }).focus();
  await page.keyboard.press("ArrowDown");
  await expect(page.getByRole("radio", { name: "Private key" })).toBeChecked();
  await tunnel(page).click({ force: true });
  await expect(tunnel(page)).toBeChecked();
  let choosing = false;
  page.on("filechooser", () => (choosing = true));
  await button(page, "Read from a file…").click({ force: true });
  await page.waitForTimeout(200);
  expect(choosing).toBe(false);
  open();
  await expect(status(page)).toContainText("Connected to Postgres 19");
  await sshUser(page).fill("eva");
  await expect(sshUser(page)).toHaveValue("eva");
});

test("the focus stays where somebody has moved it", async ({ page, backend }) => {
  await withChangedKey(page, backend);
  const { open } = await holdTests(page);
  await button(page, "Test").focus();
  await page.keyboard.press("Enter");
  await name(page).click();
  open();
  await expect(no(page)).toBeFocused();
  await no(page).click();
  await expect(name(page)).toBeFocused();
});

test("Test and Save say that the fields of the SSH server are missing", async ({ page, backend }) => {
  await login(page);
  await fillDatabase(page, backend);
  const missing = "Nothing was sent, because the fields of the SSH server are not loaded yet.";
  const { open, opened } = gate();
  await page.route("**/assets/*", async (route) => {
    await opened;
    await route.abort();
  });
  await tunnel(page).check();
  await expect(page.getByText("Loading…")).toBeVisible();
  for (const label of ["Test", "Save and connect"]) {
    await button(page, label).click();
    await expect(page.getByRole("alert")).toHaveText(missing);
    await expect(status(page)).toHaveText("");
  }
  open();
  await expect(page.getByRole("alert").filter({ hasText: "could not be loaded" })).toBeVisible();
  for (const label of ["Test", "Save and connect"]) {
    await button(page, label).click();
    await expect(page.getByRole("alert").filter({ hasText: missing })).toBeVisible();
  }
  await page.unroute("**/assets/*");
  await button(page, "Try again").click();
  await expect(sshHost(page)).toBeVisible();
  await button(page, "Test").click();
  await expect(sshHost(page)).toBeFocused();
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("what is missing is shown once the fields have arrived", async ({ page, backend }) => {
  await login(page);
  await fillDatabase(page, backend);
  const { open, opened } = gate();
  await page.route("**/assets/*", async (route) => {
    await opened;
    await route.continue();
  });
  await tunnel(page).check();
  await button(page, "Test").click();
  await expect(page.getByRole("alert")).toContainText("are not loaded yet");
  open();
  await expect(sshHost(page)).toHaveAccessibleDescription(/^Enter the host of the SSH server\./);
});

test("a saved connection can be renamed although the fields are missing", async ({ page, backend }) => {
  const [key, hostA] = await made(backend, KEY, HOST_A);
  await connectThrough(backend, { privateKey: key, approvedKey: hostA });
  await login(page);
  await expect(editor(page)).toBeVisible();
  await page.route("**/assets/*", (route) => route.abort());
  await edit(page);
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  await name(page).fill("far away");
  await save(page).click();
  await expect(page.getByRole("combobox", { name: "Connection" })).toContainText("far away");
});

test("another window has replaced the SSH server, and the key is asked about", async ({ page, backend }) => {
  const [key, hostA, hostB] = await made(backend, KEY, HOST_A, HOST_B);
  const id = await connectThrough(backend, { privateKey: key, approvedKey: hostA });
  await login(page);
  await edit(page);
  await expect(sshHost(page)).toBeVisible();
  const read = async () => (await (await backend.api.get("/api/connections")).json())[0];
  const ssh = { host: HOST, port: 26, user: USER, login: "key", privateKey: key, approvedKey: hostB };
  expect((await backend.api.put(`/api/connections/${id}`, { data: { ...(await read()), password: server.password, ssh } })).ok()).toBe(true);
  await save(page).click();
  await expect(page.getByRole("alert")).toContainText("again");
  await dbPassword(page).fill(server.password);
  await privateKey(page).fill(key!);
  await save(page).click();
  await expect(question(page)).toContainText(`${HOST}:22`);
  expect((await read()).ssh.port).toBe(26);
  await accept(page);
  await expect(editor(page)).toBeVisible();
  expect((await read()).ssh.port).toBe(22);
});

test("a test waits for the file with the key", async ({ page, backend }) => {
  const [key] = await made(backend, KEY);
  await login(page);
  await fillDatabase(page, backend);
  await fillServer(page);
  await page.evaluate(() => {
    const { text } = Blob.prototype;
    File.prototype.text = async function () {
      await new Promise((done) => setTimeout(done, 1000));
      return text.call(this);
    };
  });
  await page.locator("input[type=file]").setInputFiles({ name: "id", mimeType: "", buffer: Buffer.from(key!) });
  await button(page, "Test").click();
  await expect(status(page)).toHaveText("Connecting…");
  await expect(question(page)).toBeVisible();
});
