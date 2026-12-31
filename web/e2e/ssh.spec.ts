import type { Page } from "@playwright/test";
import { expect, login, server, test } from "./fixtures";
import { button, cell, editor, menuItem, run, treeItem } from "./helpers";
import { gate, give, openImport, reviewButton, screen } from "./importing";
import {
  accept, compared, connectThrough, dbPassword, fillDatabase, fillServer, fingerprint, HOST, made, no, privateKey, question, save, sshHost, sshPort,
  sshUser, tunnel, USER,
} from "./tunnel";

const KEY = "ed25519-openssh.plain";
const [HOST_A, HOST_B] = ["host-a-ed25519.pub", "host-b-ed25519.pub"];
const saved = async (backend: { api: Page["request"] }) => (await (await backend.api.get("/api/connections")).json())[0];
const edit = (page: Page) => page.getByRole("banner").getByRole("button", { name: "Edit connection" }).click();

/** Fails without printing what it looked for. */
async function holdsNone(page: Page, secrets: string[]) {
  const found = await page.evaluate((secrets) => {
    const fields = [...document.querySelectorAll<HTMLInputElement>("input, textarea")].map((field) => field.value);
    const places = [document.body.innerHTML, ...fields, JSON.stringify({ ...localStorage }), JSON.stringify({ ...sessionStorage }), location.href];
    return secrets.some((secret) => places.some((place) => place.includes(secret)));
  }, secrets);
  expect(found, "a secret is in the page or in the browser's storage").toBe(false);
}
/** The middle of a private key, in one line, so that line breaks do not matter. */
const middle = (key: string) => key.trim().split("\n")[2]!;

test("a new connection through SSH asks about the server's key once, and then works", async ({ page, backend }) => {
  const [key, hostKey] = await made(backend, KEY, HOST_A);
  await login(page);
  await fillDatabase(page, backend);
  await fillServer(page);
  await expect(page.getByLabel("Host", { exact: true })).toHaveAccessibleDescription("As seen from the SSH server. There, localhost means that server itself.");
  await privateKey(page).fill(key!);
  await button(page, "Save and connect").click();

  await expect(question(page)).toHaveAccessibleName("Is this the right SSH server?");
  await expect(question(page)).toContainText(`${HOST}:22`);
  await expect(question(page)).toContainText(`ED25519 ${fingerprint(hostKey!)}`);
  await expect(question(page)).toContainText("ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub");
  await expect(no(page)).toBeFocused();
  expect(await saved(backend)).toBeUndefined();
  await accept(page);

  await expect(page.getByRole("combobox", { name: "Connection" })).toContainText(backend.database);
  await run(page, "select 42 as answer");
  await expect(cell(page, "42")).toBeVisible();
  expect((await saved(backend)).ssh).toEqual({
    host: HOST, port: 22, user: USER, login: "key", hasPrivateKey: true, hasPassphrase: false, hasPassword: false,
    approved: { kind: "ED25519", fingerprint: fingerprint(hostKey!) }, through: null,
  });

  // From now on the page only knows that there is a key.
  await holdsNone(page, [middle(key!)]);
  await edit(page);
  await expect(privateKey(page)).toHaveValue("");
  await expect(privateKey(page)).toHaveAccessibleDescription(/Leave it empty to keep the saved key/);
  await expect(page.getByText(`ED25519 ${fingerprint(hostKey!)}`)).toBeVisible();
  await holdsNone(page, [middle(key!)]);
  await button(page, "Test").click();
  await expect(page.getByRole("status")).toContainText("Connected to Postgres 19");
  await page.getByLabel("Name").fill("far away");
  await save(page).click();
  await expect(page.getByRole("combobox", { name: "Connection" })).toContainText("far away");
  await run(page, "select 43 as answer");
  await expect(cell(page, "43")).toBeVisible();
});

