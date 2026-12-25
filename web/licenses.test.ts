import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, test } from "vitest";
import { bundled, list } from "./licenses";

const chunk = (modules: Record<string, number>) => ({
  type: "chunk" as const,
  modules: Object.fromEntries(Object.entries(modules).map(([id, renderedLength]) => [id, { renderedLength }])),
});
const asset = (...originalFileNames: string[]) => ({ type: "asset" as const, originalFileNames });

test("packages are found by their modules, styles and fonts", () => {
  const found = bundled([
    chunk({
      "/web/src/main.ts": 9,
      "/web/index.html": 9,
      "/web/node_modules/svelte/src/index.js": 9,
      "\0/web/node_modules/crelt/index.js?commonjs-module": 9,
      "C:\\web\\node_modules\\@codemirror\\view\\dist\\index.js": 9,
      "/web/node_modules/@codemirror/view/node_modules/style-mod/a.js": 9,
      "/web/node_modules/unused/index.js": 0,
      "/web/node_modules/only-styles/index.css": 0,
    }),
    asset("node_modules/@fontsource-variable/inter/files/a.woff2", "src/App.svelte"),
  ]);
  expect(found).toEqual([
    "@codemirror/view", "@codemirror/view/node_modules/style-mod", "@fontsource-variable/inter", "crelt",
    "only-styles", "svelte",
  ]);
});

test("code that build tools add, and libraries inside a library, count too", () => {
  expect(bundled([chunk({ "\0vite/preload-helper.js": 9, "\0rolldown/runtime.js": 9 })])).toEqual(["rolldown", "vite"]);
  expect(bundled([chunk({ "/web/node_modules/@dagrejs/dagre/dist/dagre.js": 9 })]))
    .toEqual(["@dagrejs/dagre", "@dagrejs/graphlib"]);
  expect(() => bundled([chunk({ "\0other/helper.js": 9 })])).toThrow("other/helper.js");
});

let folder: string;
beforeEach(() => (folder = mkdtempSync(join(tmpdir(), "rustgres-licenses-"))));
afterEach(() => rmSync(folder, { recursive: true }));

function add(name: string, license: string, files: Record<string, string>) {
  mkdirSync(join(folder, name), { recursive: true });
  const all = { ...files, "package.json": JSON.stringify({ name, version: "1.2.3", license }) };
  for (const [file, text] of Object.entries(all)) writeFileSync(join(folder, name, file), text);
}

test("a text is listed once with all it is for", () => {
  add("@a/one", "MIT", { "LICENSE.md": "\uFEFFCopyright A  \r\n\r\nThe text\r\n" });
  add("two", "MIT", { LICENSE: "Copyright A\n\nThe text\n" });
  add("font", "OFL-1.1", { "license.txt": "Copyright F" });
  const thick = "=".repeat(80);
  const thin = "-".repeat(80);
  expect(list(["@a/one", "font", "two"], folder)).toBe(
    `${thick}\n@a/one 1.2.3 (MIT)\ntwo 1.2.3 (MIT)\n${thin}\n\nCopyright A\n\nThe text\n\n` +
      `${thick}\nfont 1.2.3 (OFL-1.1)\n${thin}\n\nCopyright F\n\n`,
  );
});

test("a package without a text, or with another licence, is named", () => {
  add("good", "MIT", { LICENSE: "Copyright A" });
  add("bare", "MIT", { "README.md": "MIT" });
  add("empty", "MIT", { LICENSE: "\n" });
  add("viral", "GPL-3.0-only", { LICENSE: "Copyright B" });
  let message = "";
  try {
    list(["bare", "empty", "good", "viral"], folder);
  } catch (error) {
    message = (error as Error).message;
  }
  expect(message).toContain("bare 1.2.3: contains no licence text");
  expect(message).toContain("empty 1.2.3: contains no licence text");
  expect(message).toContain('viral 1.2.3: its licence is not accepted: "GPL-3.0-only"');
  expect(message).not.toContain("good");
});
