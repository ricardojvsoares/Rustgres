import type { Known } from "./completion";
import { api, ApiFail, errorText, keyChanged } from "./api";
import { preferences } from "./preferences.svelte";
import { groupTables } from "./table-groups";

export interface CatalogObject {
  oid: number;
  schema: string;
  name: string;
  kind: string;
  /** The partitioned table this is a partition of. */
  parent?: number;
  /** What tells functions with the same name apart. */
  arguments?: string;
  /** About how many rows it has, once Postgres has counted. */
  estimate?: number;
}

export interface TreeRow {
  key: string;
  depth: number;
  label: string;
  kind: "schema" | "group" | "prefix" | "object" | "message";
  /** `undefined` when there is nothing inside. */
  open?: boolean;
  object?: CatalogObject;
  schema: string;
  /** Muted text after the label. */
  note?: string;
  /** Muted text at the end of the row: a number of tables or rows. */
  count?: string;
  /** Whether this row is being read again. */
  busy?: boolean;
  /** Why reading this row failed. */
  error?: string;
}

const GROUPS: [name: string, kinds: string[]][] = [
  ["Tables", ["table", "foreign table"]],
  ["Views", ["view"]],
  ["Materialized views", ["materialized view"]],
  ["Functions", ["function", "procedure", "aggregate"]],
  ["Sequences", ["sequence"]],
  ["Types", ["type"]],
];

export const objectKey = (object: CatalogObject) => `o:${object.kind}:${object.oid}`;
const schemaKey = (name: string) => `s:${name}`;

const COMPACT = new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 });
/** Such as `48.2K`. */
export const compact = (count: number) => COMPACT.format(count);

const groupKey = (schema: string, group: string) => `g:${group}:${schema}`;

type Get = <T>(path: string, query: Record<string, unknown>) => Promise<T>;

class Catalog {
  /** Changes when the schema may have changed, so that open details load again. */
  version = $state(0);
  system = $state(false);
  filter = $state("");
  loading = $state(false);
  error = $state<string | null>(null);
  /** Whether that is about the key of the SSH server. */
  keyChanged = $state(false);
  private connectionId: string | null = null;
  schemas = $state.raw<{ name: string; system: boolean; tables: number }[]>([]);
  private objects = $state.raw<Record<string, CatalogObject[]>>({});
  private open = $state.raw<ReadonlySet<string>>(new Set());
  private found = $state.raw<CatalogObject[] | null>(null);
  /** What completion offers, by schema. */
  known = $state.raw<Record<string, Known>>({});
  /** Rows that are being read again, and those where that failed. */
  private busy = $state.raw<ReadonlySet<string>>(new Set());
  private failed = $state.raw<Readonly<Record<string, string>>>({});
  private asked = new Set<string>();
  private timer: ReturnType<typeof setTimeout> | undefined;

  /** The connection's own default schema. */
  private home: string | null = null;

  /** Starts over for another connection. */
  use(connectionId: string | null, home: string | null = null) {
    if (connectionId === this.connectionId) return;
    this.connectionId = connectionId;
    this.home = home;
    this.schemas = [];
    this.objects = {};
    this.found = null;
    this.filter = "";
    this.error = null;
    const first = home ?? "public";
    this.open = new Set([schemaKey(first), groupKey(first, "Tables")]);
    this.known = {};
    this.failed = {};
    this.asked.clear();
    if (connectionId) void this.refresh();
  }

  private refreshes = 0;

  /** Reads everything shown again. */
  async refresh() {
    const turn = ++this.refreshes;
    this.asked.clear();
    this.complete("public");
    if (this.home) this.complete(this.home);
    this.version++;
    await this.attempt(async (get) => {
      const schemas = await get<typeof this.schemas>("schemas", { system: this.system });
      // A newer refresh knows more.
      if (turn !== this.refreshes) return () => {};
      const names = schemas.map((s) => s.name).filter((name) => this.open.has(schemaKey(name)));
      const lists = await Promise.all(names.map((schema) => get<CatalogObject[]>("objects", { schema })));
      return () => {
        if (turn !== this.refreshes) return;
        this.schemas = schemas;
        this.failed = {};
        this.objects = Object.fromEntries(names.map((name, i) => [name, lists[i]!]));
      };
    });
    if (this.filter) this.find();
  }

