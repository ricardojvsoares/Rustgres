// Writes licenses.txt when the interface is built: the licences of the server's libraries, which
// server/tests/licenses.rs has collected, and those of every package that is in the bundle.
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import type { Plugin } from "vite";

/** The licences that a package may have. */
const ACCEPTED = ["MIT", "OFL-1.1"];

/** Packages that contain another one, already built in. */
const INSIDE: Record<string, string[]> = { "@dagrejs/dagre": ["@dagrejs/graphlib"] };

/** Tools that add code of their own, as modules without a file. */
const TOOLS = ["vite", "rolldown"];

const INTRODUCTION = `Rustgres contains the work of others, under the licences below. Its own licence is at
https://github.com/ricardojvsoares/Rustgres/blob/main/LICENSE

`;

type Output =
  | { type: "chunk"; modules: Record<string, { renderedLength: number }> }
  | { type: "asset"; originalFileNames: string[] };

/** The folders in node_modules of all packages that ended up in the output. */
export function bundled(output: Output[]): string[] {
  const files = output.flatMap((file) =>
    file.type === "asset"
      ? file.originalFileNames
      : // Styles never have a length here. Other modules without one were left out.
        Object.entries(file.modules)
          .filter(([id, { renderedLength }]) => renderedLength > 0 || /\.css($|\?)/.test(id))
          .map(([id]) => id),
  );
  const packages = files.flatMap((file) => {
    const path = file.replaceAll("\\", "/");
    const name = /(?:^|\/)node_modules\/((?:.*\/node_modules\/)?(?:@[^/]+\/)?[^/?]+)/.exec(path)?.[1];
    if (name) return [name, ...(INSIDE[name] ?? [])];
    if (!path.startsWith("\0")) return [];
    const tool = TOOLS.find((tool) => path.startsWith(`\0${tool}/`));
    if (!tool) throw new Error(`Where does ${path.slice(1)} come from? licenses.ts has to know.`);
    return [tool];
  });
  return [...new Set(packages)].sort();
}

/** The same text for every way to end lines. */
const tidy = (text: string) => text.replace(/^\uFEFF/, "").replace(/[^\S\n]+$/gm, "").replace(/^\n+|\n+$/g, "");

/** The texts of these packages, each once with the names of all that it is for. */
export function list(packages: string[], modules: string): string {
  const texts = new Map<string, Set<string>>();
  const wrong: string[] = [];
  for (const path of packages) {
    const folder = join(modules, path);
    const { name, version, license } = JSON.parse(readFileSync(join(folder, "package.json"), "utf8"));
    if (!ACCEPTED.includes(license)) {
      wrong.push(`${name} ${version}: its licence is not accepted: ${JSON.stringify(license)}`);
      continue;
    }
    const found = readdirSync(folder)
      .filter((file) => /^(licen[sc]e|copying|copyright|notice)/i.test(file))
      .map((file) => tidy(readFileSync(join(folder, file), "utf8")))
      // Vite goes on with the licences of what it contains itself, and none of that is here.
      .map((text) => (name === "vite" ? text.split("\n\n# Licenses of bundled dependencies")[0]! : text))
      .filter(Boolean);
    if (!found.length) wrong.push(`${name} ${version}: contains no licence text`);
    for (const text of found) {
      texts.set(text, (texts.get(text) ?? new Set()).add(`${name} ${version} (${license})`));
    }
  }
  if (wrong.length) throw new Error(`Licences of bundled packages:\n${wrong.join("\n")}`);
  return [...texts]
    .map(([text, names]) => `${"=".repeat(80)}\n${[...names].join("\n")}\n${"-".repeat(80)}\n\n${text}\n\n`)
    .join("");
}

export const licenses = (): Plugin => ({
  name: "licenses",
  generateBundle(_, bundle) {
    const folder = import.meta.dirname;
    const server = readFileSync(join(folder, "licenses-server.txt"), "utf8").replaceAll("\r\n", "\n");
    const web = list(bundled(Object.values(bundle)), join(folder, "node_modules"));
    this.emitFile({ type: "asset", fileName: "licenses.txt", source: INTRODUCTION + server + web });
  },
});
