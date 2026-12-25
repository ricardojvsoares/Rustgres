export type TableGroupNode<T> =
  | { kind: "table"; table: T }
  | { kind: "prefix"; prefix: string; tables: T[] };

/** Within one schema, group only repeated prefixes before the first underscore. */
export function groupTables<T extends { name: string }>(tables: T[]): TableGroupNode<T>[] {
  const prefixOf = (table: T) => {
    const index = table.name.indexOf("_");
    return index > 0 ? table.name.slice(0, index) : "";
  };
  const groups = Map.groupBy(tables, prefixOf);
  const added = new Set<string>();
  const nodes: TableGroupNode<T>[] = [];
  for (const table of tables) {
    const prefix = prefixOf(table);
    const members = groups.get(prefix)!;
    if (!prefix || members.length < 2) nodes.push({ kind: "table", table });
    else if (!added.has(prefix)) {
      nodes.push({ kind: "prefix", prefix, tables: members });
      added.add(prefix);
    }
  }
  return nodes;
}
