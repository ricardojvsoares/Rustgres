import { expect, test } from "vitest";
import { load } from "./load";

test("a part that arrives is handed on", async () => {
  expect(await load(async () => 42)).toBe(42);
});

test("a failed download is told in plain words, and the next try asks again", async () => {
  let tries = 0;
  const part = async () => {
    if (++tries === 1) throw new TypeError("Failed to fetch dynamically imported module: http://localhost/x.js");
    return "here";
  };
  await expect(load(part)).rejects.toThrow(/^This part of Rustgres could not be loaded\..*try again.*reload the page\.$/);
  expect(await load(part)).toBe("here");
});
