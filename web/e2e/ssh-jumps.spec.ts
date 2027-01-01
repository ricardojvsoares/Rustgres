import type { Page } from "@playwright/test";
import { expect, login, test, type Backend } from "./fixtures";
import { button, cell, run } from "./helpers";
import {
  accept, compared, dbPassword, fillDatabase, fillServer, fingerprint, HOST, made, no, privateKey, question, save, sshHost, tunnel,
  USER,
} from "./tunnel";

const KEY = "ed25519-openssh.plain";
const [HOST_A, HOST_B] = ["host-a-ed25519.pub", "host-b-ed25519.pub"];
const saved = async (backend: Backend) => (await (await backend.api.get("/api/connections")).json())[0];
const edit = (page: Page) => page.getByRole("banner").getByRole("button", { name: "Edit connection" }).click();
const status = (page: Page) => page.getByRole("status");
const add = (page: Page) => button(page, "Add a jump host");
const removes = (page: Page) => page.getByRole("button", { name: /^Remove jump host/ });

/** The fields of one of the servers. */
function fields(page: Page, name: "Jump host 1" | "Jump host 2" | "SSH server") {
  const group = page.getByRole("group", { name, exact: true });
  return {
    group,
    host: group.getByLabel("SSH host"),
    port: group.getByLabel("SSH port"),
    user: group.getByLabel("SSH user"),
    key: group.getByLabel("Private key", { exact: true }).and(page.locator("textarea")),
    byPassword: group.getByRole("radio", { name: "Password" }),
    password: group.getByLabel("SSH password"),
    async fill(host: string, port: number) {
      await this.host.fill(host);
      await this.port.fill(String(port));
      await this.user.fill(USER);
    },
  };
}

/**
 * Three servers in one container, each reached from the one before: port 22, which `localhost` on it calls
 * 23, which takes passwords only, and 26, which shows other keys.
 */
async function far(backend: Backend, change: { first?: object; second?: object; last?: object } = {}) {
  const [password] = await made(backend, "password");
  const [key, a, b] = await made(backend, KEY, HOST_A!, HOST_B!);
  const first = { host: HOST, port: 22, user: USER, login: "key", privateKey: key, approvedKey: a, ...change.first };
  const second = { host: "localhost", port: 23, user: USER, login: "password", password, approvedKey: a, through: first, ...change.second };
  return { host: "localhost", port: 26, user: USER, login: "key", privateKey: key, approvedKey: b, through: second, ...change.last };
}

test("a way through two jump hosts is set up, asks about each key, and works", async ({ page, backend }) => {
  const [password] = await made(backend, "password");
  const [key, a, b] = await made(backend, KEY, HOST_A!, HOST_B!);
  await login(page);
  await fillDatabase(page, backend);
  await fillServer(page, 26);
  await sshHost(page).fill("localhost");
  await privateKey(page).fill(key!);
  await expect(sshHost(page)).toHaveAccessibleDescription("As seen from the Rustgres container.");

  // By keyboard. The new one is the last before the SSH server.
  await add(page).focus();
  await page.keyboard.press("Enter");
  const [one, two, last] = [fields(page, "Jump host 1"), fields(page, "Jump host 2"), fields(page, "SSH server")];
  await expect(one.host).toBeFocused();
  await one.fill(HOST, 22);
  await one.key.fill(key!);
  await expect(last.host).toHaveValue("localhost");
  await expect(last.host).toHaveAccessibleDescription("As seen from jump host 1.");
  await add(page).click();
  await expect(two.host).toBeFocused();
  await expect(add(page)).toHaveCount(0);
  await expect(two.host).toHaveAccessibleDescription("As seen from jump host 1.");
  await expect(last.host).toHaveAccessibleDescription("As seen from jump host 2.");
  await two.fill("localhost", 23);
  await two.byPassword.check();
  await two.password.fill(password!);
  // The way to log in belongs to this server alone.
  await expect(one.key).not.toHaveValue("");
  await expect(last.key).not.toHaveValue("");

  await button(page, "Save and connect").click();
  const asked = [
    { title: "Is this the right key for jump host 1?", address: `${HOST}:22`, key: a! },
    { title: "Is this the right key for jump host 2?", address: "localhost:23", key: a! },
    { title: "Is this the right SSH server?", address: "localhost:26", key: b! },
  ];
  for (const { title, address, key } of asked) {
    await expect(question(page)).toHaveAccessibleName(title);
    await expect(question(page)).toContainText(address);
    await expect(question(page)).toContainText(fingerprint(key));
    // Each question starts anew.
    await expect(no(page)).toBeFocused();
    await expect(compared(page)).not.toBeChecked();
    expect(await saved(backend)).toBeUndefined();
    await accept(page);
  }
  await run(page, "select 42 as answer");
  await expect(cell(page, "42")).toBeVisible();
  const { ssh } = await saved(backend);
  expect([ssh.through.through, ssh.through, ssh].map(({ host, port, login }) => [host, port, login])).toEqual([
    [HOST, 22, "key"], ["localhost", 23, "password"], ["localhost", 26, "key"],
  ]);
  expect(ssh.approved.fingerprint).toBe(fingerprint(b!));

  // Nothing is asked again for what stays.
  await edit(page);
  for (const { group } of [one, two, last]) await expect(group.getByText("Confirmed key of the server")).toBeVisible();
  await page.getByLabel("Name", { exact: true }).fill("far away");
  await save(page).click();
  await expect(page.getByRole("combobox", { name: "Connection" })).toContainText("far away");
});

