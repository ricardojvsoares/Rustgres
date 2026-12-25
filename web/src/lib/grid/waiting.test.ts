import { expect, test } from "vitest";
import type { GridTools } from "../result.svelte";
import { Waiting } from "./waiting";

/** A grid that writes down what it is asked. */
function grid() {
  const done: unknown[] = [];
  const tools = {
    goTo: (row: number) => done.push(["goTo", row]),
    copy: () => done.push(["copy"]),
    goToEnd: () => Promise.reject(new Error("lost")),
  };
  return { done, tools: tools as unknown as GridTools };
}

test("what was asked is done once, in order", () => {
  const waiting = new Waiting();
  const { done, tools } = grid();
  waiting.tools.goTo(100);
  waiting.tools.copy();
  waiting.pass(tools);
  waiting.pass(tools);
  expect(done).toEqual([["goTo", 100], ["copy"]]);
});

test("who asked hears how it ended", async () => {
  const waiting = new Waiting();
  const end = waiting.tools.goToEnd();
  waiting.pass(grid().tools);
  await expect(end).rejects.toThrow("lost");
});

test("what is forgotten is not done", () => {
  const waiting = new Waiting();
  const { done, tools } = grid();
  waiting.tools.copy();
  waiting.forget();
  waiting.pass(tools);
  expect(done).toEqual([]);
});
