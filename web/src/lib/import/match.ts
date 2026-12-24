/** A column of the table, as the server describes it. */
export interface TargetColumn {
  name: string;
  typeName: string;
  /** False when Postgres sets the value itself. */
  writable: boolean;
  /** Whether a row without a value for it is refused. */
  required: boolean;
}

/** For columns of the file: a column of the table, or null for nowhere. Only what the user decided. */
export type Chosen = ReadonlyMap<string, string | null>;
/** Which column of the file goes to which column of the table. */
export type Mapping = ReadonlyMap<string, string>;

/**
 * Decides where each column of the file goes. What the user chose comes first, then the same name, then
 * a name that differs only in case, when there is exactly one on each side.
 */
export function match(names: string[], targets: TargetColumn[], chosen: Chosen): Mapping {
  const free = new Set(targets.filter((target) => target.writable).map((target) => target.name));
  const found = new Map<string, string>();
  const take = (from: string, to: string) => {
    found.set(from, to);
    free.delete(to);
  };
  // The table may not have what was chosen once. Then the name counts again.
  for (const name of names) if (free.has(chosen.get(name) ?? "")) take(name, chosen.get(name)!);
  const undecided = (name: string) => !found.has(name) && chosen.get(name) !== null;
  for (const name of names) if (undecided(name) && free.has(name)) take(name, name);
  const lower = (name: string) => name.toLowerCase();
  const [left, right] = [Map.groupBy(names.filter(undecided), lower), Map.groupBy(free, lower)];
  for (const [name, [from, ...more]] of left) {
    const [to, ...others] = right.get(name) ?? [];
    if (to !== undefined && !more.length && !others.length) take(from!, to);
  }
  return new Map(names.filter((name) => found.has(name)).map((name) => [name, found.get(name)!]));
}

/** Sends a column of the file to `to`. Another one that went there goes nowhere from now on. */
export function choose(chosen: Chosen, mapping: Mapping, from: string, to: string | null): Chosen {
  const next = new Map(chosen);
  for (const [other, target] of mapping) if (target === to && other !== from) next.set(other, null);
  return next.set(from, to);
}

/** For a file without names: the first column goes to the first one of the table, and so on. */
export function inOrder(names: string[], targets: TargetColumn[]): Chosen {
  const free = targets.filter((target) => target.writable);
  return new Map(names.map((name, i) => [name, free[i]?.name ?? null]));
}

export function leftOver(names: string[], targets: TargetColumn[], mapping: Mapping) {
  const filled = new Set(mapping.values());
  const open = targets.filter((target) => target.writable && !filled.has(target.name));
  const listed = (required: boolean) => open.filter((target) => target.required === required).map((target) => target.name);
  return {
    /** Columns of the file that go nowhere. */
    nowhere: names.filter((name) => !mapping.has(name)),
    /** Columns of the table that need a value and get none. */
    required: listed(true),
    /** Those that get their default, or NULL. */
    unfilled: listed(false),
  };
}
