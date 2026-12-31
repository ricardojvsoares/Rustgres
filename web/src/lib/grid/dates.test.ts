import { expect, test } from "vitest";
import { isPlainDate } from "./dates";

/** As Postgres writes them. */
const PLAIN: Record<string, string[]> = {
  date: ["2026-01-02", "0044-03-15 BC", "10001-02-03", "infinity", "-infinity"],
  timestamp: ["2026-01-02 03:04:05", "2026-01-02 03:04:05.123456", "0044-03-15 12:00:00.000001 BC", "infinity"],
  timestamptz: ["2026-01-02 03:04:05+00", "2026-01-02 03:04:05.5-03:30", "0001-01-01 00:00:00+00:19:32 BC", "-infinity"],
  time: ["10:00:00", "24:00:00", "10:00:00.5"],
  timetz: ["10:00:00+02", "10:00:00.5-03:30"],
  interval: ["1 day", "1 year 2 mons 3 days 04:05:06.789", "-1 years -2 mons +3 days -04:05:06.789", "00:00:00", "-04:05:06", "-1 days +02:03:04", "infinity"],
  daterange: ["[2026-01-02,2026-02-01)", "empty", "(,)", "[2026-01-02,)", "[-infinity,infinity]"],
  tstzrange: ['["2026-01-02 03:04:05+00",)'],
  tsmultirange: ["{}", '{["2026-01-02 03:04:05","2026-01-03 03:04:05"),["2026-02-02 03:04:05",)}'],
  "date[]": ["{}", "{2026-01-02,NULL}", '{{2026-01-02},{"0044-03-15 BC"}}'],
  "tstzrange[]": ['{"[\\"2026-01-02 03:04:05+00\\",)",empty,null}'],
  "interval[]": ['{"-1 years -2 mons +3 days",04:05:00}'],
};

/** What another session, or another day, could read as something else. */
const OTHER: Record<string, string[]> = {
  date: ["", "01/02/2026", "02.01.2026", "1-2-2026", "26-01-02", "2 Jan 2026", "now", "today", "yesterday", "epoch", "20260102", "2026-01-02 ", "2026-01-02\n", "NULL", "empty", "{2026-01-02}"],
  timestamp: ["2026-01-02", "01/02/2026 03:04:05", "2026-01-02 03:04:05 PST", "now"],
  timestamptz: ["2026-01-02 03:04:05", "2026-01-02 03:04:05 CST", "2026-01-02 03:04:05 Europe/Lisbon", "2026-01-02"],
  time: ["now", "10 pm", "10:00:00 PST"],
  timetz: ["10:00:00", "10:00:00 CST"],
  interval: ["-1 2:03:04", "1-2", "-1 days 02:03:04", "-1 years 2 mons", "", "1", "P1D", "1 day ago"],
  daterange: ["[01/02/2026,)", "[2026-01-02,02/03/2026)", "[today,)", "null"],
  "date[]": ["{01/02/2026}", "{2026-01-02,now}", "{empty}"],
  tstzrange: ['["2026-01-02 03:04:05",)'],
  // A type of the user.
  trip: ["2026-01-02", "(1,2026-01-02)"],
};

for (const [list, plain] of [[PLAIN, true], [OTHER, false]] as const) {
  for (const [type, texts] of Object.entries(list)) {
    test(`${type}: ${plain ? "as Postgres writes it" : "not sure to mean the same elsewhere"}`, () => {
      for (const text of texts) expect([text, isPlainDate(text, type)]).toEqual([text, plain]);
    });
  }
}
