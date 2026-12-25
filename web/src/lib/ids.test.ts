import { afterEach, expect, test, vi } from "vitest";
import { newId } from "./ids";

afterEach(() => vi.unstubAllGlobals());

test("ids have the form of a random UUID, and every one is new", () => {
  const ids = Array.from({ length: 1000 }, newId);
  for (const id of ids) expect(id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  expect(new Set(ids).size).toBe(ids.length);
});

test("all 122 free bits come from the source of random values", () => {
  const filled = (byte: number) => vi.stubGlobal("crypto", { getRandomValues: (bytes: Uint8Array) => bytes.fill(byte) });
  filled(0);
  expect(newId()).toBe("00000000-0000-4000-8000-000000000000");
  filled(0xff);
  expect(newId()).toBe("ffffffff-ffff-4fff-bfff-ffffffffffff");
});

test("nothing uses the function that is missing without HTTPS", () => {
  const files = import.meta.glob<string>("../**/*.{ts,svelte}", { query: "?raw", import: "default", eager: true });
  const using = Object.keys(files).filter((name) => /randomUUID\(/.test(files[name]!));
  expect(Object.keys(files)).toContain("./export.ts");
  expect(using).toEqual([]);
});
