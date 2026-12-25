/** Those that files with tables really use. Browsers read them all. */
export const ENCODINGS = {
  "utf-8": "UTF-8",
  "utf-16le": "UTF-16 LE",
  "utf-16be": "UTF-16 BE",
  "windows-1252": "Windows-1252, Western European",
  "windows-1250": "Windows-1250, Central European",
  "windows-1251": "Windows-1251, Cyrillic",
  shift_jis: "Shift JIS, Japanese",
  gb18030: "GB 18030, Chinese",
  "euc-kr": "EUC-KR, Korean",
} as const;
export type Encoding = keyof typeof ENCODINGS;

export type FileType = "csv" | "json" | "jsonl";

/** The most bytes in one part, as UTF-8. The server takes 8 MB, but smaller ones show progress sooner. */
export const PART = 4 * 1024 * 1024;
/** How much of a file is looked at to guess its encoding. */
const LOOK = 1024;
/** How many bytes the byte order mark of UTF-8 has. */
const MARK = 3;
/** Below this, no byte is ever a part of a longer character in the encodings above, apart from UTF-16. */
const ALWAYS_ALONE = 0x30;

/** Why a file cannot be read any further. */
export class Unreadable extends Error {
  constructor(
    message: string,
    /** An encoding that may fit. */
    readonly suggestion?: Encoding,
  ) {
    super(message);
  }
}

/** The encoding that a byte order mark names. */
export function markedEncoding([a, b, c]: Uint8Array): Encoding | undefined {
  if (a === 0xef && b === 0xbb && c === 0xbf) return "utf-8";
  if (a === 0xff && b === 0xfe) return "utf-16le";
  if (a === 0xfe && b === 0xff) return "utf-16be";
}

/** Goes by a byte order mark, or else by the zero bytes that UTF-16 has beside each simple character. */
export function guessEncoding(bytes: Uint8Array): Encoding {
  const marked = markedEncoding(bytes);
  if (marked) return marked;
  const zeros = [0, 0];
  const looked = bytes.subarray(0, LOOK);
  looked.forEach((byte, i) => byte === 0 && zeros[i % 2]!++);
  const [even, odd] = zeros as [number, number];
  const many = looked.length / 8;
  if (odd > many && !even) return "utf-16le";
  if (even > many && !odd) return "utf-16be";
  return "utf-8";
}

export function guessFormat(name: string, text: string): FileType {
  const [, ending = ""] = /\.(\w+)$/.exec(name.toLowerCase()) ?? [];
  if (ending === "json") return "json";
  if (ending === "jsonl" || ending === "ndjson") return "jsonl";
  if (["csv", "tsv", "tab", "txt"].includes(ending)) return "csv";
  const [first] = text.trimStart();
  return first === "[" ? "json" : first === "{" ? "jsonl" : "csv";
}

export interface Part {
  text: string;
  /** How many bytes of the file were read so far, those of this part included. */
  read: number;
}

/** Reads a file piece by piece. No part ends inside a character, and none has more than `size` bytes as UTF-8. */
export async function* parts(file: Blob, encoding: Encoding, size = PART): AsyncGenerator<Part> {
  // One byte can become three. In UTF-8 nothing grows, but up to three bytes wait for the rest of their character.
  const slice = Math.max(1, encoding === "utf-8" ? size - 3 : Math.floor(size / 3));
  const decoder = new TextDecoder(encoding, { fatal: true });
  const lines = new Lines();
  // The decoder takes away only the mark of its own encoding. The one of UTF-8 can be wrong, and is no text then either.
  const first = encoding === "utf-8" ? undefined : markedEncoding(await load(file, 0, MARK));
  /** Where a character is sure to start. */
  let safe = first === "utf-8" ? MARK : 0;
  for (let at = safe; at < file.size; at += slice) {
    const end = Math.min(at + slice, file.size);
    const bytes = await load(file, at, end);
    let text;
    try {
      text = decoder.decode(bytes, { stream: end < file.size });
    } catch {
      throw await wrong(file, encoding, safe, end, lines);
    }
    lines.add(text);
    if (encoding.startsWith("utf-16")) safe = await wholeUnits(file, encoding, end);
    else {
      const alone = bytes.findLastIndex((byte) => byte < ALWAYS_ALONE);
      if (alone >= 0) safe = at + alone + 1;
    }
    if (text) yield { text, read: end };
  }
}

/** The beginning of a file, and whether that is all of it. */
export async function start(file: Blob, encoding: Encoding, size: number): Promise<Part & { last: boolean }> {
  for await (const { text, read } of parts(file, encoding, size)) return { text, read, last: read === file.size };
  return { text: "", read: file.size, last: true };
}

async function load(file: Blob, from: number, to: number): Promise<Uint8Array<ArrayBuffer>> {
  try {
    return new Uint8Array(await file.slice(from, to).arrayBuffer());
  } catch {
    // Browsers refuse a file that is not as it was when it was chosen.
    throw new Unreadable("The file can no longer be read. It may have been changed, moved or deleted. Choose it again.");
  }
}

/** The last place up to `end` where a character of UTF-16 starts. Half of a pair belongs to what follows. */
async function wholeUnits(file: Blob, encoding: Encoding, end: number): Promise<number> {
  const even = end - (end % 2);
  if (even < 2) return 0;
  const unit = await load(file, even - 2, even);
  const high = unit[encoding === "utf-16le" ? 1 : 0]!;
  return high >= 0xd8 && high < 0xdc ? even - 2 : even;
}

/** Describes the character between `safe` and `end` that cannot be read. */
async function wrong(file: Blob, encoding: Encoding, safe: number, end: number, lines: Lines): Promise<Unreadable> {
  const bytes = await load(file, safe, end);
  /** The text of the first bytes, or null when they already hold the mistake. */
  const read = (count: number) => {
    try {
      return new TextDecoder(encoding, { fatal: true }).decode(bytes.subarray(0, count), { stream: true });
    } catch {
      return null;
    }
  };
  // Halving finds the most bytes that can still be read.
  let [good, bad] = [0, bytes.length + 1];
  while (bad - good > 1) {
    const middle = (good + bad) >> 1;
    if (read(middle) === null) bad = middle;
    else good = middle;
  }
  // The last of them may have begun the character that then went wrong.
  const text = read(good)!;
  let first = good;
  while (first > 0 && read(first - 1) === text) first--;
  lines.add(text);
  const place = `Line ${lines.count}, byte ${safe + first + 1}`;
  const suggestion = encoding === "utf-8" ? "windows-1252" : "utf-8";
  if (good === bytes.length) return new Unreadable(`${place}: the file ends in the middle of a character.`, suggestion);
  return new Unreadable(`${place}: this is not ${ENCODINGS[encoding].split(",")[0]} text.`, suggestion);
}

/** Counts lines as the server does: LF, CRLF and CR end one. */
class Lines {
  count = 1;
  private afterReturn = false;

  add(text: string) {
    for (let i = 0; i < text.length; i++) {
      const code = text.charCodeAt(i);
      if (code === 13 || (code === 10 && !this.afterReturn)) this.count++;
      this.afterReturn = code === 13;
    }
  }
}
