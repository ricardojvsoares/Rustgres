import { test as base, expect, type APIRequestContext, type Page } from "@playwright/test";

export const PASSWORD = "test";

/** How the Rustgres server under test reaches Postgres. */
export const server = {
  host: process.env.E2E_PG_HOST ?? "pg19",
  port: Number(process.env.E2E_PG_PORT ?? 5432),
  user: "postgres",
  password: "test",
};

export interface Backend {
  api: APIRequestContext;
  database: string;
  /** Saves a connection to the test's own database. */
  connect(change?: object): Promise<string>;
  /** Runs SQL outside the interface and returns its rows. */
  sql(script: string): Promise<string[][]>;
  /** Makes SQL with `HELD` wait until the returned function is called. */
  hold(): Promise<() => Promise<void>>;
}

/** Waits while a test holds it, however long the page takes. A sleep can be over before the page has looked. */
export const HELD = "held()";

/** Rustgres works out all rows of a query with side effects before it shows any. Taking a lock is one, unless this hides it. */
const HOLD = `create function held() returns text stable language plpgsql
  as $$ begin perform pg_advisory_xact_lock_shared(1); return ''; end $$; select pg_advisory_lock(1)`;

export const test = base.extend<{ backend: Backend; workspace: Page }>({
  baseURL: async ({}, use, info) => {
    const url = process.env.E2E_URL ?? `http://127.0.0.1:${58432 + info.parallelIndex}`;
    await use(url);
  },

  /** An empty Rustgres and an empty database. */
  backend: async ({ playwright, baseURL }, use, info) => {
    const api = await playwright.request.newContext({ baseURL: baseURL! });
    expect((await api.post("/api/login", { data: { password: PASSWORD } })).ok()).toBe(true);
    for (const tab of await (await api.get("/api/tabs")).json()) await api.delete(`/api/tabs/${tab.id}`);
    for (const c of await (await api.get("/api/connections")).json()) {
      if (c.id !== "env") await api.delete(`/api/connections/${c.id}`);
    }
    await api.put("/api/settings/theme", { data: { value: "system" } });
    await api.put("/api/settings/layout", { data: { value: "{}" } });
    await api.put("/api/settings/preferences", { data: { value: "{}" } });
    for (const query of await (await api.get("/api/saved")).json()) await api.delete(`/api/saved/${query.id}`);
    await api.delete("/api/history?pinned=true");

    const form = (database: string) => ({
      ...server, database, name: database, sslMode: "disable", caCert: null, readOnly: false, color: null,
    });
    const save = async (data: object) => {
      const saved = await api.post("/api/connections", { data });
      expect(saved.ok()).toBe(true);
      return (await saved.json()).id as string;
    };
    const run = async (tab: string, connectionId: string, script: string) => {
      const reply = await api.post(`/api/tabs/${tab}/run`, { data: { connectionId, script } });
      const lines = (await reply.text()).trimEnd().split("\n").map((line) => JSON.parse(line));
      const failed = lines.find((line) => line.type === "failed");
      if (failed) throw new Error(`${failed.error.message}: ${script}`);
      return lines.filter(Array.isArray);
    };

    // Several runs can share one Postgres, and each begins to count its workers at 0.
    const database = `e2e_${process.pid}_${info.parallelIndex}_${Date.now()}`;
    const admin = await save(form("postgres"));
    await run("admin", admin, `create database ${database}`);
    const direct = await save(form(database));
    await run("direct", direct, "select 1");
    for (const id of [admin, direct]) await api.delete(`/api/connections/${id}`);

    await use({
      api,
      database,
      connect: (change = {}) => save({ ...form(database), name: "shop", ...change }),
      sql: async (script) => {
        const id = await save(form(database));
        try {
          return await run("direct", id, script);
        } finally {
          await api.delete(`/api/connections/${id}`);
        }
      },
      hold: async () => {
        const id = await save(form(database));
        await run("holder", id, HOLD);
        // Its session ends with the connection, and the lock with the session.
        return async () => expect((await api.delete(`/api/connections/${id}`)).ok()).toBe(true);
      },
    });

    await api.post("/api/tabs/direct/disconnect");
    const id = await save(form("postgres"));
    await run("admin", id, `drop database ${database} with (force)`);
    await api.delete(`/api/connections/${id}`);
    await api.dispose();
  },

  /** A logged-in page with one connection. */
  workspace: async ({ page, backend }, use) => {
    await backend.connect();
    await login(page);
    // Tests may add connections of their own, which this page must not pick up.
    await expect(page.getByRole("textbox", { name: "SQL" })).toBeVisible();
    // Requests that are still on their way would mix with those of the test.
    await expect(page.getByRole("treeitem", { name: "public", exact: true })).toBeVisible();
    await use(page);
  },
});

export async function login(page: Page) {
  await page.goto("/");
  await page.getByLabel("Password").fill(PASSWORD);
  await page.getByRole("button", { name: "Log in" }).click();
}

export { expect };
