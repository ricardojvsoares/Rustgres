import { app } from "../app.svelte";
import type { Tab } from "../tab.svelte";

/** What went wrong in grids: in which tab, and after how many others. */
const errors = new WeakMap<Error, { tab: Tab; number: number }>();
let count = 0;

/** Notes an error that is about to be reported. */
export function noted<T>(tab: Tab, work: Promise<T>): Promise<T> {
  work.catch((e) => {
    if (e instanceof Error && !errors.has(e)) errors.set(e, { tab, number: ++count });
  });
  return work;
}

/** Says why something does not go. */
export function warn(tab: Tab, text: string) {
  const error = new Error(text);
  errors.set(error, { tab, number: ++count });
  app.say(text, error);
}

/** How many errors there have been. An action remembers it when it is asked for. */
export const soFar = () => count;

/**
 * Takes the message of an error away after something went well, or it would look like a message about that. Only when
 * that was asked for after the error, in the same tab. Nobody may have seen a later one yet. What was said about
 * anything else stays, also in the same words.
 */
export function settle(tab: Tab, asked: number) {
  const isOld = (cause?: Error) => {
    const error = cause && errors.get(cause);
    return error?.tab === tab && error.number <= asked;
  };
  if (app.notice !== null && app.causes.every(isOld)) app.notice = null;
}
