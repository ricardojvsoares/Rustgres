import { expect, test } from "vitest";
import { guessEncoding, guessFormat, markedEncoding, PART, parts, start, Unreadable, type Encoding } from "./decode";

/** Characters of 1, 2, 3 and 4 bytes in UTF-8, and of 2 and 4 in UTF-16. */
const TEXT = "id,né€\r\n1,😀x\n2,ß\r3,𝄞";

const utf8 = (text: string) => new TextEncoder().encode(text);
const utf16 = (text: string, little: boolean) => {
  const view = new DataView(new ArrayBuffer(text.length * 2));
  for (let i = 0; i < text.length; i++) view.setUint16(i * 2, text.charCodeAt(i), little);
  return new Uint8Array(view.buffer);
};
/** é and ß are the same in Latin-1, and € is 0x80. */
const western = (text: string) => Uint8Array.from(text, (c) => (c === "€" ? 0x80 : c.charCodeAt(0)));

const file = (...bytes: (Uint8Array | number[])[]) => new Blob(bytes.map((part) => Uint8Array.from(part)));
async function read(blob: Blob, encoding: Encoding, size?: number) {
  const list = [];
  for await (const part of parts(blob, encoding, size)) list.push(part);
  return list;
}
async function failure(blob: Blob, encoding: Encoding, size?: number) {
  const error = await read(blob, encoding, size).then(() => null, (e) => e);
  expect(error).toBeInstanceOf(Unreadable);
  return error as Unreadable;
}

const SAMPLES: [Encoding, Uint8Array, string][] = [
  ["utf-8", utf8(TEXT), TEXT],
  ["utf-16le", utf16(TEXT, true), TEXT],
  ["utf-16be", utf16(TEXT, false), TEXT],
  ["windows-1252", western("né€\r\n1,ß"), "né€\r\n1,ß"],
  // Two bytes for each of these characters, and the second of 表 is a backslash.
  ["shift_jis", Uint8Array.of(0x95, 0x5c, 0x2c, 0x93, 0xfa), "表,日"],
];

test.each(SAMPLES)("a part never cuts a character: %s", async (encoding, bytes, text) => {
  for (let size = 1; size <= bytes.length * 3 + 3; size++) {
    const list = await read(file(bytes), encoding, size);
    expect(list.map((part) => part.text).join(""), `size ${size}`).toBe(text);
    // Half of a surrogate pair would become a replacement character on its way.
    for (const part of list) expect(new TextDecoder().decode(utf8(part.text))).toBe(part.text);
    expect(list.at(-1)!.read).toBe(bytes.length);
  }
});

test("parts are never larger than asked", async () => {
  const size = 12;
  const blobs: [Encoding, Blob][] = [
    ["utf-8", file(utf8("a😀€é".repeat(20)))],
    ["utf-16le", file(utf16("€😀a€".repeat(20), true))],
    ["windows-1252", file(western("€".repeat(50)))],
  ];
  for (const [encoding, blob] of blobs) {
    for (const { text } of await read(blob, encoding, size)) expect(utf8(text).length).toBeLessThanOrEqual(size);
  }
  // The server takes 8 MB at most.
  expect(PART).toBeLessThanOrEqual(8 * 1024 * 1024);
});

test("a wrong byte is named with its place, wherever a part ends", async () => {
  const cases: [Encoding, Blob, line: number, byte: number][] = [
    ["utf-8", file([0xe9], utf8("a\nb")), 1, 1],
    ["utf-8", file(utf8("a\nb\n"), [0xe9], utf8("x")), 3, 5],
    ["utf-8", file(utf8("ab"), [0x80]), 1, 3],
    ["utf-8", file(utf8("a\r\nb\r€\n"), [0xff], utf8("\n\n")), 4, 10],
    // The first two bytes of € and then something else.
    ["utf-8", file(utf8("a\r\n"), [0xe2, 0x82], utf8("x")), 2, 4],
    // Half of a surrogate pair.
    ["utf-16le", file(utf16("a\n", true), [0x3d, 0xd8], utf16("b", true)), 2, 5],
    ["utf-16be", file(utf16("ab\n", false), [0xdc, 0x00], utf16("b", false)), 2, 7],
    ["shift_jis", file([0x95, 0x5c, 0x0a, 0x95, 0x5c, 0xff, 0x41]), 2, 6],
  ];
  for (const [encoding, blob, line, byte] of cases) {
    for (let size = 1; size <= blob.size * 3 + 3; size++) {
      const { message } = await failure(blob, encoding, size);
      expect(message, `${encoding}, size ${size}`).toContain(`Line ${line}, byte ${byte}:`);
    }
  }
});

