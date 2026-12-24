/** Deeper values are shown as they are, because most of their layout would be indentation. */
const MAX_DEPTH = 500;
const TOKEN = /"[^"\\]*(?:\\.[^"\\]*)*"|[{}[\],:]|[^\s{}[\],:"]+/g;

/**
 * Puts each value of a JSON text on a line of its own, or returns null when it cannot. Only white space
 * changes. Reading and writing the value again would round long numbers and drop repeated names.
 */
export function layOutJson(text: string): string | null {
  try {
    JSON.parse(text);
  } catch {
    return null;
  }
  const out: string[] = [];
  let depth = 0;
  let previous = "";
  const line = () => out.push("\n", "  ".repeat(depth));
  for (const [token] of text.matchAll(TOKEN)) {
    const closes = token === "}" || token === "]";
    if (closes) depth--;
    const opened = previous === "{" || previous === "[";
    if (closes ? !opened : opened || previous === ",") line();
    if (token === "{" || token === "[") depth++;
    if (depth > MAX_DEPTH) return null;
    out.push(token === ":" ? ": " : token);
    previous = token;
  }
  return out.join("");
}
