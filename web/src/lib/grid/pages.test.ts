import { expect, test, vi } from "vitest";
import type { Cell } from "../api";
import { PAGE, PageCache } from "./pages";

const page = (offset: number): Cell[][] => Array.from({ length: PAGE }, (_, i) => [String(offset + i)]);
const settle = () => new Promise((resolve) => setTimeout(resolve));

test("loads the pages in view once", async () => {
  const load = vi.fn(async (offset: number) => page(offset));
  const cache = new PageCache(load);
  cache.ensure(490, 510);
  cache.ensure(491, 511);
  expect(cache.row(490)).toBeUndefined();
  await settle();
  expect(load.mock.calls.map(([offset]) => offset)).toEqual([0, 500]);
  expect(cache.row(490)).toEqual(["490"]);
  expect(cache.row(510)).toEqual(["510"]);
  cache.ensure(490, 510);
  await settle();
  expect(load).toHaveBeenCalledTimes(2);
});

test("keeps at most 40 pages and drops the least recently used", async () => {
  const cache = new PageCache(async (offset) => page(offset));
  for (let i = 0; i < 40; i++) {
    cache.ensure(i * PAGE, i * PAGE);
    await settle();
  }
  cache.ensure(0, 0);
  cache.ensure(40 * PAGE, 40 * PAGE);
  await settle();
  expect(cache.size).toBe(40);
  expect(cache.row(0)).toBeDefined();
  expect(cache.row(PAGE)).toBeUndefined();
  expect(cache.row(40 * PAGE)).toBeDefined();
});

test("loading a range keeps the pages of it that are there already", async () => {
  const cache = new PageCache(async (offset) => page(offset), 3);
  for (const at of [0, 5, 6]) await cache.fetch(at * PAGE, at * PAGE);
  // Page 0 is the oldest one now, so loading page 1 must not push it out.
  await cache.fetch(0, 2 * PAGE - 1);
  expect(cache.row(0)).toBeDefined();
  expect(cache.row(PAGE)).toBeDefined();
});

test("a range that is not wanted any more asks for no further page", async () => {
  const stop = new AbortController();
  const load = vi.fn(async (offset: number) => page(offset));
  const cache = new PageCache(load);
  const fetched = cache.fetch(0, 3 * PAGE, stop.signal);
  stop.abort(new Error("Stopped."));
  await expect(fetched).rejects.toThrow("Stopped.");
  expect(load).toHaveBeenCalledTimes(1);
  // What was on its way is kept.
  expect(cache.row(0)).toBeDefined();
});

test("skips pages that were scrolled past", async () => {
  const waiting: (() => void)[] = [];
  const load = vi.fn((offset: number) => new Promise<Cell[][]>((done) => waiting.push(() => done(page(offset)))));
  const cache = new PageCache(load);
  for (let i = 0; i < 100; i++) cache.ensure(i * PAGE, i * PAGE);
  while (waiting.length) {
    waiting.shift()!();
    await settle();
  }
  expect(load.mock.calls.length).toBeLessThanOrEqual(3);
  expect(cache.row(99 * PAGE)).toBeDefined();
});

test("a failed page can be asked for again", async () => {
  const load = vi.fn(async (offset: number) => page(offset)).mockRejectedValueOnce(new Error("no"));
  const failed = vi.fn();
  const cache = new PageCache(load);
  cache.onError = failed;
  cache.ensure(0, 0);
  await settle();
  expect(failed).toHaveBeenCalledOnce();
  expect(cache.row(0)).toBeUndefined();
  cache.ensure(0, 0);
  await settle();
  expect(cache.row(0)).toEqual(["0"]);
});

test("clear ignores replies that arrive late", async () => {
  let reply = (_: Cell[][]) => {};
  const cache = new PageCache(() => new Promise((done) => (reply = done)));
  cache.ensure(0, 0);
  cache.clear();
  reply(page(0));
  await settle();
  expect(cache.row(0)).toBeUndefined();
  expect(cache.size).toBe(0);
});

test("nothing more is asked for once the cache was cleared", async () => {
  const asked: number[] = [];
  let answer!: () => void;
  const cache = new PageCache((offset) => {
    asked.push(offset);
    return new Promise((done) => (answer = () => done([])));
  });
  cache.onError = () => expect.unreachable();
  const work = cache.fetch(0, 3 * PAGE);
  cache.clear();
  answer();
  await work;
  expect(asked).toEqual([0]);
});
