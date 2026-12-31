// A date that Postgres wrote is read the same everywhere. One that a user typed may not be: `01/02/2026`
// is another day where DateStyle is another one, and `now` is another moment later.

const DAY = String.raw`\d{4,}-\d\d-\d\d`;
const CLOCK = String.raw`\d\d:\d\d:\d\d(?:\.\d{1,6})?`;
const ZONE = String.raw`[+-]\d\d(?::\d\d){0,2}`;
const UNIT = String.raw`[+-]?\d+ (?:year|mon|day)s?`;
const whole = (form: string) => new RegExp(`^(?:${form})$`);
const point = (form: string) => whole(`${form}(?: BC)?|-?infinity`);

const FORMS: Record<string, RegExp> = {
  date: point(DAY),
  timestamp: point(`${DAY} ${CLOCK}`),
  timestamptz: point(`${DAY} ${CLOCK}${ZONE}`),
  time: whole(CLOCK),
  timetz: whole(CLOCK + ZONE),
  interval: whole(`${UNIT}(?: ${UNIT})*(?: [+-]?${CLOCK})?|[+-]?${CLOCK}|-?infinity`),
};

/** What each range consists of. */
const RANGES: Record<string, string> = {
  daterange: "date", datemultirange: "date",
  tsrange: "timestamp", tsmultirange: "timestamp",
  tstzrange: "timestamptz", tstzmultirange: "timestamptz",
};

/**
 * Whether a value of a type that holds dates, times or intervals is written as Postgres does it. False also for
 * types that a user has made, because their parts are not known here.
 */
export function isPlainDate(text: string, typeName: string): boolean {
  const type = typeName.replace(/\[\]$/, "");
  const range = RANGES[type];
  const form = FORMS[range ?? type];
  if (!form) return false;
  // Where IntervalStyle is sql_standard, the first minus counts for all that has no sign.
  const plain = (one: string) => form.test(one) && !(type === "interval" && one.startsWith("-") && / \d/.test(one));
  if (!range && type === typeName) return plain(text);
  // What stands between the values decides nothing about how they are read.
  const parts = text.split(/[{}[\]()",\\]+/).filter(Boolean);
  return parts.every((part) => plain(part) || (type !== typeName && /^null$/i.test(part)) || (!!range && part === "empty"));
}
