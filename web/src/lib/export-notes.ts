import type { Column } from "./api";
import type { Format } from "./export";
import type { Result, Selected } from "./result.svelte";

/** The formats in the order of the panel: their names, and what to know before choosing one. */
export const FORMATS: { value: Format; name: string; about: string }[] = [
  { value: "csv", name: "CSV", about: "Values with commas between them, for spreadsheets and databases." },
  { value: "tsv", name: "TSV", about: "Values with tabs between them. Some programs do not know the quotes in it." },
  { value: "json", name: "JSON", about: "One list with an object for each row. Some programs round long numbers when they read it." },
  { value: "jsonl", name: "JSONL", about: "One object on each line. Some programs round long numbers when they read it." },
  { value: "markdown", name: "Markdown", about: "A table for a chat or a document. It cannot be imported." },
  {
    value: "insert", name: "INSERT",
    about: "A script with its own transaction, so do not run it inside another one. Run it with psql -f, or in Rustgres if it is smaller than 16 MB.",
  },
  {
    value: "copy", name: "COPY",
    about: "A script with its own transaction, so do not run it inside another one. Run it with psql -f. Rustgres cannot run it.",
  },
];

export const isScript = (format: Format) => format === "insert" || format === "copy";
export const canHoldFormulas = (format: Format) => format === "csv" || format === "tsv";

/** What a file with all rows has not, or has not as it stands on the screen. `staged` counts changes that are not applied. */
export function notes(format: Format, result: Result, staged: number): string[] {
  const { columns, limit, limited, total } = result;
  const found: string[] = [];
  if (limited) found.push(`The file has only the first ${limit!.toLocaleString("en")} rows, because of the row limit in Settings.`);
  else if (limit !== undefined && total === undefined) {
    found.push(`The file has at most ${limit.toLocaleString("en")} rows, because of the row limit in Settings.`);
  }
  if (staged) {
    const changes = staged === 1 ? "1 change that you have not applied is" : `${staged.toLocaleString("en")} changes that you have not applied are`;
    found.push(`${changes} not in the file.`);
  }
  return [...found, ...columnNotes(format, columns)];
}

/** The same for a file with the selection. `changed` are its rows with changes that are not applied, as far as they are here. */
export function selectionNotes(format: Format, result: Result, part: Selected, changed: { rows: number; sure: boolean }): string[] {
  const { rows, sure } = changed;
  const found: string[] = [];
  if (rows || !sure) {
    const which = !sure ? "Selected rows can have" : rows === 1 ? "1 selected row has" : `${rows.toLocaleString("en")} selected rows have`;
    found.push(`${which} changes that you have not applied. The file has what is in the database.`);
  }
  if (part.added) {
    const [are, they] = part.added === 1 ? ["row is", "it is"] : ["rows are", "they are"];
    found.push(`${part.added.toLocaleString("en")} new ${are} left out, because ${they} not in the database yet.`);
  }
  const others = result.columns.filter((_, column) => !part.columns.includes(column));
  if (isScript(format) && others.some(({ fill }) => fill !== "generated")) {
    found.push("The script names only the selected columns. The others get their defaults, and the script fails where one of them needs a value.");
  }
  return [...found, ...columnNotes(format, chosen(result, part))];
}

const chosen = ({ columns }: Result, part?: Selected) => (part ? part.columns.map((column) => columns[column]!) : columns);

function columnNotes(format: Format, columns: Column[]): string[] {
  const found: string[] = [];
  if (format === "json" || format === "jsonl") {
    const json = columns.filter(({ typeName }) => typeName === "json" || typeName === "jsonb");
    if (json.length) found.push(`When the file is imported, a JSON null in ${list(json)} becomes NULL.`);
  }
  if (isScript(format)) {
    const generated = columns.filter(({ fill }) => fill === "generated");
    const counted = columns.filter(({ fill }) => fill === "identity" || fill === "sequence");
    if (generated.length) {
      const [are, them] = generated.length === 1 ? ["is", "it"] : ["are", "them"];
      found.push(`${list(generated)} ${are} left out, because Postgres generates ${them}.`);
    }
    if (counted.length) {
      const sequences = counted.length === 1 ? "sequence" : "sequences";
      const are = counted.length === 1 ? "is" : "are";
      found.push(`The ${sequences} of ${list(counted)} ${are} not moved, so a new row could get a number that is taken.`);
    }
  }
  return found;
}

/** The types whose values can be cast to one that every Postgres reads the same. */
const CASTABLE = /^(money|reg(class|type|proc|procedure|oper|operator|collation|config|dictionary))(\[\])?$/;

/**
 * Why the server would refuse a script of this result, and what to do. It decides by itself, and this
 * only says it earlier. See `fit_a_script` in `pg/event.rs`.
 */
export function refusal(format: Format, result: Result, part?: Selected): string | null {
  const { styles } = result;
  const columns = chosen(result, part);
  if (!columns.length && !["csv", "json", "jsonl"].includes(format)) {
    return "A result without columns can be exported only as CSV, JSON or JSONL.";
  }
  if (!isScript(format)) return null;
  if (columns.every(({ fill }) => fill === "generated")) {
    return "Postgres generates all of these columns, so a script would have nothing to write.";
  }
  if (styles?.date || styles?.interval) {
    const change = [styles.date && "SET DateStyle = 'ISO';", styles.interval && "SET IntervalStyle = 'postgres';"].filter(Boolean);
    return `Another Postgres could misread the dates or intervals of this result. Run ${change.join(" ")} in a query tab, and read the rows there.`;
  }
  const column = columns.find(({ depends, fill }) => depends && fill !== "generated");
  if (!column) return null;
  const { typeName, depends } = column;
  if (depends === "floats") {
    return `Postgres has rounded the numbers of ${list([column])}. Run SET extra_float_digits = 1; in a query tab, stay in that tab, and read the rows there.`;
  }
  const holds = `Another Postgres could misread ${list([column])}, because it has ${depends === "money" ? "money" : "names of objects"}.`;
  const array = typeName.endsWith("[]") ? "[]" : "";
  if (!CASTABLE.test(typeName)) return `${holds} Use a query that selects its parts one by one and casts them, or leave the column out.`;
  if (depends === "names") return `${holds} Use a query that casts it to ::oid${array}, which means the same only in the same database.`;
  return `${holds} Use a query that casts it to ::numeric${array}, and give the target column the type numeric${array} too.`;
}

function list(columns: Column[]): string {
  const names = columns.map(({ name }) => `“${name}”`);
  // Beyond four, the rest is only counted.
  const shown = names.length > 4 ? [...names.slice(0, 3), `${names.length - 3} others`] : names;
  return shown.length === 1 ? shown[0]! : `${shown.slice(0, -1).join(", ")} and ${shown.at(-1)}`;
}
