/**
 * What is about to go away: a connection with its tabs, or all of them. Nothing new is applied or
 * imported there meanwhile, because it could be saved without anyone being told.
 */
class Leaving {
  /** Of each connection that is being deleted, its id. A logout has none, because it takes all of them. */
  private going = $state.raw<readonly { connectionId?: string }[]>([]);

  /** Why nothing can be `done` on this connection now, if that is so. */
  why(connectionId: string, done: "applied" | "imported"): string | undefined {
    const one = this.going.find((other) => (other.connectionId ?? connectionId) === connectionId);
    if (!one) return undefined;
    return `Nothing can be ${done} now, because ${one.connectionId ? "this connection is being deleted" : "you are being logged out"}.`;
  }

  /** Does the work that makes it go away. If that fails, all of it can be used again. */
  async during<T>(work: () => Promise<T>, connectionId?: string): Promise<T> {
    const one = { connectionId };
    this.going = [...this.going, one];
    try {
      return await work();
    } finally {
      this.going = this.going.filter((other) => other !== one);
    }
  }
}

export const leaving = new Leaving();
