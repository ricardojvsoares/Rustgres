/** The types that a new column can have, in the words of the server. */
export const KINDS = ["boolean", "bigint", "numeric", "date", "timestamp", "timestamptz", "uuid", "jsonb", "text"] as const;
export type Kind = (typeof KINDS)[number];

/** What the user decided about a column of the file. The rest is as the file suggests it. */
export interface Draft {
  name?: string;
  kind?: Kind;
  out?: boolean;
}

/** A column of the file, and the new column that it would fill. */
export interface Drafted {
  from: string;
  to: string;
  kind: Kind;
  /** Whether the user left it out. */
  out: boolean;
}

export function drafted(suggested: { name: string; kind: Kind }[], drafts: ReadonlyMap<string, Draft>): Drafted[] {
  return suggested.map(({ name: from, kind }) => {
    const draft = drafts.get(from);
    return { from, to: draft?.name ?? from, kind: draft?.kind ?? kind, out: !!draft?.out };
  });
}

/** Postgres cuts longer names. */
const MOST_BYTES = 63;

/** The name of a table for the rows of this file: its name without the ending, with nothing that needs quotes besides a digit in front. */
export function nameFrom(file: string): string {
  const name = file.normalize("NFC").replace(/(?<=.)\.[^.]*$/, "").toLowerCase().replace(/[^\p{L}0-9_]/gu, "_");
  const bytes = new Uint8Array(MOST_BYTES);
  const { read } = new TextEncoder().encodeInto(name, bytes);
  return name.slice(0, read);
}
