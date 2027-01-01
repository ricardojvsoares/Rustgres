import { afterEach, expect, test, vi } from "vitest";
import { ApiFail, type PgFail } from "../api";
import { Unreadable, type Part } from "./decode";
import { Transfer, type End, type Now, type Outcome } from "./transfer";

const OUTCOME: Outcome = {
  read: 0, inserted: 0, updated: 0, kept: 0, deleted: 0, invalid: { rows: 0, first: [] }, unexpected: [],
};
const offline = () => new ApiFail(0, "offline", "Rustgres is not answering.");
const ended = () => new ApiFail(410, "import_ended", "This import has ended and cannot go on.");
const pg = (kind: PgFail["kind"]) =>
  new ApiFail(422, "postgres", kind, { kind, message: kind, detail: null, hint: null, sqlstate: null, position: null });

/** The page of a proxy, or an answer that broke off. The status is all there is. */
const wordless = (status: number) => new ApiFail(status, "unknown", "");

/** What happens to a request: it is lost on its way, or its answer is. A number is what a proxy says instead. */
type Fate = "lost" | "unanswered" | number | undefined;

/** Behaves as `pg/import.rs` does. */
class Server {
  parts: string[] = [];
  state: "open" | "undone" | "committed" | "unknown" = "open";
  /** The requests in the order in which they came, such as `part 0`. */
  log: string[] = [];
  fates: Record<string, Fate[]> = {};
  /** How `finish` ends, when not well. */
  failure?: { error: ApiFail; state: "undone" | "unknown" };
  /** Holds a request until its test goes on. */
  held: Record<string, Promise<void> | undefined> = {};
  busy = 0;
  /** Whether it was undone on request, which also makes it unknown. */
  private forgotten = false;
  private stop = () => {};
  /** Work that a cancel interrupts. */
  private readonly stopped = new Promise<void>((done) => (this.stop = done));

  private async take<T>(what: string, work: () => T, signal?: AbortSignal): Promise<T> {
    this.log.push(what);
    expect(++this.busy, "requests at the same time").toBeLessThanOrEqual(what === "undo" ? 2 : 1);
    try {
      const fate = this.fates[what]?.shift();
      await new Promise((done) => setTimeout(done));
      if (fate === "lost") throw offline();
      signal?.throwIfAborted();
      const hungUp = new Promise<never>((_, fail) => signal?.addEventListener("abort", () => fail(new DOMException("", "AbortError"))));
      hungUp.catch(() => {});
      if (this.held[what]) await Promise.race([this.held[what], hungUp, this.stopped]);
      const answer = work();
      if (fate === "unanswered") throw offline();
      if (typeof fate === "number") throw wordless(fate);
      return answer;
    } finally {
      this.busy--;
    }
  }

  part = (number: number, text: string, signal: AbortSignal) =>
    this.take(`part ${number}`, () => {
      if (this.state !== "open") throw ended();
      if (number !== this.parts.length) {
        throw new ApiFail(409, "out_of_order", "", null, { expected: this.parts.length });
      }
      this.parts.push(text);
      return { rows: this.parts.length * 10 };
    }, signal);

  finish = (parts: number) =>
    this.take("finish", () => {
      if (this.forgotten && this.held.finish) throw pg("cancelled");
      if (this.state === "undone") throw ended();
      if (this.state === "unknown") throw pg("connection");
      if (this.state === "open") {
        if (parts !== this.parts.length) throw new ApiFail(409, "out_of_order", "", null, { expected: this.parts.length });
        this.state = this.failure?.state ?? "committed";
        if (this.failure) throw this.failure.error;
      }
      return { ...OUTCOME, read: this.parts.length, inserted: this.parts.length };
    });

  undo = () =>
    this.take("undo", () => {
      if (this.forgotten) throw ended();
      if (this.state === "committed" || this.state === "unknown") throw new ApiFail(409, "already_imported", "");
      this.state = "undone";
      this.forgotten = true;
      this.stop();
    });
}

async function* source(...texts: string[]): AsyncGenerator<Part> {
  let read = 0;
  for (const text of texts) yield { text, read: (read += text.length) };
}