test("without a yes nothing is confirmed, and the focus is back", async ({ page, backend }) => {
  const [password] = await made(backend, "password");
  await login(page);
  await fillDatabase(page, backend);
  await fillServer(page);
  await page.getByRole("radio", { name: "Password" }).check();
  await expect(privateKey(page)).toHaveCount(0);
  await page.getByLabel("SSH password").fill(password!);
  for (const key of ["Escape", "Enter"]) {
    await button(page, "Test").focus();
    await page.keyboard.press("Enter");
    await expect(question(page)).toBeVisible();
    await page.keyboard.press(key);
    await expect(question(page)).toHaveCount(0);
    await expect(page.getByRole("alert")).toContainText(`The key of ${HOST}:22 is not approved. No login was sent.`);
    await expect(button(page, "Test")).toBeFocused();
    await expect(sshHost(page)).toHaveValue(HOST);
  }
  await button(page, "Test").click();
  await accept(page);
  await expect(page.getByRole("status")).toContainText("Connected to Postgres 19");
  // A test saves nothing.
  expect(await saved(backend)).toBeUndefined();
  // Now it is confirmed, and nobody asks again.
  await button(page, "Save and connect").click();
  await expect(page.getByRole("combobox", { name: "Connection" })).toContainText(backend.database);
  expect((await saved(backend)).ssh).toMatchObject({ login: "password", hasPassword: true, hasPrivateKey: false });
  await holdsNone(page, [password!]);
});

test("another SSH server gets no saved secret, and its key is asked about", async ({ page, backend }) => {
  const [key, hostA, hostB] = await made(backend, KEY, HOST_A, HOST_B);
  await connectThrough(backend, { privateKey: key, approvedKey: hostA });
  await login(page);
  await edit(page);
  await expect(sshPort(page)).toHaveValue("22");
  await sshPort(page).fill("26");
  await expect(page.getByText(fingerprint(hostA!))).toHaveCount(0);
  await expect(privateKey(page)).not.toHaveAccessibleDescription(/keep the saved key/);
  await save(page).click();
  await expect(privateKey(page)).toHaveAccessibleDescription(/Enter the private key again\. The saved one is only for the previous SSH server\./);
  await expect(privateKey(page)).toBeFocused();
  await privateKey(page).fill(key!);
  await save(page).click();
  await expect(page.getByRole("alert")).toContainText("Enter the password again. The saved one is only for the previous SSH server.");
  await expect(dbPassword(page)).toBeFocused();
  await expect(dbPassword(page)).toHaveAttribute("aria-invalid", "true");
  await dbPassword(page).fill(server.password);
  await save(page).click();
  await expect(question(page)).toHaveAccessibleName("Is this the right SSH server?");
  await expect(question(page)).toContainText(`${HOST}:26`);
  await expect(question(page)).toContainText(fingerprint(hostB!));
  expect((await saved(backend)).ssh).toMatchObject({ port: 22, approved: { fingerprint: fingerprint(hostA!) } });
  await accept(page);
  await expect(editor(page)).toBeVisible();
  expect((await saved(backend)).ssh).toMatchObject({ port: 26, approved: { fingerprint: fingerprint(hostB!) } });
  await run(page, "select 42 as answer");
  await expect(cell(page, "42")).toBeVisible();
});

test("a key confirmed for one address does not count for the next one", async ({ page, backend }) => {
  const [key, hostA, hostB] = await made(backend, KEY, HOST_A, HOST_B);
  await login(page);
  await fillDatabase(page, backend);
  await fillServer(page);
  await privateKey(page).fill(key!);
  await button(page, "Test").click();
  await accept(page);
  await expect(page.getByRole("status")).toContainText("Connected to Postgres 19");
  await expect(page.getByText(fingerprint(hostA!))).toBeVisible();
  const sent: (string | null)[] = [];
  await page.route("**/connections/test", async (route) => {
    sent.push(route.request().postDataJSON().ssh.approvedKey);
    await route.continue();
  });
  await sshPort(page).fill("26");
  await expect(page.getByText(fingerprint(hostA!))).toHaveCount(0);
  await button(page, "Test").click();
  await expect(question(page)).toContainText(`${HOST}:26`);
  await expect(question(page)).toContainText(fingerprint(hostB!));
  await accept(page);
  await expect(page.getByRole("status")).toContainText("Connected to Postgres 19");
  // Back at the first one, its own key counts, which was confirmed too.
  await sshPort(page).fill("22");
  await expect(page.getByText(fingerprint(hostB!))).toHaveCount(0);
  await button(page, "Test").click();
  await expect(page.getByRole("status")).toContainText("Connected to Postgres 19");
  await expect(page.getByText(fingerprint(hostA!))).toBeVisible();
  const inFile = (file: string) => file.split(" ").slice(0, 2).join(" ").trim();
  expect(sent).toEqual([null, inFile(hostB!), inFile(hostA!)]);
});

