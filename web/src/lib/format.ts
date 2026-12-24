import { load } from "./load";
import type { Preferences } from "./options";

/** Lays SQL out. Fails, with the place in the message, when the text cannot be read. */
export async function formatSql(text: string, { tabSize, keywordCase }: Pick<Preferences, "tabSize" | "keywordCase">) {
  // Only needed when somebody formats, so it is not part of the first load.
  const { formatDialect, postgresql } = await load(async () => {
    // Named here, so that the build leaves the other dialects out.
    const { formatDialect, postgresql } = await import("sql-formatter");
    return { formatDialect, postgresql };
  });
  let formatted: string;
  try {
    formatted = formatDialect(text, { dialect: postgresql, tabWidth: tabSize, keywordCase, linesBetweenQueries: 1 });
  } catch (e) {
    const place = /line (\d+) column (\d+)/i.exec(String(e));
    throw new Error(`This SQL could not be formatted${place ? `, because of line ${place[1]}, column ${place[2]}` : ""}. Nothing was changed.`);
  }
  if (bare(formatted) !== bare(text)) throw new Error("Formatting would have changed more than the layout. Nothing was changed.");
  return formatted;
}

/** The text without its layout. */
const bare = (text: string) => text.replace(/\s+/g, "").toLowerCase();