function start(server: Server, from = source("a", "b", "c"), delays = [0, 0, 0]) {
  const told: Now[] = [];
  const transfer = new Transfer(server, from, (now) => told.push(now), delays);
  return { transfer, told, end: transfer.run() };
}
const until = async (condition: () => boolean) => {
  for (let i = 0; !condition(); i++) {
    if (i > 500) throw new Error("It never happened.");
    await new Promise((done) => setTimeout(done));
  }
};
const saved = (end: End) => (end.kind === "saved" ? [end.outcome.inserted, end.late] : end);

test("parts go one after the other, and their number is told at the end", async () => {
  const server = new Server();
  const { end, told } = start(server);
  expect(saved(await end)).toEqual([3, false]);
  expect(server.log).toEqual(["part 0", "part 1", "part 2", "finish"]);
  expect(server.parts).toEqual(["a", "b", "c"]);
  expect(told.at(-1)).toEqual({ saving: true, read: 3, rows: 30, waiting: false, stuck: false });
});

test("a file without rows is finished too", async () => {
  const server = new Server();
  expect(saved(await start(server, source()).end)).toEqual([0, false]);
  expect(server.log).toEqual(["finish"]);
});

afterEach(() => void vi.useRealTimers());

test("a lost request or answer neither loses rows nor sends them twice", async () => {
  // These are many short waits, and a real one can take much longer than it should.
  vi.useFakeTimers();
  for (const fates of [["lost"], ["unanswered"], ["lost", "unanswered"], ["unanswered", "lost"], ["lost", "lost", "unanswered"], [200], [524, 500]] as Fate[][]) {
    for (const which of ["part 0", "part 1", "part 2"]) {
      const server = new Server();
      server.fates = { [which]: [...fates] };
      const { end, told } = start(server);
      await vi.runAllTimersAsync();
      expect(saved(await end), `${which}: ${fates}`).toEqual([3, false]);
      expect(server.parts).toEqual(["a", "b", "c"]);
      expect(told.some((now) => now.waiting)).toBe(true);
      expect(told.at(-1)!.waiting).toBe(false);
    }
  }
});

test("a part out of order that was not repeated is a failure", async () => {
  const server = new Server();
  server.parts = ["from somewhere else"];
  expect(await start(server).end).toMatchObject({ kind: "failed", error: { code: "out_of_order" } });
  await until(() => server.state === "undone");
});

test("it waits for the user after a while", async () => {
  const server = new Server();
  server.fates = { "part 1": ["unanswered", "lost", "lost"] };
  const { transfer, end, told } = start(server, undefined, [0, 0]);
  await until(() => told.at(-1)?.stuck ?? false);
  const count = server.log.length;
  await new Promise((done) => setTimeout(done, 20));
  expect(server.log.length).toBe(count);
  transfer.retry();
  expect(saved(await end)).toEqual([3, false]);
  expect(server.parts).toEqual(["a", "b", "c"]);
});

test("after a login has run out only the user can go on", async () => {
  const server = new Server();
  const { part } = server;
  let refused = false;
  server.part = (number, text, signal) => {
    if (number !== 1 || refused) return part(number, text, signal);
    refused = true;
    return Promise.reject(new ApiFail(401, "login_required", ""));
  };
  const { transfer, end, told } = start(server);
  await until(() => told.at(-1)?.stuck ?? false);
  transfer.retry();
  expect(saved(await end)).toEqual([3, false]);
});

test("a lost answer to finish is asked for again", async () => {
  for (const fates of [["unanswered"], ["lost"], ["lost", "unanswered", "unanswered"], [200], [500], [524], [403], [404, 200]] as Fate[][]) {
    const server = new Server();
    server.fates = { finish: fates };
    expect(saved(await start(server).end)).toEqual([3, false]);
  }
});

test("when the import is gone after a lost answer, nobody knows how it ended", async () => {
  const server = new Server();
  server.fates = { finish: ["unanswered"] };
  const { finish } = server;
  let asked = 0;
  server.finish = (parts) => (++asked === 1 ? finish(parts) : Promise.reject(ended()));
  expect(await start(server).end).toMatchObject({ kind: "unknown" });
});

test("a connection that is lost while writing", async () => {
  const uncertain = new Server();
  uncertain.failure = { error: pg("connection"), state: "unknown" };
  expect(await start(uncertain).end).toMatchObject({ kind: "unknown", error: { pg: { kind: "connection" } } });

  const sure = new Server();
  sure.failure = { error: pg("connection"), state: "undone" };
  expect(await start(sure).end).toMatchObject({ kind: "failed", error: { pg: { kind: "connection" } } });
});

