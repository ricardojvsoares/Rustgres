import { ApiFail } from "../api";
import type { CatalogObject } from "../catalog.svelte";
import type { Part } from "./decode";

export interface Problem {
  row: number;
  line: number;
  /** Absent when the row as a whole is wrong. */
  column: string | null;
  message: string;
}

export interface Problems {
  rows: number;
  /** The first 1,000. */
  first: Problem[];
}

export interface Outcome {
  read: number;
  inserted: number;
  updated: number;
  kept: number;
  deleted: number;
  invalid: Problems;
  unexpected: { name: string; rows: number }[];
  /** The table, when the import made it. */
  created?: CatalogObject;
}

/** The requests of one import. */
export interface Calls {
  part(number: number, text: string, signal: AbortSignal): Promise<{ rows: number }>;
  finish(parts: number): Promise<Outcome>;
  undo(): Promise<void>;
}

/** How far it is. */
export interface Now {
  /** Whether everything was sent, and Postgres checks and writes. */
  saving: boolean;
  /** Bytes of the file. */
  read: number;
  rows: number;
  /** Whether the last request got no answer. */
  waiting: boolean;
  /** Whether it waits until the user wants to try again. */
  stuck: boolean;
}

export type End =
  /** `late` when the user cancelled after the rows were saved. */
  | { kind: "saved"; outcome: Outcome; late: boolean }
  | { kind: "cancelled" }
  /** Nothing was written. */
  | { kind: "failed"; error: unknown }
  /** The rows may be in the table or not. */
  | { kind: "unknown"; error: unknown };

/** After a request without an answer, in milliseconds. */
const DELAYS = [500, 1000, 2000, 4000, 8000];

const has = (e: unknown, code: string): e is ApiFail => e instanceof ApiFail && e.code === code;
const isLoggedOut = (e: unknown) => has(e, "login_required");
/** Whether the request may have arrived or not. A proxy that refuses it for good, such as a part that is too large, does not. */
const isLost = (e: unknown) =>
  has(e, "offline") || (has(e, "unknown") && (e.status < 400 || e.status >= 500 || [408, 425, 429].includes(e.status)));
/**
 * Whether the rows may be saved in spite of this answer. Only what Rustgres itself says can rule that out,
 * and not when it speaks of a mistake of its own.
 */
const isOpen = (e: unknown) => has(e, "offline") || has(e, "unknown") || (e instanceof ApiFail && e.status >= 500);
const lostPostgres = (e: unknown) => e instanceof ApiFail && e.pg?.kind === "connection";

/**
 * Sends a file and has it written, once.
 *
 * Every request here can be repeated: the server knows the number of the part that comes next, and
 * gives the same answer each time it is asked how the import ended.
 */
export class Transfer {
  private readonly stopped = new AbortController();
  private now: Now = { saving: false, read: 0, rows: 0, waiting: false, stuck: false };
  private wake = () => {};
  /** Whether nobody is there any more who could try again. */
  private leaving = false;
  private end?: Promise<End>;
  /** Settles once the server was told that nothing more comes, or could not be told. */
  forgotten: Promise<void> = Promise.resolve();

  constructor(
    private readonly calls: Calls,
    private readonly source: AsyncIterable<Part>,
    private readonly tell: (now: Now) => void,
    private readonly delays = DELAYS,
  ) {}

  /** Whether it is too late to undo everything for sure. */
  get saving() {
    return this.now.saving;
  }

  run(): Promise<End> {
    return (this.end ??= this.work());
  }

  /** Stops it, and says how it ended. When the user is `leaving`, nothing waits for them. */
  cancel(leaving = false): Promise<End> {
    this.leaving ||= leaving;
    this.stopped.abort();
    this.wake();
    return this.run();
  }

  /** Tries again now. */
  retry() {
    this.wake();
  }

  private async work(): Promise<End> {
    let number = 0;
    try {
      for await (const { text, read } of this.source) {
        if (this.stopped.signal.aborted) break;
        const rows = await this.send(number++, text);
        this.set({ read, rows: rows ?? this.now.rows });
      }
      this.stopped.signal.throwIfAborted();
    } catch (error) {
      // Without `finish` nothing is ever written, so there is no need to wait for the server.
      this.forgotten = this.forget();
      return this.stopped.signal.aborted ? { kind: "cancelled" } : { kind: "failed", error };
    }
    this.set({ saving: true });
    const finished = this.finish(number);
    const stopped = new Promise<void>((done) => this.stopped.signal.addEventListener("abort", () => done()));
    const end = await Promise.race([finished, stopped]);
    return end ?? this.withdraw(number, finished);
  }