test("a changed key names its jump host, and a no keeps the old one", async ({ page, backend }) => {
  const [a, b] = await made(backend, HOST_A!, HOST_B!);
  await backend.connect({ ssh: await far(backend, { second: { approvedKey: b } }) });
  await login(page);
  await edit(page);
  await button(page, "Test").click();
  await expect(question(page)).toHaveAccessibleName("The key of jump host 2 has changed");
  await expect(question(page)).toContainText("localhost:23");
  await no(page).click();
  await expect(page.getByRole("alert")).toContainText("Jump host 2: The key of localhost:23 has changed. No login was sent to it.");
  await button(page, "Test").click();
  await accept(page, "Use the new key");
  await expect(status(page)).toContainText("Save the connection to keep the new key.");
  expect((await saved(backend)).ssh.through.approved.fingerprint).toBe(fingerprint(b!));
  await save(page).click();
  await expect(tunnel(page)).toHaveCount(0);
  expect((await saved(backend)).ssh.through.approved.fingerprint).toBe(fingerprint(a!));
});

test("another jump host asks again for every secret behind it", async ({ page, backend }) => {
  await backend.connect({ ssh: await far(backend) });
  await login(page);
  await edit(page);
  const [one, two, last] = [fields(page, "Jump host 1"), fields(page, "Jump host 2"), fields(page, "SSH server")];
  await expect(last.key).toHaveAccessibleDescription(/Leave it empty to keep the saved key/);
  const tests: string[] = [];
  page.on("request", (request) => void (request.url().endsWith("/test") && tests.push(request.url())));
  await one.port.fill("23");
  await button(page, "Test").click();
  await expect(one.key).toBeFocused();
  await expect(one.key).toHaveAccessibleDescription(/^Enter the private key of jump host 1 again\. The saved one is only for the previous jump host 1\./);
  await expect(two.password).toHaveAccessibleDescription(/^Enter the password of jump host 2 again\. The saved one is only for the previous way to it\./);
  await expect(last.key).toHaveAccessibleDescription(/^Enter the private key again\. The saved one is only for the previous way to it\./);
  for (const field of [one.key, two.password, last.key]) await expect(field).toHaveAttribute("aria-invalid", "true");
  for (const { group } of [one, two, last]) await expect(group.getByText("Confirmed key of the server")).toHaveCount(0);
  expect(tests).toEqual([]);

  // The other two are as before when only the last one changes.
  await one.port.fill("22");
  await last.port.fill("22");
  await button(page, "Test").click();
  await expect(last.key).toBeFocused();
  await expect(last.key).toHaveAttribute("aria-invalid", "true");
  for (const field of [one.key, two.password]) await expect(field).toHaveAttribute("aria-invalid", "false");
});