test("what Postgres refuses is a failure, and is not tried again", async () => {
  const server = new Server();
  server.failure = { error: pg("sql"), state: "undone" };
  expect(await start(server).end).toMatchObject({ kind: "failed", error: { message: "sql" } });
  expect(server.log.filter((what) => what === "finish")).toHaveLength(1);
});

test("a file that cannot be read ends it, and undoes what was sent", async () => {
  async function* broken() {
    yield { text: "a", read: 1 };
    throw new Unreadable("Line 2");
  }
  const server = new Server();
  expect(await start(server, broken()).end).toMatchObject({ kind: "failed", error: { message: "Line 2" } });
  await until(() => server.state === "undone");
  expect(server.log).not.toContain("finish");
});

test("cancelling while a part is on its way", async () => {
  const server = new Server();
  server.held["part 1"] = new Promise(() => {});
  const { transfer, end } = start(server);
  await until(() => server.log.includes("part 1"));
  expect(await transfer.cancel()).toEqual({ kind: "cancelled" });
  expect(await end).toEqual({ kind: "cancelled" });
  await until(() => server.state === "undone");
  expect(server.log).toEqual(["part 0", "part 1", "undo"]);
});

test("cancelling while the file is read, and while it waits", async () => {
  let go = () => {};
  const wait = new Promise<void>((done) => (go = done));
  async function* slow() {
    await wait;
    yield { text: "a", read: 1 };
  }
  const reading = new Server();
  const first = start(reading, slow());
  const cancelled = first.transfer.cancel();
  go();
  expect(await cancelled).toEqual({ kind: "cancelled" });
  await until(() => reading.state === "undone");
  expect(reading.log).toEqual(["undo"]);

  const waiting = new Server();
  waiting.fates = { "part 0": ["lost"], undo: ["lost"] };
  const second = start(waiting, undefined, []);
  await until(() => second.told.at(-1)?.stuck ?? false);
  expect(await second.transfer.cancel()).toEqual({ kind: "cancelled" });
});

test("cancelling while Postgres writes", async () => {
  const server = new Server();
  server.held.finish = new Promise(() => {});
  const { transfer } = start(server);
  await until(() => server.log.includes("finish"));
  expect(await transfer.cancel()).toEqual({ kind: "cancelled" });
  expect(server.state).toBe("undone");
});

test("cancelling too late says what was saved", async () => {
  const server = new Server();
  let go = () => {};
  const answer = new Promise<void>((done) => (go = done));
  const { finish } = server;
  let asked = 0;
  server.finish = async (parts) => {
    const outcome = await finish(parts);
    // It was committed, but the first answer is still on its way.
    if (++asked === 1) await answer;
    return outcome;
  };
  const { transfer } = start(server);
  await until(() => server.state === "committed");
  expect(saved(await transfer.cancel())).toEqual([3, true]);
  go();
});

test("cancelling when nobody knows says so", async () => {
  const uncertain = new Server();
  uncertain.held.finish = new Promise((done) => setTimeout(done, 20));
  uncertain.failure = { error: pg("connection"), state: "unknown" };
  const { finish } = uncertain;
  let asked = 0;
  uncertain.finish = (parts) => (++asked === 1 ? finish(parts).catch(() => new Promise<never>(() => {})) : finish(parts));
  const { transfer } = start(uncertain);
  await until(() => uncertain.state === "unknown");
  expect(await transfer.cancel()).toMatchObject({ kind: "unknown" });

  // Rustgres was started again, and has forgotten the import that may have been committed before.
  const gone = new Server();
  let stop = () => {};
  const stopped = new Promise<void>((done) => (stop = done));
  gone.finish = () => stopped.then(() => Promise.reject(offline()));
  gone.undo = () => Promise.reject(ended());
  const second = start(gone);
  await until(() => second.told.at(-1)?.saving ?? false);
  stop();
  expect(await second.transfer.cancel()).toMatchObject({ kind: "unknown" });
});