test("when a key changes again in the same form, the last answer counts", async ({ page, backend }) => {
  await login(page);
  await fillDatabase(page, backend);
  await fillServer(page);
  await privateKey(page).fill("not opened here");
  const sent: (string | null)[] = [];
  await page.route("**/connections/test", async (route) => {
    const { host, port, approvedKey } = route.request().postDataJSON().ssh;
    sent.push(approvedKey);
    const next = [null, "first"].indexOf(approvedKey);
    if (next < 0) return route.fulfill({ json: { version: "19" } });
    const key = ["first", "second"][next]!;
    const sshKey = { host, port, jump: null, kind: "ED25519", fingerprint: `SHA256:${key}`, key, previous: null };
    await route.fulfill({ status: 409, json: { error: { code: "ssh_key_unknown", message: "Another key." }, sshKey } });
  });
  await button(page, "Test").click();
  await expect(question(page)).toContainText("SHA256:first");
  await accept(page);
  await expect(question(page)).toContainText("SHA256:second");
  await accept(page);
  await expect(page.getByRole("status")).toContainText("Connected to Postgres 19");
  expect(sent).toEqual([null, "first", "second"]);
});

test("a changed key stops everything, and only the form can replace it", async ({ page, backend }) => {
  const [key, hostA, hostB] = await made(backend, KEY, HOST_A, HOST_B);
  await connectThrough(backend, { privateKey: key, approvedKey: hostB });
  await login(page);
  const tree = page.getByRole("complementary", { name: "Schema" }).getByRole("alert");
  await expect(tree).toContainText(`The key of ${HOST}:22 has changed. No login was sent.`);
  await expect(tree.getByRole("button")).toHaveText(["Edit connection"]);
  await editor(page).fill("select 42 as answer");
  await page.keyboard.press("Control+Enter");
  const failure = page.getByRole("region", { name: "Results" }).getByRole("alert");
  await expect(failure).toContainText(`The key of ${HOST}:22 has changed. No login was sent.`);
  await expect(failure.getByRole("button")).toHaveText(["Edit connection"]);
  await failure.getByRole("button").click();

  await expect(page.getByRole("heading", { name: "Edit connection" })).toBeVisible();
  await button(page, "Test").click();
  await expect(question(page)).toHaveAccessibleName("The key of the SSH server has changed");
  await expect(question(page).getByRole("definition")).toHaveText([`ED25519 ${fingerprint(hostB!)}`, `ED25519 ${fingerprint(hostA!)}`]);
  await expect(question(page)).toContainText("somebody else may be answering in its place");
  await expect(no(page)).toBeFocused();
  await no(page).click();
  await expect(page.getByRole("alert")).toContainText("has changed. No login was sent.");
  expect((await saved(backend)).ssh.approved.fingerprint).toBe(fingerprint(hostB!));

  await button(page, "Test").click();
  await accept(page, "Use the new key");
  await expect(page.getByRole("status")).toContainText("Connected to Postgres 19");
  await expect(page.getByRole("status")).toContainText("Save the connection to keep the new key.");
  expect((await saved(backend)).ssh.approved.fingerprint).toBe(fingerprint(hostB!));
  // Nothing has to be entered again.
  await save(page).click();
  await expect(page.getByRole("treeitem", { name: "public", exact: true })).toBeVisible();
  expect((await saved(backend)).ssh.approved.fingerprint).toBe(fingerprint(hostA!));
  await run(page, "select 42 as answer");
  await expect(cell(page, "42")).toBeVisible();
});