test("what only the server knows to be asked again is marked at its jump host", async ({ page, backend }) => {
  await backend.connect({ ssh: await far(backend) });
  await login(page);
  await edit(page);
  await page.route("**/connections/test", (route) =>
    route.fulfill({ status: 400, json: { error: { code: "invalid", message: "Again.", pg: null }, enterAgain: ["password", "jump2", "ssh"] } }),
  );
  await button(page, "Test").click();
  await expect(fields(page, "Jump host 2").password).toHaveAccessibleDescription(/^Enter it again\./);
  await expect(fields(page, "SSH server").key).toHaveAccessibleDescription(/^Enter it again\./);
  await expect(fields(page, "Jump host 1").key).toHaveAttribute("aria-invalid", "false");
  await expect(dbPassword(page)).toBeFocused();
});

test("a jump host is removed, and the others keep what was written", async ({ page, backend }) => {
  const [key, b] = await made(backend, KEY, HOST_B!);
  await backend.connect({ ssh: await far(backend) });
  await login(page);
  await edit(page);
  const [one, two, last] = [fields(page, "Jump host 1"), fields(page, "Jump host 2"), fields(page, "SSH server")];
  await expect(two.byPassword).toBeChecked();
  await two.password.fill("typed");
  await button(page, "Remove jump host 1").click();
  await expect(add(page)).toBeFocused();
  await expect(removes(page)).toHaveCount(1);
  // The second one is the first now.
  await expect(one.port).toHaveValue("23");
  await expect(one.byPassword).toBeChecked();
  await expect(one.password).toHaveValue("typed");
  await expect(last.group.getByRole("radio", { name: "Private key" })).toBeChecked();
  await button(page, "Remove jump host 1").press("Enter");
  await expect(removes(page)).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "SSH server" })).toHaveCount(0);

  // Directly, with all secrets anew, because the server is now called from somewhere else.
  await last.host.fill(HOST);
  await last.key.fill(key!);
  await button(page, "Test").click();
  await expect(dbPassword(page)).toBeFocused();
  await dbPassword(page).fill("test");
  await save(page).click();
  await expect(question(page)).toHaveAccessibleName("Is this the right SSH server?");
  await expect(question(page)).toContainText(fingerprint(b!));
  await accept(page);
  await expect(tunnel(page)).toHaveCount(0);
  expect((await saved(backend)).ssh).toMatchObject({ host: HOST, port: 26, through: null });
});

test("a key that is held adds or removes only one jump host", async ({ page, backend }) => {
  await login(page);
  await fillDatabase(page, backend);
  await tunnel(page).check();
  const hold = async () => {
    for (let i = 0; i < 5; i++) {
      await page.keyboard.down("Enter");
      await page.waitForTimeout(50);
    }
    await page.keyboard.up("Enter");
  };
  await add(page).click();
  await add(page).focus();
  await hold();
  await expect(removes(page)).toHaveCount(2);
  await expect(fields(page, "Jump host 2").host).toBeFocused();
  await button(page, "Remove jump host 2").focus();
  await hold();
  await expect(removes(page)).toHaveCount(1);
  await expect(add(page)).toBeFocused();
  // The form was not sent either, which would mark what is missing.
  await expect(page.locator("[aria-invalid=true]")).toHaveCount(0);
  await add(page).press("Enter");
  await expect(removes(page)).toHaveCount(2);
});

test("a double click removes only one jump host", async ({ page, backend }) => {
  await page.setViewportSize({ width: 1280, height: 2000 });
  await backend.connect({ ssh: await far(backend, { first: {} }) });
  await login(page);
  await edit(page);
  const remove = button(page, "Remove jump host 1");
  const { x, y, width, height } = (await remove.boundingBox())!;
  const at = [x + width / 2, y + height / 2] as const;
  await page.mouse.click(...at, { clickCount: 2, delay: 30 });
  await expect(removes(page)).toHaveCount(1);
  // The next one is at the same place, and can be removed a little later.
  await page.waitForTimeout(1000);
  await page.mouse.click(...at);
  await expect(removes(page)).toHaveCount(0);
});