test("a file that ends inside a character is not cut short in silence", async () => {
  for (const [encoding, blob] of [
    ["utf-8", file(utf8("a\nb"), [0xe2, 0x82])],
    ["utf-16le", file(utf16("a\nb", true), [0x61])],
    ["utf-16le", file(utf16("a\nb", true), [0x3d, 0xd8])],
  ] as const) {
    for (let size = 1; size <= blob.size * 3; size++) {
      const { message } = await failure(blob, encoding, size);
      expect(message).toMatch(/^Line 2, byte \d+: the file ends in the middle of a character/);
    }
  }
});

test("another encoding is suggested", async () => {
  expect((await failure(file([0xe9, 0x20]), "utf-8")).suggestion).toBe("windows-1252");
  expect((await failure(file([0x00, 0xdc, 0x20, 0x00]), "utf-16le")).suggestion).toBe("utf-8");
});

test("a wrong byte after millions of others is found", async () => {
  const blob = file(utf8("0123456789é\n".repeat(700_000)), [0xff], utf8("abc\n".repeat(1000)));
  expect((await failure(blob, "utf-8")).message).toContain(`Line 700001, byte ${700_000 * 13 + 1}:`);
});

test("a byte order mark decides, and is not text", async () => {
  const mark = "\ufeff";
  const marked: [Encoding, Uint8Array][] = [
    ["utf-8", utf8(mark + "né")], ["utf-16le", utf16(mark + "né", true)], ["utf-16be", utf16(mark + "né", false)],
  ];
  for (const [encoding, bytes] of marked) {
    expect(guessEncoding(bytes)).toBe(encoding);
    for (let size = 1; size <= 20; size++) {
      expect((await read(file(bytes), encoding, size)).map((part) => part.text).join("")).toBe("né");
    }
  }
});

test("the mark of UTF-8 is not text either when the file turns out to be something else", async () => {
  const bytes = file([0xef, 0xbb, 0xbf], western("né"));
  for (let size = 1; size <= 20; size++) {
    const found = await read(bytes, "windows-1252", size);
    expect(found.map((part) => part.text).join("")).toBe("né");
    expect(found.at(-1)!.read).toBe(bytes.size);
  }
  expect((await failure(file([0xef, 0xbb, 0xbf], utf8("a\n"), [0xff]), "shift_jis")).message).toContain("Line 2, byte 6:");
  // Inside a file the same bytes are what they are.
  expect((await read(file(western("n"), [0xef, 0xbb, 0xbf]), "windows-1252"))[0]!.text).toBe("nï»¿");
});

test("UTF-16 without a mark is recognised by its zero bytes", () => {
  expect(guessEncoding(utf16("id,name\n1,Zoë\n", true))).toBe("utf-16le");
  expect(guessEncoding(utf16("id,name\n1,Zoë\n", false))).toBe("utf-16be");
  expect(guessEncoding(utf8("id,name\n1,a\0b\n"))).toBe("utf-8");
  expect(guessEncoding(western("né"))).toBe("utf-8");
  expect(guessEncoding(new Uint8Array())).toBe("utf-8");
  // Only a mark says so for sure.
  expect(markedEncoding(utf8("\ufeffid"))).toBe("utf-8");
  expect(markedEncoding(utf16("\ufeffid", true))).toBe("utf-16le");
  expect(markedEncoding(utf16("\ufeffid", false))).toBe("utf-16be");
  expect(markedEncoding(utf16("id", true))).toBeUndefined();
});

test("an empty file has no parts", async () => {
  for (const bytes of [[], [0xef, 0xbb, 0xbf]]) {
    expect(await read(file(bytes), "utf-8")).toEqual([]);
    expect(await start(file(bytes), "utf-8", 100)).toMatchObject({ text: "", last: true });
  }
});

test("the start of a file ends with a whole character", async () => {
  const blob = file(utf8("a€b"));
  expect(await start(blob, "utf-8", 6)).toEqual({ text: "a", read: 3, last: false });
  expect(await start(blob, "utf-8", 100)).toEqual({ text: "a€b", read: 5, last: true });
});

test("the format follows the name, or else the content", () => {
  const names = { "a.csv": "csv", "A.TSV": "csv", "a.txt": "csv", "a.json": "json", "b.JSONL": "jsonl", "x.y.ndjson": "jsonl" };
  for (const [name, format] of Object.entries(names)) expect(guessFormat(name, "[")).toBe(format);
  expect(guessFormat("data", ' \n[{"a":1}]')).toBe("json");
  expect(guessFormat("data", '{"a":1}\n')).toBe("jsonl");
  expect(guessFormat("data", "a,b")).toBe("csv");
});
