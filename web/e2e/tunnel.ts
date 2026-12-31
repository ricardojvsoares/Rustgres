import { createHash } from "node:crypto";
import type { Page } from "@playwright/test";
import { expect, server, type Backend } from "./fixtures";
import { button } from "./helpers";

/** The SSH server of `compose.test.yaml`. On port 26 it shows other keys than on the others. */
export const USER = "ana";
export const HOST = "ssh";

/**
 * Reads files that the SSH server made when it started: keys and passwords that nobody knows beforehand.
 * The Postgres server with TLS can see them too. It sends them in lines, because long values are shortened.
 */
export async function made(backend: Backend, ...names: string[]) {
  const id = await backend.connect({ host: "pg19tls", port: 5432, database: "postgres" });
  const files: string[] = [];
  for (const name of names) {
    const script = `select line from regexp_split_to_table(pg_read_file('/keys/${name}'), '\\n') with ordinality f(line, n) order by n`;
    const reply = await backend.api.post("/api/tabs/keys/run", { data: { connectionId: id, script } });
    const lines = (await reply.text()).trimEnd().split("\n").map((line) => JSON.parse(line)).filter(Array.isArray);
    // The text of a file must not end up in the report of a test.
    expect(lines.length > 0 && lines.every(([line]) => typeof line === "string"), `${name} was read`).toBe(true);
    files.push(lines.map(([line]) => line).join("\n"));
  }
  await backend.api.delete(`/api/connections/${id}`);
  return files;
}

/** A key as the form shows it, worked out here from the file of the SSH server. */
export const fingerprint = (publicKey: string) =>
  `SHA256:${createHash("sha256").update(Buffer.from(publicKey.split(" ")[1]!, "base64")).digest("base64").replace(/=+$/, "")}`;

export const tunnel = (page: Page) => page.getByRole("checkbox", { name: "Connect through SSH" });
export const sshHost = (page: Page) => page.getByLabel("SSH host");
export const sshPort = (page: Page) => page.getByLabel("SSH port");
export const sshUser = (page: Page) => page.getByLabel("SSH user");
export const privateKey = (page: Page) => page.getByLabel("Private key", { exact: true }).and(page.locator("textarea"));
export const dbPassword = (page: Page) => page.getByLabel("Password", { exact: true }).and(page.locator("input[type=password]"));
export const question = (page: Page) => page.getByRole("dialog");
/** The box that has to be ticked before a key can be accepted. */
export const compared = (page: Page) => question(page).getByRole("checkbox");
/** Accepts the key as somebody does who has compared it. */
export async function accept(page: Page, name = "Trust this key") {
  await compared(page).check();
  await button(page, name).click();
}
export const no = (page: Page) => question(page).getByRole("button", { name: "Cancel" });

/** Fills in the database, as the SSH server sees it. */
export async function fillDatabase(page: Page, backend: Backend) {
  await page.getByLabel("Host", { exact: true }).fill(server.host);
  await page.getByLabel("Port", { exact: true }).fill(String(server.port));
  await page.getByLabel("Database").fill(backend.database);
  await page.getByLabel("User", { exact: true }).fill(server.user);
  await dbPassword(page).fill(server.password);
  await page.getByLabel("SSL mode").selectOption("disable");
}

/** Turns the switch on, and says which server. */
export async function fillServer(page: Page, port = 22) {
  await tunnel(page).check();
  await sshHost(page).fill(HOST);
  await sshPort(page).fill(String(port));
  await sshUser(page).fill(USER);
}

/** Saves a connection through the SSH server without the form. */
export const connectThrough = (backend: Backend, change: object) =>
  backend.connect({ ssh: { host: HOST, port: 22, user: USER, login: "key", ...change } });

export const save = (page: Page) => button(page, "Save");