  /** Reads one schema again, and nothing else. */
  refreshSchema(schema: string) {
    this.asked.delete(schema);
    this.complete(schema);
    return this.reread(schemaKey(schema), async (get) => {
      const [objects, schemas] = await Promise.all([
        get<CatalogObject[]>("objects", { schema }),
        get<typeof this.schemas>("schemas", { system: this.system }),
      ]);
      return () => {
        this.schemas = schemas;
        this.objects = { ...this.objects, [schema]: objects };
      };
    });
  }

  /** Reads one object again: its estimate, and what an open tab shows of it. */
  refreshObject(object: CatalogObject) {
    const { schema, kind, oid } = object;
    this.asked.delete(schema);
    this.complete(schema);
    return this.reread(objectKey(object), async (get) => {
      const fresh = await get<CatalogObject>("object", { kind, oid });
      return () => {
        this.version++;
        const swap = (list: CatalogObject[]) => list.map((o) => (o.oid === oid && o.kind === kind ? { ...o, ...fresh } : o));
        if (this.objects[schema]) this.objects = { ...this.objects, [schema]: swap(this.objects[schema]) };
        if (this.found) this.found = swap(this.found);
      };
    });
  }

  /** Closes every schema and group. */
  collapse() {
    this.open = new Set();
  }

  /** Reads part of the tree again, and shows on its row how that goes. */
  private async reread(key: string, work: (get: Get) => Promise<() => void>) {
    const id = this.connectionId;
    this.busy = new Set([...this.busy, key]);
    const { [key]: _, ...failed } = this.failed;
    this.failed = failed;
    try {
      const keep = await work(this.getter(id));
      if (id === this.connectionId) keep();
    } catch (e) {
      if (id === this.connectionId) this.failed = { ...this.failed, [key]: errorText(e) };
    } finally {
      this.busy = new Set([...this.busy].filter((other) => other !== key));
    }
  }

  private getter(id: string | null): Get {
    return (path, query) => {
      const text = new URLSearchParams(Object.entries(query).map(([k, v]) => [k, String(v)]));
      return api("GET", `/connections/${id}/catalog/${path}?${text}`);
    };
  }

  showSystem(system: boolean) {
    this.system = system;
    void this.refresh();
  }

  search(text: string) {
    this.filter = text;
    clearTimeout(this.timer);
    if (text.trim()) this.timer = setTimeout(() => this.find(), 150);
    else this.found = null;
  }

  private find() {
    const q = this.filter.trim();
    void this.attempt(async (get) => {
      const found = await get<CatalogObject[]>("search", { q, system: this.system });
      return () => {
        if (this.filter.trim() === q) this.found = found;
      };
    });
  }

  toggle(row: TreeRow, open = !row.open) {
    if (row.open === undefined || row.open === open) return;
    const next = new Set(this.open);
    if (open) next.add(row.key);
    else next.delete(row.key);
    if (row.kind === "schema" && open) {
      next.add(groupKey(row.schema, "Tables"));
      if (!this.objects[row.schema]) {
        void this.attempt(async (get) => {
          const objects = await get<CatalogObject[]>("objects", { schema: row.schema });
          return () => (this.objects = { ...this.objects, [row.schema]: objects });
        });
      }
    }
    this.open = next;
  }

  /** Loads something and keeps it, unless the connection changed meanwhile. */
  private async attempt(
    work: (get: Get) => Promise<() => void>,
  ) {
    const id = this.connectionId;
    this.loading = true;
    try {
      const keep = await work(this.getter(id));
      if (id !== this.connectionId) return;
      keep();
      this.error = null;
    } catch (e) {
      if (id === this.connectionId && !(e instanceof ApiFail && e.code === "login_required")) {
        this.error = errorText(e);
        this.keyChanged = keyChanged(e);
      }
    } finally {
      if (id === this.connectionId) this.loading = false;
    }
  }

