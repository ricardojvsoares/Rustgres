import type { CatalogObject } from "./catalog.svelte";
import { api, ApiFail, errorText, whenLoggedOut, type Connection } from "./api";
import { Attention } from "./attention.svelte";
import type { ExportOf } from "./export";

export type Theme = "system" | "dark" | "light";
const THEMES: Theme[] = ["system", "dark", "light"];

export type Category = "general" | "editor" | "execution" | "results" | "connections" | "shortcuts";

/** A question that must be answered before something is lost. */
export interface Question {
  title: string;
  text: string;
  confirm: string;
  /** The statements that would run. */
  sql?: string;
  /** Something that can be included as well. */
  option?: string;
  answer: (yes: boolean, option: boolean) => void;
}

/** What the whole page shares. */
class App extends Attention {
  /** `null` until the server has said. */
  loggedIn = $state<boolean | null>(null);
  connections = $state<Connection[]>([]);
  connectionId = $state<string | null>(null);
  /** The connection screen: closed, the list, or the form for a new connection or an existing one. */
  form = $state<null | "choose" | "new" | Connection>(null);
  /** What the properties dialog describes. */
  properties = $state<null | CatalogObject | { schema: string }>(null);
  /** The settings, when they are open. */
  settings = $state<Category | null>(null);
  /** What the export panel is about, when it is open. */
  exportPanel = $state<null | ExportOf>(null);
  theme = $state(readTheme());
  /** What went wrong with exported files. Other messages do not replace it. */
  fileNotice = $state<string | null>(null);
  /** A message about something that went well, but not quite as one may expect. */
  remark = $state<string | null>(null);
  question = $state<Question | null>(null);
  palette = $state<null | "commands" | "history" | "tables">(null);
}

export const app = new App();

function readTheme(): Theme {
  const saved = localStorage.getItem("theme") as Theme;
  return THEMES.includes(saved) ? saved : "light";
}

const prefersLight = matchMedia("(prefers-color-scheme: light)");
prefersLight.addEventListener("change", applyTheme);

export function applyTheme() {
  const system = prefersLight.matches ? "light" : "dark";
  document.documentElement.dataset.theme = app.theme === "system" ? system : app.theme;
}

export const nextTheme = () => setTheme(THEMES[(THEMES.indexOf(app.theme) + 1) % THEMES.length]!);

export function setTheme(theme: Theme) {
  app.theme = theme;
  // Kept in the browser too, so the page never flashes the other theme while loading.
  localStorage.setItem("theme", app.theme);
  applyTheme();
  report(api("PUT", "/settings/theme", { value: app.theme }));
}

function showLogin() {
  // It would lie over the login.
  app.exportPanel = null;
  app.loggedIn = false;
}
whenLoggedOut(showLogin);

/** Work to finish before the workspace is shown. */
export const whenEntering: (() => Promise<void>)[] = [];

/** Work to do once the workspace is there. */
export const whenEntered: (() => void)[] = [];

/** Shows a background failure, unless it was only the login running out. */
export function report(work: Promise<unknown>) {
  work.catch((e) => {
    if (!(e instanceof ApiFail && e.code === "login_required")) app.say(errorText(e), e instanceof Error ? e : undefined);
  });
}

export async function start() {
  try {
    await api("GET", "/me");
  } catch (e) {
    if (e instanceof ApiFail && e.code !== "login_required") app.notice = e.message;
    app.loggedIn = false;
    return;
  }
  await enter();
}

export async function enter() {
  const [connections, theme] = await Promise.all([
    api<Connection[]>("GET", "/connections"),
    api<{ value: Theme | null }>("GET", "/settings/theme"),
  ]);
  if (theme.value && THEMES.includes(theme.value)) {
    app.theme = theme.value;
    localStorage.setItem("theme", app.theme);
    applyTheme();
  }
  await Promise.all(whenEntering.map((load) => load()));
  setConnections(connections);
  // It is about a copy from before the login.
  app.remark = null;
  app.form = connections.length ? null : "new";
  app.loggedIn = true;
  for (const work of whenEntered) work();
}

function setConnections(connections: Connection[]) {
  app.connections = connections;
  const wanted = app.connectionId ?? localStorage.getItem("connection");
  const found = connections.find((c) => c.id === wanted) ?? connections[0];
  app.connectionId = found?.id ?? null;
}

/** A form that is open stays, with what was written in it, unless its connection is gone. */
export async function refreshConnections(select?: string) {
  if (select) selectConnection(select);
  const connections = await api<Connection[]>("GET", "/connections");
  setConnections(connections);
  const { form } = app;
  const stays = form === "new" || (form && form !== "choose" && connections.some(({ id }) => id === form.id));
  if (!stays) app.form = connections.length ? null : "new";
}

export function selectConnection(id: string) {
  app.connectionId = id;
  localStorage.setItem("connection", id);
}

export function currentConnection(): Connection | undefined {
  return app.connections.find((c) => c.id === app.connectionId);
}

export const ask = (question: Omit<Question, "answer" | "option">) => askWith(question).then(({ yes }) => yes);

/** Asks, and also returns whether the question's option was chosen. */
export function askWith(question: Omit<Question, "answer">): Promise<{ yes: boolean; option: boolean }> {
  return new Promise((resolve) => {
    app.question = {
      ...question,
      answer: (yes, option) => {
        app.question = null;
        resolve({ yes, option });
      },
    };
  });
}

export async function logOut() {
  await api("POST", "/logout");
  showLogin();
}