test("jump hosts stay as they are while something goes on", async ({ page, backend }) => {
  await backend.connect({ ssh: await far(backend, { first: {} }) });
  await login(page);
  await edit(page);
  await button(page, "Remove jump host 2").click();
  await expect(add(page)).toBeFocused();
  let open = () => {};
  const held = new Promise<void>((resolve) => (open = resolve));
  await page.route("**/connections/test", async (route) => {
    await held;
    await route.fulfill({ status: 422, json: { error: { code: "postgres", message: "No.", pg: null } } });
  });
  const last = fields(page, "SSH server");
  await last.key.fill("k");
  await dbPassword(page).fill("test");
  await button(page, "Test").click();
  await expect(status(page)).toHaveText("Connecting…");
  for (const locked of [add(page), button(page, "Remove jump host 1")]) {
    await expect(locked).toHaveAttribute("aria-disabled", "true");
    await locked.focus();
    await page.keyboard.press("Enter");
    await locked.click({ force: true });
  }
  await expect(removes(page)).toHaveCount(1);
  open();
  await expect(page.getByRole("alert")).toContainText("No.");
  await add(page).click();
  await expect(removes(page)).toHaveCount(2);
});

test("the files of two servers can be read at the same time", async ({ page, backend }) => {
  const [key] = await made(backend, KEY);
  await login(page);
  await fillDatabase(page, backend);
  await fillServer(page);
  await add(page).click();
  const [one, last] = [fields(page, "Jump host 1"), fields(page, "SSH server")];
  await one.fill("nobody.invalid", 22);
  // The first file takes longer than the second.
  await page.evaluate(() => {
    const read = Blob.prototype.text;
    let count = 0;
    Blob.prototype.text = async function () {
      if (++count === 1) await new Promise((resolve) => setTimeout(resolve, 1000));
      return read.call(this);
    };
  });
  const sent: { ssh: { privateKey: string | null; through: { privateKey: string | null } } }[] = [];
  await page.route("**/connections/test", async (route) => {
    sent.push(route.request().postDataJSON());
    await route.continue();
  });
  for (const { group } of [one, last]) {
    await group.locator("input[type=file]").setInputFiles({ name: "id", mimeType: "", buffer: Buffer.from(key!) });
  }
  await button(page, "Test").click();
  await expect(page.getByRole("alert")).toContainText("Jump host 1: ");
  // Without printing the key.
  expect(sent.map(({ ssh }) => [!!ssh.privateKey, !!ssh.through.privateKey])).toEqual([[true, true]]);
});

test("a file for a jump host that is gone lands at no other server", async ({ page, backend }) => {
  await backend.connect({ ssh: await far(backend, { second: { login: "key", privateKey: (await made(backend, KEY))[0], port: 22 } }) });
  await login(page);
  await edit(page);
  const [one, two] = [fields(page, "Jump host 1"), fields(page, "Jump host 2")];
  await expect(two.key).toBeVisible();
  await page.evaluate(() => {
    Blob.prototype.text = async () => {
      await new Promise((resolve) => setTimeout(resolve, 1000));
      document.body.dataset.read = "yes";
      return "of the first";
    };
  });
  await one.group.locator("input[type=file]").setInputFiles({ name: "id", mimeType: "", buffer: Buffer.from("x") });
  await button(page, "Remove jump host 1").click();
  await expect(two.group).toHaveCount(0);
  await expect(page.locator("body")).toHaveAttribute("data-read", "yes");
  await expect(one.port).toHaveValue("22");
  await expect(one.host).toHaveValue("localhost");
  await expect(one.key).toHaveValue("");
  await expect(one.group).not.toContainText("Read from id.");
  await expect(fields(page, "SSH server").key).toHaveValue("");
});

test("the jump hosts fit into a small window", async ({ page, backend }) => {
  await backend.connect({ ssh: await far(backend) });
  await login(page);
  await edit(page);
  await expect(removes(page)).toHaveCount(2);
  await page.setViewportSize({ width: 320, height: 568 });
  const tooWide = await page.locator("main").evaluate((main) => main.scrollWidth > main.clientWidth);
  expect(tooWide).toBe(false);
});