  rows: TreeRow[] = $derived.by(() => {
    if (this.found) {
      return this.found.map((object) => ({
        key: objectKey(object),
        depth: 0,
        label: object.name,
        kind: "object" as const,
        object,
        schema: object.schema,
        note: object.schema + (object.arguments ? ` (${object.arguments})` : ""),
        ...this.state(objectKey(object), object.estimate),
      }));
    }
    const rows: TreeRow[] = [];
    for (const { name: schema, tables } of this.schemas) {
      const key = schemaKey(schema);
      const open = this.open.has(key);
      rows.push({ key, depth: 0, label: schema, kind: "schema", schema, open, ...this.state(key, tables || undefined) });
      if (open) this.addObjects(rows, schema);
    }
    return rows;
  });

  /** What the end of a row says. */
  private state(key: string, count?: number) {
    return { busy: this.busy.has(key), error: this.failed[key], count: count === undefined ? undefined : compact(count) };
  }

  private addObjects(rows: TreeRow[], schema: string) {
    const objects = this.objects[schema];
    if (!objects?.length) {
      const label = objects ? "Empty" : "Loading…";
      rows.push({ key: `m:${schema}`, depth: 1, label, kind: "message", schema });
      return;
    }
    const ids = new Set(objects.map((object) => object.oid));
    const partitions = Map.groupBy(
      objects.filter((object) => object.parent !== undefined && ids.has(object.parent)),
      (object) => object.parent!,
    );
    const add = (object: CatalogObject, depth: number) => {
      const inside = object.kind === "table" ? partitions.get(object.oid) : undefined;
      const key = objectKey(object);
      const open = inside && this.open.has(key);
      const note = object.arguments === undefined ? undefined : `(${object.arguments})`;
      rows.push({ key, depth, label: object.name, kind: "object", object, schema, open, note, ...this.state(key, object.estimate) });
      if (open) for (const partition of inside) add(partition, depth + 1);
    };
    for (const [group, kinds] of GROUPS) {
      const members = objects.filter(
        (object) => kinds.includes(object.kind) && !(object.parent !== undefined && ids.has(object.parent)),
      );
      if (!members.length) continue;
      const key = groupKey(schema, group);
      const open = this.open.has(key);
      const count = members.length.toLocaleString("en");
      rows.push({ key, depth: 1, label: group, kind: "group", schema, open, count });
      if (!open) continue;
      if (group !== "Tables" || !preferences.groupTables) {
        for (const object of members) add(object, 2);
        continue;
      }
      for (const node of groupTables(members)) {
        if (node.kind === "table") add(node.table, 2);
        else {
          const key = `p:${encodeURIComponent(JSON.stringify([schema, node.prefix]))}`;
          const open = this.open.has(key);
          rows.push({ key, depth: 2, label: node.prefix, kind: "prefix", schema, open, count: node.tables.length.toLocaleString("en") });
          if (open) for (const table of node.tables) add(table, 3);
        }
      }
    }
  }

  /** Loads a schema's tables, columns and functions for completion. */
  complete(schema: string) {
    const id = this.connectionId;
    if (!id || this.asked.has(schema)) return;
    this.asked.add(schema);
    const query = new URLSearchParams({ schema });
    api<Known>("GET", `/connections/${id}/catalog/completion?${query}`).then(
      (known) => {
        if (id === this.connectionId) this.known = { ...this.known, [schema]: known };
      },
      // The tree reports connection problems. Completion only does without.
      () => this.asked.delete(schema),
    );
  }

  /** Loads the schemas that `text` refers to, as in `sales.`. */
  completeFor(text: string) {
    for (const { name } of this.schemas) {
      if (!this.asked.has(name) && text.includes(`${name}.`)) this.complete(name);
    }
  }
}

export const catalog = new Catalog();