test("a key is read from a file, and an encrypted one needs its passphrase", async ({ page, backend }) => {
  const [key, passphrase] = await made(backend, "ed25519-openssh.locked", "passphrase");
  await login(page);
  await fillDatabase(page, backend);
  await fillServer(page);
  const chooser = page.waitForEvent("filechooser");
  await button(page, "Read from a file…").click();
  await (await chooser).setFiles({ name: "id_ed25519", mimeType: "", buffer: Buffer.from(key!) });
  await expect(page.getByText("Read from id_ed25519.")).toBeVisible();
  // It is on the screen as little as a password.
  expect(await privateKey(page).evaluate((field) => getComputedStyle(field).getPropertyValue("-webkit-text-security"))).toBe("disc");
  await button(page, "Test").click();
  await expect(page.getByRole("alert")).toContainText("The private key needs its passphrase.");
  await page.getByLabel("Passphrase").fill(passphrase!);
  await button(page, "Test").click();
  await accept(page);
  await expect(page.getByRole("status")).toContainText("Connected to Postgres 19");
  await button(page, "Save and connect").click();
  await expect(editor(page)).toBeVisible();
  await edit(page);
  await expect(page.getByLabel("Passphrase")).toHaveAccessibleDescription(/Leave it empty to keep the saved one/);
  await holdsNone(page, [middle(key!), passphrase!]);

  // A new key does not get the old passphrase.
  await privateKey(page).fill(key!);
  await expect(page.getByLabel("Passphrase")).not.toHaveAccessibleDescription(/saved/);
  await save(page).click();
  await expect(page.getByRole("alert")).toContainText("The private key needs its passphrase.");
});

test("a file that cannot be a key is refused in the page", async ({ page, backend }) => {
  void backend;
  await login(page);
  await tunnel(page).check();
  const file = page.locator("input[type=file]");
  await file.setInputFiles({ name: "backup.tar", mimeType: "", buffer: Buffer.alloc(64 * 1024 + 1, "x") });
  await expect(privateKey(page)).toHaveAccessibleDescription(/backup\.tar is too large for a private key\./);
  await expect(privateKey(page)).toHaveValue("");
  await file.setInputFiles({ name: "id", mimeType: "", buffer: Buffer.from("not a key") });
  await expect(privateKey(page)).toHaveValue("not a key");
  await expect(page.getByText("Read from id.")).toBeVisible();
  await privateKey(page).fill("another");
  await expect(page.getByText("Read from id.")).toHaveCount(0);
});

test("the switch comes and goes with the tunnel", async ({ page, backend }) => {
  const [key, hostA] = await made(backend, KEY, HOST_A);
  await connectThrough(backend, { privateKey: key, approvedKey: hostA });
  await login(page);
  await edit(page);
  await expect(tunnel(page)).toBeChecked();
  await sshUser(page).fill("eva");
  await tunnel(page).uncheck();
  await expect(sshHost(page)).toHaveCount(0);
  await expect(page.getByLabel("Host", { exact: true })).toHaveAccessibleDescription("");
  await tunnel(page).check();
  await expect(sshUser(page)).toHaveValue("eva");
  await tunnel(page).uncheck();
  // The password was entered for another way to the database.
  await save(page).click();
  await expect(page.getByRole("alert")).toContainText("only for the previous way to the database");
  await expect(dbPassword(page)).toBeFocused();
  await dbPassword(page).fill(server.password);
  await save(page).click();
  await expect(editor(page)).toBeVisible();
  expect((await saved(backend)).ssh).toBeNull();
});

test("problems of the SSH server are shown at its fields", async ({ page, backend }) => {
  await login(page);
  await fillDatabase(page, backend);
  await tunnel(page).check();
  await sshPort(page).fill("");
  await button(page, "Save and connect").click();
  await expect(sshHost(page)).toHaveAccessibleDescription(/Enter the host of the SSH server\./);
  await expect(sshHost(page)).toBeFocused();
  await expect(sshPort(page)).toHaveAccessibleDescription("Enter a port from 1 to 65535.");
  await expect(sshUser(page)).toHaveAccessibleDescription("Enter the user of the SSH server.");
  await expect(privateKey(page)).toHaveAccessibleDescription(/Enter the private key\./);
});

