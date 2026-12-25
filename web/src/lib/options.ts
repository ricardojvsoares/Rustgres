/** What the user can choose in Settings. The theme and the panels are kept apart. */
export interface Preferences {
  density: "comfortable" | "compact";
  /** What is shown after logging in: the tabs as they were, also a new one, or the connections. */
  startup: "restore" | "new" | "connections";
  groupTables: boolean;

  fontSize: number;
  font: "jetbrains" | "system";
  tabSize: number;
  wrap: boolean;
  autocomplete: boolean;
  keywordCase: "upper" | "lower" | "preserve";

  /** The most rows a query returns. 0 means no limit. */
  rowLimit: number;
  /** In seconds. 0 means no limit. */
  timeout: number;
  autocommit: boolean;
  /** Whether statements that delete a lot ask first. */
  confirmRisky: boolean;

  /** How many rows Previous and Next move by. */
  pageSize: number;
  nullText: string;
  booleans: "postgres" | "words";
  groupDigits: boolean;

  /** Whether a run may reopen a connection that was lost. */
  reconnect: boolean;
}

export const DEFAULTS: Preferences = {
  density: "comfortable",
  startup: "restore",
  groupTables: false,
  fontSize: 13,
  font: "jetbrains",
  tabSize: 2,
  wrap: false,
  autocomplete: true,
  keywordCase: "upper",
  rowLimit: 0,
  timeout: 0,
  autocommit: true,
  confirmRisky: true,
  pageSize: 100,
  nullText: "NULL",
  booleans: "postgres",
  groupDigits: false,
  reconnect: true,
};

const oneOf = (...values: unknown[]) => (value: unknown) => values.includes(value);
const whole = (least: number, most: number) => (value: unknown) =>
  Number.isInteger(value) && (value as number) >= least && (value as number) <= most;
const yesOrNo = oneOf(true, false);

export const FONT_SIZES = { least: 10, most: 24 };
export const NULL_LENGTH = 20;

const VALID: Record<keyof Preferences, (value: unknown) => boolean> = {
  density: oneOf("comfortable", "compact"),
  startup: oneOf("restore", "new", "connections"),
  groupTables: yesOrNo,
  fontSize: whole(FONT_SIZES.least, FONT_SIZES.most),
  font: oneOf("jetbrains", "system"),
  tabSize: oneOf(2, 4, 8),
  wrap: yesOrNo,
  autocomplete: yesOrNo,
  keywordCase: oneOf("upper", "lower", "preserve"),
  rowLimit: whole(0, 10_000_000),
  timeout: whole(0, 86_400),
  autocommit: yesOrNo,
  confirmRisky: yesOrNo,
  pageSize: oneOf(50, 100, 250, 500, 1000),
  // An empty text would make NULL look like one.
  nullText: (value) => typeof value === "string" && value.trim() !== "" && value.length <= NULL_LENGTH,
  booleans: oneOf("postgres", "words"),
  groupDigits: yesOrNo,
  reconnect: yesOrNo,
};

export const isValid = <K extends keyof Preferences>(name: K, value: unknown): value is Preferences[K] =>
  VALID[name](value);

/** Reads what was saved. Anything missing or invalid takes its default. */
export function readPreferences(text: string | null): Preferences {
  let saved: Record<string, unknown> = {};
  try {
    saved = JSON.parse(text ?? "{}") ?? {};
  } catch {
    // The defaults are used instead.
  }
  const valid = Object.entries(saved).filter(([name, value]) => VALID[name as keyof Preferences]?.(value));
  return { ...DEFAULTS, ...Object.fromEntries(valid) };
}
