import { errorText } from "../api";
import { app } from "../app.svelte";
import type { Tab } from "../tab.svelte";

/** What the page said last about something that went wrong in a grid, and in which tab that was. */
let last: { tab: Tab; text: string } | undefined;

/** Says why something does not go. */
export function warn(tab: Tab, text: string) {
  last = { tab, text };
  app.notice = text;
}

/** Notes an error that is about to be reported. */
export function noted<T>(tab: Tab, work: Promise<T>): Promise<T> {
  work.catch((e) => (last = { tab, text: errorText(e) }));
  return work;
}

/** Takes the last message away after something went well, or it would look like a message about that. What others said stays. */
export function settle(tab: Tab) {
  if (last?.tab === tab && app.notice === last.text) app.notice = null;
}