  private set(change: Partial<Now>) {
    this.now = { ...this.now, waiting: false, stuck: false, ...change };
    this.tell(this.now);
  }

  /** Returns how many rows were read, unless the answer was lost. */
  private async send(number: number, text: string): Promise<number | undefined> {
    for (let attempt = 0; ; attempt++) {
      try {
        return (await this.calls.part(number, text, this.stopped.signal)).rows;
      } catch (e) {
        const { expected } = ((e as ApiFail).body ?? {}) as { expected?: number };
        // Only the answer was lost. Sending the part once more was refused, and it is there once.
        if (attempt && has(e, "out_of_order") && expected === number + 1) return undefined;
        await this.pause(e, attempt, isLost(e), this.stopped.signal);
      }
    }
  }

  /**
   * Waits before a request is repeated. Fails when that cannot help, or the user cancels. Without a
   * `stopped` it was cancelled already, and does not wait for the user to try again, unless a login does.
   */
  private async pause(e: unknown, attempt: number, helps: boolean, stopped?: AbortSignal) {
    stopped?.throwIfAborted();
    const loggedOut = isLoggedOut(e);
    if (!helps && !loggedOut) throw e;
    const delay = loggedOut ? undefined : this.delays[attempt];
    if (delay === undefined && !stopped && (this.leaving || !loggedOut)) throw e;
    this.set({ waiting: true, stuck: delay === undefined });
    await new Promise<void>((done) => {
      this.wake = done;
      if (delay !== undefined) setTimeout(done, delay);
    });
    stopped?.throwIfAborted();
    this.set({ waiting: true });
  }

  private async finish(parts: number, late = false): Promise<End> {
    let answerLost = false;
    let failure: unknown;
    for (let attempt = 0; ; attempt++) {
      try {
        const outcome = await this.calls.finish(parts);
        return { kind: "saved", outcome, late };
      } catch (error) {
        // An import that is gone could have been saved before.
        if (has(error, "import_ended")) return { kind: answerLost ? "unknown" : "failed", error: failure ?? error };
        if (lostPostgres(error)) {
          // The server repeats this only when it cannot tell either.
          if (failure) return { kind: "unknown", error };
          failure = error;
          answerLost = false;
          continue;
        }
        answerLost ||= isOpen(error);
        try {
          // Once the user has cancelled, only the answer is of interest.
          await this.pause(error, attempt, isOpen(error), late ? undefined : this.stopped.signal);
        } catch {
          if (!this.stopped.signal.aborted) this.forgotten = this.forget();
          // These words of Rustgres are about this very request, so an earlier one did not arrive.
          const sure = !isOpen(error) && !isLoggedOut(error);
          return { kind: sure || !answerLost ? "failed" : "unknown", error };
        }
      }
    }
  }

  /** Undoes the import while Postgres may be writing it. */
  private async withdraw(parts: number, finished: Promise<End>): Promise<End> {
    try {
      await this.undo();
      return { kind: "cancelled" };
    } catch (error) {
      if (has(error, "already_imported")) return this.finish(parts, true);
      // It is gone, perhaps because of this request, when an earlier answer to it was lost. Or nobody
      // answers, and then what is known already has to do.
      const now = new Promise<void>((done) => setTimeout(done));
      const end = await (has(error, "import_ended") ? finished : Promise.race([finished, now]));
      if (end?.kind === "failed" || end?.kind === "cancelled") return { kind: "cancelled" };
      if (end?.kind === "saved") return { ...end, late: true };
      return end?.kind === "unknown" ? end : { kind: "unknown", error };
    }
  }

  private async undo() {
    for (let attempt = 0; ; attempt++) {
      try {
        return await this.calls.undo();
      } catch (e) {
        await this.pause(e, attempt, isOpen(e));
      }
    }
  }

  /** Lets the server give up its connection now. Otherwise it does so after 10 minutes. */
  private async forget() {
    for (const delay of [...this.delays, 0]) {
      try {
        return await this.calls.undo();
      } catch (e) {
        if (!isLost(e)) return;
        await new Promise((done) => setTimeout(done, delay));
      }
    }
  }
}