test("localhost as the SSH server explains containers and offers the fix", async ({ page, backend }) => {
  await login(page);
  await fillDatabase(page, backend);
  await fillServer(page, 1);
  await sshHost(page).fill("localhost");
  await page.getByRole("radio", { name: "Password" }).check();
  await page.getByLabel("SSH password").fill("x");
  await button(page, "Test").click();
  await expect(page.getByRole("alert")).toContainText("Nothing answers at localhost:1.");
  await expect(page.getByRole("alert")).toContainText("means the Rustgres container itself. To reach an SSH server on your computer");
  await button(page, "Use host.docker.internal").click();
  await expect(sshHost(page)).toHaveValue("host.docker.internal");
  await expect(page.getByLabel("Host", { exact: true })).toHaveValue(server.host);
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("the fields are downloaded when they are wanted, and say so when that fails", async ({ page, backend }) => {
  void backend;
  await login(page);
  await expect(tunnel(page)).toBeVisible();
  await page.route("**/assets/*", (route) => route.abort());
  await tunnel(page).check();
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  await page.unroute("**/assets/*");
  await button(page, "Try again").click();
  await expect(sshHost(page)).toBeVisible();
  await expect(tunnel(page)).toBeFocused();
});

test("a tunnel is set up by keyboard alone", async ({ page, backend }) => {
  const [password] = await made(backend, "password");
  await login(page);
  await fillDatabase(page, backend);
  const tabTo = async (target: ReturnType<Page["getByLabel"]>) => {
    for (let i = 0; i < 30; i++) {
      if (await target.evaluate((e) => e === document.activeElement)) return;
      await page.keyboard.press("Tab");
    }
    throw new Error("Tab does not lead there.");
  };
  await tabTo(tunnel(page));
  await page.keyboard.press("Space");
  await expect(sshHost(page)).toBeVisible();
  await tabTo(sshHost(page));
  await page.keyboard.type(HOST);
  await tabTo(sshUser(page));
  await page.keyboard.type(USER);
  await tabTo(page.getByRole("radio", { name: "Private key" }));
  await page.keyboard.press("ArrowDown");
  await tabTo(page.getByLabel("SSH password"));
  await page.keyboard.insertText(password!);
  await page.keyboard.press("Enter");
  await expect(no(page)).toBeFocused();
  await tabTo(compared(page));
  await page.keyboard.press("Space");
  await tabTo(button(page, "Trust this key"));
  await page.keyboard.press("Enter");
  await expect(page.getByRole("combobox", { name: "Connection" })).toContainText(backend.database);
});

test("an import leads to the form, too, when the key has changed", async ({ page, backend }) => {
  const [key, hostA, hostB] = await made(backend, KEY, HOST_A, HOST_B);
  await backend.sql("create table people(id int); create table pets(id int)");
  const id = await connectThrough(backend, { privateKey: key, approvedKey: hostA });
  await login(page);
  await openImport(page, "people");
  await expect(screen(page)).toContainText("Choose a file, or drop it here");
  const form = (await (await backend.api.get("/api/connections")).json())[0];
  const ssh = { host: HOST, port: 22, user: USER, login: "key", approvedKey: hostB };
  expect((await backend.api.put(`/api/connections/${id}`, { data: { ...form, password: null, ssh } })).ok()).toBe(true);
  await give(page, "people.csv", "id\n1\n");
  await expect(screen(page)).toContainText("Values were not checked: The key of");
  await reviewButton(page).click();
  const alert = screen(page).getByRole("alert");
  await expect(alert).toContainText(`The key of ${HOST}:22 has changed. No login was sent.`);
  await expect(alert.getByRole("button")).toHaveText(["Edit connection"]);
  // The same when only the table was read.
  await treeItem(page, "pets").click({ button: "right" });
  await menuItem(page, "Import a file…").click();
  await expect(screen(page)).toContainText("Choose a file, or drop it here");
  // The list of tables cannot be read either, and says so in a place of its own.
  const table = alert.filter({ has: button(page, "Edit connection") });
  await expect(table).toContainText("has changed. No login was sent.");
  await table.getByRole("button").click();
  await expect(sshHost(page)).toHaveValue(HOST);
});

test("a review leads to the form, too, and can be applied once the new key is confirmed", async ({ page, backend }) => {
  const [key, hostA, hostB] = await made(backend, KEY, HOST_A, HOST_B);
  await backend.sql("create table people(id int primary key, name text); insert into people values (1, 'Ana')");
  const id = await connectThrough(backend, { privateKey: key, approvedKey: hostA });
  await login(page);
  await treeItem(page, "people").click();
  await cell(page, "Ana").dblclick();
  await page.getByRole("textbox", { name: "Edit value" }).fill("Eva");
  await page.keyboard.press("Enter");
  await page.getByRole("button", { name: /^Review/ }).click();
  const review = page.getByRole("region", { name: "Review" });
  await expect(review).toContainText(`through ${USER}@${HOST}`);

  const form = (await (await backend.api.get("/api/connections")).json())[0];
  const ssh = { host: HOST, port: 22, user: USER, login: "key", approvedKey: hostB };
  expect((await backend.api.put(`/api/connections/${id}`, { data: { ...form, password: null, ssh } })).ok()).toBe(true);
  await button(page, "Apply").click();
  const alert = review.getByRole("alert");
  await expect(alert).toContainText(`The key of ${HOST}:22 has changed. No login was sent.`);
  await expect(alert.getByRole("button")).toHaveText(["Edit connection"]);
  await alert.getByRole("button").click();
  await button(page, "Test").click();
  await accept(page, "Use the new key");
  await expect(page.getByRole("status")).toContainText("Connected to Postgres 19");
  await save(page).click();

  // The changes are still there, and so is their review.
  await expect(review).toContainText("Eva");
  await button(page, "Apply").click();
  await expect(cell(page, "Eva")).toBeVisible();
  expect(await backend.sql("select name from people")).toEqual([["Eva"]]);
});

test("everything fits into a small window", async ({ page, backend }) => {
  const [key, hostB] = await made(backend, KEY, HOST_B);
  await connectThrough(backend, { privateKey: key, approvedKey: hostB });
  await page.setViewportSize({ width: 360, height: 560 });
  await login(page);
  await edit(page);
  await expect(sshHost(page)).toBeVisible();
  const wider = (selector: string) => page.locator(selector).evaluate((e) => e.scrollWidth - e.clientWidth);
  expect(await wider("main")).toBe(0);
  await button(page, "Test").click();
  await expect(question(page)).toBeVisible();
  expect(await wider("dialog")).toBe(0);
  for (const print of await question(page).getByRole("definition").all()) await expect(print).toBeInViewport({ ratio: 1 });
  await compared(page).check();
  // One has to scroll to them here.
  for (const name of ["Cancel", "Use the new key"]) {
    const answer = question(page).getByRole("button", { name });
    await answer.scrollIntoViewIfNeeded();
    await expect(answer).toBeInViewport({ ratio: 1 });
  }
  await accept(page, "Use the new key");
  await expect(page.getByRole("status")).toContainText("Connected to Postgres 19");
});

test("the question waits for the fields when they are still on their way", async ({ page, backend }) => {
  const [key, hostA, hostB] = await made(backend, KEY, HOST_A, HOST_B);
  await connectThrough(backend, { privateKey: key, approvedKey: hostB });
  await login(page);
  await expect(editor(page)).toBeVisible();
  const { open, opened } = gate();
  await page.route("**/assets/*", async (route) => {
    await opened;
    await route.continue();
  });
  await edit(page);
  const asked = page.waitForResponse((r) => r.url().endsWith("/connections/test"));
  await button(page, "Test").click();
  expect((await asked).status()).toBe(409);
  await expect(page.getByRole("status")).toHaveText("Connecting…");
  open();
  await expect(question(page)).toContainText(fingerprint(hostA!));
});