test("a cancel whose answer is lost is sent again", async () => {
  const server = new Server();
  server.held.finish = new Promise(() => {});
  server.fates = { undo: ["lost", "unanswered"] };
  const { transfer } = start(server);
  await until(() => server.log.includes("finish"));
  expect(await transfer.cancel()).toEqual({ kind: "cancelled" });
  expect(server.log.filter((what) => what === "undo")).toHaveLength(3);
});

test("a part that is refused for good ends it at once", async () => {
  const server = new Server();
  server.fates = { "part 1": [413] };
  expect(await start(server).end).toMatchObject({ kind: "failed", error: { status: 413 } });
  expect(server.log).not.toContain("finish");
});

test("a mistake inside Rustgres while it saves is not taken for a failure", async () => {
  const server = new Server();
  const { finish } = server;
  let asked = 0;
  server.finish = async (parts) => {
    const outcome = await finish(parts);
    if (++asked === 1) throw new ApiFail(500, "internal", "task panicked");
    return outcome;
  };
  expect(saved(await start(server).end)).toEqual([3, false]);
  // Without an answer afterwards, nobody knows.
  const gone = new Server();
  asked = 0;
  gone.finish = () => Promise.reject(++asked === 1 ? new ApiFail(500, "internal", "") : ended());
  expect(await start(gone).end).toMatchObject({ kind: "unknown" });
});

test("cancelling while nobody answers ends, and claims nothing", async () => {
  const server = new Server();
  server.fates = { finish: ["unanswered"], undo: Array(20).fill("lost") };
  const { transfer, told } = start(server, undefined, []);
  await until(() => told.at(-1)?.stuck ?? false);
  expect(server.state).toBe("committed");
  expect(await transfer.cancel()).toMatchObject({ kind: "unknown" });
});

test("an answer that comes while a cancel is not answered counts", async () => {
  const server = new Server();
  let go = () => {};
  const answer = new Promise<void>((done) => (go = done));
  const { finish } = server;
  server.finish = async (parts) => {
    const outcome = await finish(parts);
    await answer;
    return outcome;
  };
  server.fates = { undo: Array(20).fill("lost") };
  const { transfer } = start(server);
  await until(() => server.state === "committed");
  const end = transfer.cancel();
  go();
  expect(saved(await end)).toEqual([3, true]);
});

test("after a login has run out, a cancel waits for the user, but not when they leave", async () => {
  for (const leaving of [false, true]) {
    const server = new Server();
    const { undo } = server;
    let refused = false;
    server.finish = () => new Promise(() => {});
    server.undo = () => (refused ? undo() : ((refused = true), Promise.reject(new ApiFail(401, "login_required", ""))));
    const { transfer, told } = start(server);
    await until(() => told.at(-1)?.saving ?? false);
    const end = transfer.cancel(leaving);
    if (!leaving) {
      await until(() => told.at(-1)?.stuck ?? false);
      transfer.retry();
    }
    expect(await end).toMatchObject({ kind: leaving ? "unknown" : "cancelled" });
  }
});

test("a refusal after a lost answer is about the same import, so nothing was saved", async () => {
  const server = new Server();
  let asked = 0;
  server.finish = () => Promise.reject(++asked === 1 ? offline() : new ApiFail(422, "invalid_rows", "1 row is invalid."));
  expect(await start(server).end).toMatchObject({ kind: "failed", error: { code: "invalid_rows" } });
});

test("when a cancel finds the import gone, the answer that is still on its way counts", async () => {
  const server = new Server();
  let go = () => {};
  const answer = new Promise<void>((done) => (go = done));
  const { finish } = server;
  server.finish = async (parts) => {
    const outcome = await finish(parts);
    await answer;
    return outcome;
  };
  server.undo = () => Promise.reject(ended());
  const { transfer } = start(server);
  await until(() => server.state === "committed");
  const end = transfer.cancel();
  setTimeout(go, 20);
  expect(saved(await end)).toEqual([3, true]);
});

test("a mistake inside Rustgres while it cancels is asked about again", async () => {
  const server = new Server();
  const { undo } = server;
  let asked = 0;
  server.finish = () => new Promise(() => {});
  server.undo = () => (++asked === 1 ? Promise.reject(new ApiFail(500, "internal", "")) : undo());
  const { transfer, told } = start(server);
  await until(() => told.at(-1)?.saving ?? false);
  expect(await transfer.cancel()).toMatchObject({ kind: "cancelled" });
});
