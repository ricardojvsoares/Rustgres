export type SslMode = "disable" | "prefer" | "require" | "verify-full";
export type Tx = "auto" | "open" | "failed";
export type End = "all" | "more" | "discarded" | "firstPage";
/** Values are Postgres's own text. Long ones are shortened. */
export type Cell = string | null | { short: string; bytes: number };

export interface PgFail {
  kind: "sql" | "connection" | "refused" | "sshKey" | "rejected" | "expired" | "cancelled";
  message: string;
  detail: string | null;
  hint: string | null;
  sqlstate: string | null;
  /** UTF-16 offset into the submitted script. */
  position: number | null;
}

/** The page looks at some of this. All of it goes back to the server with the rows of a copy or a file. */
export interface Column {
  name: string;
  typeName: string;
  /** What gives it a value in a new row that has none. Known only in a table tab, as is `dates`. */
  fill?: "generated" | "identity" | "sequence";
  /** Why another Postgres could misread its values in a script. */
  depends?: "money" | "names" | "floats";
  /** Whether it holds dates or times. */
  dates?: boolean;
}

/** How the session writes dates and intervals, where another Postgres could misread them. It goes back to the server too. */
export interface Styles {
  date?: string;
  interval?: string;
}

export type StreamEvent =
  | { type: "table"; editable: boolean; reason: string | null; meta: TableMeta }
  | { type: "statement"; index: number; start: number; end: number; sql: string; ddl: boolean }
  | { type: "columns"; index: number; resultId?: number; limit?: number; columns: Column[]; styles?: Styles }
  | { type: "done"; index: number; rows: number; ms: number; end: End; open: boolean }
  | { type: "notice"; severity: string; message: string }
  | { type: "failed"; index: number; error: PgFail; ms: number }
  | { type: "tx"; state: Tx };

/** An array is a row. */
export type StreamItem = StreamEvent | Cell[];

export interface ConnectionFields {
  name: string;
  host: string;
  port: number;
  database: string;
  user: string;
  /** `null` keeps the saved password. */
  password: string | null;
  sslMode: SslMode;
  caCert: string | null;
  readOnly: boolean;
  color: string | null;
  /** The schema that names without one refer to. `null` leaves it to the database. */
  defaultSchema: string | null;
}

export interface Connection extends Omit<ConnectionFields, "password"> {
  id: string;
  hasPassword: boolean;
  /** The SSH server that leads to the database. */
  ssh: SavedSsh | null;
}

export type SshLogin = "key" | "password";

/** The secrets themselves never leave the server. */
export interface SavedSsh {
  host: string;
  port: number;
  user: string;
  login: SshLogin;
  hasPrivateKey: boolean;
  hasPassphrase: boolean;
  hasPassword: boolean;
  approved: ServerKey | null;
  /** The jump host before it. */
  through: SavedSsh | null;
}

/** The key of an SSH server, as people compare it. */
export interface ServerKey {
  kind: string;
  fingerprint: string;
}

export class ApiFail extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    readonly pg: PgFail | null = null,
    readonly body: unknown = null,
  ) {
    super(message);
  }
}

/** Whether an SSH server has another key than the confirmed one. Only the form of the connection can help then. */
export const keyChanged = (e: unknown) => e instanceof ApiFail && e.pg?.kind === "sshKey";

/** An answer without the words of Rustgres: it broke off, or something in between answered, such as a proxy. */
export const wordless = (status: number) =>
  new ApiFail(status, "unknown", "The answer of Rustgres broke off, or something else answered in its place.");

/** Whether the request may have arrived or not. A proxy that refuses it for good, such as one that is too large, does not leave that open. */
export const isLost = (e: unknown) =>
  e instanceof ApiFail
  && (e.code === "offline" || (e.code === "unknown" && (e.status < 400 || e.status >= 500 || [408, 425, 429].includes(e.status))));

/**
 * Whether a request may have had its effect in spite of this answer. Only what Rustgres itself says can rule
 * that out, and not when it speaks of a mistake of its own. A request that is too large has not arrived.
 */
export const isOpen = (e: unknown) =>
  e instanceof ApiFail
  && (e.code === "offline" || (e.code === "unknown" && e.status !== 413) || e.status >= 500 || [408, 425, 429].includes(e.status));

let onLoggedOut = () => {};

/** Called when the server no longer accepts this browser's login. */
export function whenLoggedOut(action: () => void) {
  onLoggedOut = action;
}

/** Sends a text as it is, and anything else as JSON. */
export async function request(
  method: string,
  path: string,
  body?: unknown,
  options: { signal?: AbortSignal; keepalive?: boolean } = {},
): Promise<Response> {
  let response: Response;
  try {
    response = await fetch(`/api${path}`, {
      method,
      headers: body === undefined || typeof body === "string" ? {} : { "content-type": "application/json" },
      body: body === undefined ? null : typeof body === "string" ? body : JSON.stringify(body),
      ...options,
    });
  } catch (e) {
    if (options.signal?.aborted && options.signal.reason?.name !== "TimeoutError") throw e;
    throw new ApiFail(0, "offline", "Rustgres is not answering. Check that its container is running.");
  }
  if (response.ok) return response;
  const parsed = await response.json().catch(() => null);
  const error = parsed?.error;
  if (error?.code === "login_required") onLoggedOut();
  throw new ApiFail(
    response.status,
    typeof error?.code === "string" ? error.code : "unknown",
    error?.message ?? `The request failed (${response.status}).`,
    error?.pg ?? null,
    parsed,
  );
}

export async function api<T = void>(method: string, path: string, body?: unknown, options: { signal?: AbortSignal } = {}): Promise<T> {
  const response = await request(method, path, body, options);
  try {
    const text = await response.text();
    return (text ? JSON.parse(text) : undefined) as T;
  } catch (e) {
    if (options.signal?.aborted) throw e;
    throw wordless(response.status);
  }
}

/**
 * Reads a streamed reply, one JSON value per line, as it arrives. The server ends every one with the state
 * of the transaction. Without that it broke off, and fails here, so that no reader takes a part for the whole.
 */
export async function* readEvents(response: Response): AsyncGenerator<StreamItem> {
  const reader = response.body?.pipeThrough(new TextDecoderStream()).getReader();
  let rest = "";
  let last: StreamItem | undefined;
  const parse = (line: string) => (last = JSON.parse(line) as StreamItem);
  const brokeOff = () => wordless(response.status);
  try {
    for (;;) {
      const { done, value } = (await reader?.read().catch(() => Promise.reject(brokeOff()))) ?? { done: true };
      if (done) break;
      const lines = (rest + value).split("\n");
      rest = lines.pop() ?? "";
      for (const line of lines) if (line) yield parse(line);
    }
    if (rest) yield parse(rest);
  } catch (e) {
    throw e instanceof SyntaxError ? brokeOff() : e;
  } finally {
    // Leaving the loop early stops the work on the server.
    reader?.cancel().catch(() => {});
  }
  if (!last || Array.isArray(last) || last.type !== "tx") throw brokeOff();
}

export function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/** What a table tab needs to know about its table. */
export interface TableMeta {
  schema: string;
  name: string;
  kind: string;
  /** `made` when Postgres makes another value for each row that has none. */
  columns: { name: string; typeName: string; nullable: boolean; default: string | null; writable: boolean; made: boolean }[];
  primaryKey: string[];
}
