//! What a database contains: the schema tree, completion, and details with DDL.

use super::{
    connect::ConnConfig,
    ddl,
    event::{FailKind, Fill, PgFail},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::{Duration, Instant},
};
use tokio_postgres::{Client, Row, types::Type};

const IDLE_LIMIT: Duration = Duration::from_secs(10 * 60);

/// Without a search path, Postgres writes every name in full. The time limits keep a lock held
/// by someone's open transaction from blocking the tree.
const SETTINGS: &str =
    "SET search_path = ''; SET lock_timeout = '3s'; SET statement_timeout = '30s'";

pub async fn open(config: &ConnConfig) -> Result<Client, PgFail> {
    let client = config.connect().await?.client;
    client.batch_execute(SETTINGS).await?;
    Ok(client)
}

struct Entry {
    config: ConnConfig,
    client: Arc<Client>,
    last_used: Instant,
}

type Entries = Mutex<HashMap<String, Entry>>;

/// One connection per saved connection, shared by all catalog requests.
pub struct Catalogs {
    entries: Arc<Entries>,
}

impl Catalogs {
    /// Must be called inside a Tokio runtime.
    pub fn new() -> Catalogs {
        let entries = Arc::new(Entries::default());
        tokio::spawn(clean_up(Arc::downgrade(&entries)));
        Catalogs { entries }
    }

    /// Returns the open connection, or opens one when there is none, it was lost or it changed.
    pub async fn client(&self, id: &str, config: &ConnConfig) -> Result<Arc<Client>, PgFail> {
        if let Some(client) = self.existing(id, config) {
            return Ok(client);
        }
        let client = Arc::new(open(config).await?);
        // Another request may have opened one meanwhile. Keep the first.
        if let Some(first) = self.existing(id, config) {
            return Ok(first);
        }
        let entry =
            Entry { config: config.clone(), client: client.clone(), last_used: Instant::now() };
        lock(&self.entries).insert(id.to_owned(), entry);
        Ok(client)
    }

    fn existing(&self, id: &str, config: &ConnConfig) -> Option<Arc<Client>> {
        let mut entries = lock(&self.entries);
        let entry = entries.get_mut(id)?;
        if entry.config != *config || entry.client.is_closed() {
            return None;
        }
        entry.last_used = Instant::now();
        Some(entry.client.clone())
    }

    /// Closes the connection if it was opened with other settings than these. Requests that use it
    /// keep it to their end.
    pub fn follow(&self, id: &str, config: Option<&ConnConfig>) {
        let mut entries = lock(&self.entries);
        if entries.get(id).is_some_and(|entry| Some(&entry.config) != config) {
            entries.remove(id);
        }
    }

    pub fn close(&self, id: &str) {
        lock(&self.entries).remove(id);
    }
}

impl Default for Catalogs {
    fn default() -> Self {
        Catalogs::new()
    }
}

fn lock(entries: &Entries) -> MutexGuard<'_, HashMap<String, Entry>> {
    entries.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs until the owner is dropped.
async fn clean_up(entries: Weak<Entries>) {
    let mut timer = tokio::time::interval(Duration::from_secs(60));
    loop {
        timer.tick().await;
        let Some(entries) = entries.upgrade() else { return };
        lock(&entries).retain(|_, entry| entry.last_used.elapsed() < IDLE_LIMIT);
    }
}

#[derive(Debug, Serialize)]
pub struct Schema {
    pub name: String,
    pub system: bool,
    /// Without partitions.
    pub tables: i64,
}

const SYSTEM: &str = "(schema LIKE 'pg\\_%' OR schema = 'information_schema')";

pub async fn schemas(client: &Client, system: bool) -> Result<Vec<Schema>, PgFail> {
    let sql = format!(
        "SELECT schema, system,
                (SELECT count(*) FROM pg_catalog.pg_class c WHERE c.relnamespace = s.oid
                 AND c.relkind IN ('r', 'p', 'f') AND NOT c.relispartition)
         FROM (
             SELECT oid, schema, {SYSTEM} AS system
             FROM (SELECT oid, nspname::text AS schema FROM pg_catalog.pg_namespace) n
         ) s
         WHERE schema !~ '^pg_(toast|temp)' AND ($1 OR NOT system)
         ORDER BY system, schema"
    );
    let rows = client.query_typed(&sql, &[(&system, Type::BOOL)]).await?;
    let schema = |row: &Row| Schema { name: row.get(0), system: row.get(1), tables: row.get(2) };
    Ok(rows.iter().map(schema).collect())
}

#[derive(Debug, Serialize)]
pub struct SchemaDetails {
    pub name: String,
    pub owner: String,
    pub comment: Option<String>,
    pub tables: i64,
    pub views: i64,
    pub functions: i64,
}

/// Describes one schema. `None` means it does not exist.
pub async fn schema(client: &Client, name: &str) -> Result<Option<SchemaDetails>, PgFail> {
    let sql = "
        SELECT nspname::text, pg_catalog.pg_get_userbyid(nspowner)::text,
               pg_catalog.obj_description(oid, 'pg_namespace'),
               (SELECT count(*) FROM pg_catalog.pg_class c WHERE c.relnamespace = n.oid
                AND c.relkind IN ('r', 'p', 'f') AND NOT c.relispartition),
               (SELECT count(*) FROM pg_catalog.pg_class c WHERE c.relnamespace = n.oid
                AND c.relkind IN ('v', 'm')),
               (SELECT count(*) FROM pg_catalog.pg_proc p WHERE p.pronamespace = n.oid)
        FROM pg_catalog.pg_namespace n WHERE nspname = $1";
    let rows = client.query_typed(sql, &[(&name, Type::NAME)]).await?;
    Ok(rows.first().map(|row| SchemaDetails {
        name: row.get(0),
        owner: row.get(1),
        comment: row.get(2),
        tables: row.get(3),
        views: row.get(4),
        functions: row.get(5),
    }))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Object {
    pub oid: u32,
    pub schema: String,
    pub name: String,
    pub kind: &'static str,
    /// The partitioned table this is a partition of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    /// What tells functions with the same name apart.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    /// About how many rows it has, once Postgres has counted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimate: Option<i64>,
}

/// Which system table describes an object. Ids are unique only within one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Relation,
    Function,
    Type,
}

impl Class {
    pub fn of(kind: &str) -> Option<Class> {
        match kind {
            "table" | "foreign table" | "view" | "materialized view" | "sequence" => {
                Some(Class::Relation)
            }
            "function" | "procedure" | "aggregate" => Some(Class::Function),
            "type" => Some(Class::Type),
            _ => None,
        }
    }
}

fn kind_name(code: &str) -> &'static str {
    match code {
        "r" | "p" => "table",
        "f" => "foreign table",
        "v" => "view",
        "m" => "materialized view",
        "S" => "sequence",
        "fn p" => "procedure",
        "fn a" => "aggregate",
        "type" => "type",
        _ => "function",
    }
}

const OBJECTS: &str = "
    SELECT c.oid, n.nspname::text AS schema, c.relname::text AS name, c.relkind::text AS kind,
           i.inhparent AS parent, NULL::text AS arguments,
           CASE WHEN c.relkind IN ('r', 'p', 'f', 'm') AND c.reltuples >= 0
                THEN c.reltuples::bigint END AS estimate
    FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    LEFT JOIN pg_catalog.pg_inherits i ON i.inhrelid = c.oid AND c.relispartition
    WHERE c.relkind IN ('r', 'p', 'f', 'v', 'm', 'S')
    UNION ALL
    SELECT p.oid, n.nspname::text, p.proname::text, 'fn ' || p.prokind::text, NULL,
           pg_catalog.pg_get_function_identity_arguments(p.oid), NULL
    FROM pg_catalog.pg_proc p
    JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
    -- Creating a range type also creates functions, which are part of the type.
    WHERE NOT EXISTS (SELECT FROM pg_catalog.pg_depend d
        WHERE d.classid = 'pg_catalog.pg_proc'::pg_catalog.regclass AND d.objid = p.oid
          AND d.refclassid = 'pg_catalog.pg_type'::pg_catalog.regclass AND d.deptype = 'i')
    UNION ALL
    SELECT t.oid, n.nspname::text, t.typname::text, 'type', NULL, NULL, NULL
    FROM pg_catalog.pg_type t
    JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
    LEFT JOIN pg_catalog.pg_class c ON c.oid = t.typrelid
    WHERE t.typtype IN ('e', 'd', 'r') OR (t.typtype = 'c' AND c.relkind = 'c')
       OR (t.typtype = 'b'
           AND NOT EXISTS (SELECT FROM pg_catalog.pg_type e WHERE e.typarray = t.oid))";

fn object(row: &Row) -> Object {
    Object {
        oid: row.get("oid"),
        schema: row.get("schema"),
        name: row.get("name"),
        kind: kind_name(row.get("kind")),
        parent: row.get("parent"),
        arguments: row.get("arguments"),
        estimate: row.get("estimate"),
    }
}

pub async fn objects(client: &Client, schema: &str) -> Result<Vec<Object>, PgFail> {
    let sql =
        format!("SELECT * FROM ({OBJECTS}) o WHERE schema = $1 ORDER BY name, arguments, oid");
    let rows = client.query_typed(&sql, &[(&schema, Type::TEXT)]).await?;
    Ok(rows.iter().map(object).collect())
}

/// Limits [`OBJECTS`] to one class, because ids are unique only within one.
fn in_class(class: Class) -> &'static str {
    match class {
        Class::Relation => "pg_catalog.length(kind) = 1",
        Class::Function => "kind LIKE 'fn %'",
        Class::Type => "kind = 'type'",
    }
}

/// Reads one object of the tree again. `None` means it no longer exists.
pub async fn one_object(client: &Client, class: Class, oid: u32) -> Result<Option<Object>, PgFail> {
    let sql = format!("SELECT * FROM ({OBJECTS}) o WHERE oid = $1 AND {}", in_class(class));
    Ok(client.query_typed(&sql, &[(&oid, Type::OID)]).await?.first().map(object))
}

/// Finds objects by part of their name. Exact matches come first, then matches at the start.
pub async fn search(
    client: &Client,
    q: &str,
    system: bool,
    limit: u32,
) -> Result<Vec<Object>, PgFail> {
    let sql = format!(
        "SELECT * FROM ({OBJECTS}) o
         WHERE pg_catalog.strpos(pg_catalog.lower(name), pg_catalog.lower($1)) > 0
           AND schema !~ '^pg_(toast|temp)' AND ($2 OR NOT {SYSTEM})
         ORDER BY pg_catalog.lower(name) <> pg_catalog.lower($1),
                  pg_catalog.strpos(pg_catalog.lower(name), pg_catalog.lower($1)) <> 1,
                  pg_catalog.length(name), name, schema, arguments
         LIMIT $3"
    );
    let limit = i64::from(limit);
    let params: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 3] =
        [(&q, Type::TEXT), (&system, Type::BOOL), (&limit, Type::INT8)];
    let rows = client.query_typed(&sql, &params).await?;
    Ok(rows.iter().map(object).collect())
}

/// What completion offers from one schema.
#[derive(Debug, Serialize)]
pub struct Completion {
    pub tables: Vec<CompletionTable>,
    pub functions: Vec<CompletionFunction>,
}

#[derive(Debug, Serialize)]
pub struct CompletionTable {
    pub name: String,
    pub kind: &'static str,
    pub columns: Vec<CompletionColumn>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionColumn {
    pub name: String,
    pub type_name: String,
}

/// One of the functions with this name.
#[derive(Debug, Serialize)]
pub struct CompletionFunction {
    pub name: String,
    pub arguments: String,
    /// Absent for procedures.
    pub returns: Option<String>,
}

pub async fn completion(client: &Client, schema: &str) -> Result<Completion, PgFail> {
    let tables = "
        SELECT c.relname::text, c.relkind::text,
               ARRAY(SELECT a.attname::text FROM pg_catalog.pg_attribute a
                     WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
                     ORDER BY a.attnum),
               ARRAY(SELECT pg_catalog.format_type(a.atttypid, a.atttypmod)
                     FROM pg_catalog.pg_attribute a
                     WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
                     ORDER BY a.attnum)
        FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'f', 'v', 'm')
        ORDER BY 1";
    // Leaves out what is not meant to be called: operators, input and output, and triggers.
    let functions = "
        SELECT DISTINCT ON (p.proname) p.proname::text,
               pg_catalog.pg_get_function_arguments(p.oid),
               CASE WHEN p.prokind <> 'p' THEN pg_catalog.pg_get_function_result(p.oid) END
        FROM pg_catalog.pg_proc p
        JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
        WHERE n.nspname = $1
          AND NOT EXISTS (SELECT FROM pg_catalog.unnest(p.proargtypes) AS a(type)
                          WHERE pg_catalog.format_type(a.type, NULL) IN ('internal', 'cstring'))
          AND pg_catalog.format_type(p.prorettype, NULL)
              !~ '^(internal|cstring|trigger|event_trigger|.*_handler)$'
          AND NOT EXISTS (SELECT FROM pg_catalog.pg_operator o WHERE o.oprcode = p.oid)
        ORDER BY p.proname, p.pronargs, p.oid";
    let params: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 1] = [(&schema, Type::NAME)];
    let (tables, functions) = tokio::try_join!(
        client.query_typed(tables, &params),
        client.query_typed(functions, &params)
    )?;
    let table = |row: &Row| {
        let names: Vec<String> = row.get(2);
        let types: Vec<String> = row.get(3);
        let columns = names.into_iter().zip(types);
        CompletionTable {
            name: row.get(0),
            kind: kind_name(row.get(1)),
            columns: columns
                .map(|(name, type_name)| CompletionColumn { name, type_name })
                .collect(),
        }
    };
    let function = |row: &Row| CompletionFunction {
        name: row.get(0),
        arguments: row.get(1),
        returns: row.get(2),
    };
    Ok(Completion {
        tables: tables.iter().map(table).collect(),
        functions: functions.iter().map(function).collect(),
    })
}

/// What editing a table's rows needs to know.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableMeta {
    pub oid: u32,
    pub schema: String,
    pub name: String,
    pub kind: &'static str,
    pub columns: Vec<ColumnMeta>,
    /// In key order. Empty when there is no primary key.
    pub primary_key: Vec<String>,
    /// The tables that hold its rows, by their oids, as far as the user may name them: the table itself,
    /// and its partitions or all that inherit from it. Empty when it holds all of them itself.
    #[serde(skip)]
    pub holders: BTreeMap<u32, Name>,
    /// Whether two rows can have the same key, because a table that inherits has no key of its own.
    /// Partitions share the key of their table.
    #[serde(skip)]
    pub twins: bool,
}

/// The schema and the name of a table.
pub type Name = (String, String);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnMeta {
    pub name: String,
    pub type_name: String,
    pub nullable: bool,
    pub default: Option<String>,
    /// False for columns that Postgres always fills in itself.
    pub writable: bool,
    /// Whether Postgres makes another value for each row that has none.
    pub made: bool,
    /// Whether Postgres counts up when there is no value.
    #[serde(skip)]
    pub identity: bool,
    #[serde(skip)]
    pub fill: Option<Fill>,
}

pub async fn table_meta(client: &Client, schema: &str, table: &str) -> Result<TableMeta, PgFail> {
    let sql = "
        SELECT c.oid, c.relkind::text,
               ARRAY(SELECT a.attname::text
                     FROM pg_catalog.pg_index i,
                          pg_catalog.unnest(i.indkey) WITH ORDINALITY AS k(attnum, place)
                     JOIN pg_catalog.pg_attribute a ON a.attnum = k.attnum
                     WHERE i.indrelid = c.oid AND i.indisprimary AND a.attrelid = c.oid
                       AND k.place <= i.indnkeyatts
                     ORDER BY k.place),
               EXISTS (SELECT FROM pg_catalog.pg_inherits WHERE inhparent = c.oid)
        FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('r', 'p', 'f', 'v', 'm')";
    let rows = client.query_typed(sql, &[(&schema, Type::NAME), (&table, Type::NAME)]).await?;
    let Some(row) = rows.first() else {
        let message = format!("The table {schema}.{table} was not found.");
        return Err(PgFail::new(FailKind::Rejected, message));
    };
    let oid = row.get(0);
    let columns = columns(client, oid).await?;
    let meta = |column: Column| ColumnMeta {
        writable: column.generated.is_empty() && column.identity != "a",
        identity: !column.identity.is_empty(),
        made: !column.identity.is_empty() || column.volatile,
        fill: match (column.identity.as_str(), column.sequence) {
            _ if !column.generated.is_empty() => Some(Fill::Generated),
            ("a", _) => Some(Fill::Identity),
            ("d", _) | (_, Some(_)) => Some(Fill::Sequence),
            _ => None,
        },
        name: column.name,
        type_name: column.type_name,
        nullable: column.nullable,
        default: column.default,
    };
    Ok(TableMeta {
        oid,
        schema: schema.to_owned(),
        name: table.to_owned(),
        kind: kind_name(row.get(1)),
        primary_key: row.get(2),
        holders: if row.get(3) { holders(client, oid).await? } else { BTreeMap::new() },
        twins: row.get(3) && row.get::<_, &str>(1) == "r",
        columns: columns.into_iter().map(meta).collect(),
    })
}

/// A table and all below it, which are its partitions or inherit from it. Leaves out those in schemas
/// that the user may not use.
async fn holders(client: &Client, oid: u32) -> Result<BTreeMap<u32, Name>, PgFail> {
    let sql = "
        WITH RECURSIVE holder(id) AS (
            SELECT $1
            UNION SELECT i.inhrelid FROM pg_catalog.pg_inherits i JOIN holder ON i.inhparent = holder.id)
        SELECT c.oid, n.nspname::text, c.relname::text
        FROM holder
        JOIN pg_catalog.pg_class c ON c.oid = holder.id
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE pg_catalog.has_schema_privilege(n.oid, 'USAGE')";
    let rows = client.query_typed(sql, &[(&oid, Type::OID)]).await?;
    Ok(rows.iter().map(|row| (row.get(0), (row.get(1), row.get(2)))).collect())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Details {
    pub oid: u32,
    pub schema: String,
    pub name: String,
    pub kind: &'static str,
    pub comment: Option<String>,
    pub owner: String,
    /// About how many rows it has, once Postgres has counted.
    pub estimate: Option<i64>,
    /// The size on disk with its indexes. Only for what stores rows.
    pub total_bytes: Option<i64>,
    pub index_bytes: Option<i64>,
    pub columns: Vec<Column>,
    pub indexes: Vec<Index>,
    pub constraints: Vec<Constraint>,
    pub triggers: Vec<Trigger>,
    /// Absent for the few kinds that Postgres cannot describe.
    pub ddl: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Column {
    pub name: String,
    pub type_name: String,
    pub nullable: bool,
    /// The default, or how the column is generated.
    pub default: Option<String>,
    pub comment: Option<String>,
    /// `a` for always, `d` for by default, or empty.
    pub identity: String,
    /// `s` for stored, `v` for virtual, or empty.
    pub generated: String,
    #[serde(skip)]
    pub quoted: String,
    #[serde(skip)]
    pub collation: Option<String>,
    /// Whether the column is declared here and not only inherited.
    #[serde(skip)]
    pub local: bool,
    /// The sequence that belongs to this column.
    #[serde(skip)]
    pub sequence: Option<u32>,
    /// Whether its default, or else that of its domain, calls a function that can give another value each time.
    #[serde(skip)]
    pub volatile: bool,
}

#[derive(Debug, Serialize)]
pub struct Index {
    pub name: String,
    pub definition: String,
    /// Whether another statement creates it: a constraint, or the parent table's index.
    #[serde(skip)]
    pub implied: bool,
}

#[derive(Debug, Serialize)]
pub struct Constraint {
    pub name: String,
    pub kind: &'static str,
    pub definition: String,
    #[serde(skip)]
    pub quoted: String,
    #[serde(skip)]
    pub local: bool,
}

#[derive(Debug, Serialize)]
pub struct Trigger {
    pub name: String,
    pub definition: String,
    #[serde(skip)]
    pub local: bool,
}

pub(super) async fn columns(client: &Client, relation: u32) -> Result<Vec<Column>, PgFail> {
    let sql = "
        SELECT a.attname::text, pg_catalog.format_type(a.atttypid, a.atttypmod), NOT a.attnotnull,
               pg_catalog.pg_get_expr(d.adbin, d.adrelid),
               pg_catalog.col_description(a.attrelid, a.attnum),
               a.attidentity::text, a.attgenerated::text, pg_catalog.quote_ident(a.attname),
               CASE WHEN a.attcollation <> t.typcollation THEN
                   (SELECT pg_catalog.format('%I.%I', n.nspname, o.collname)
                    FROM pg_catalog.pg_collation o
                    JOIN pg_catalog.pg_namespace n ON n.oid = o.collnamespace
                    WHERE o.oid = a.attcollation) END,
               a.attislocal,
               (SELECT s.objid FROM pg_catalog.pg_depend s
                JOIN pg_catalog.pg_class c ON c.oid = s.objid AND c.relkind = 'S'
                WHERE s.classid = 'pg_catalog.pg_class'::pg_catalog.regclass
                  AND s.refclassid = 'pg_catalog.pg_class'::pg_catalog.regclass
                  AND s.refobjid = a.attrelid AND s.refobjsubid = a.attnum
                  AND s.deptype IN ('a', 'i')
                ORDER BY s.deptype DESC, s.objid LIMIT 1),
               a.attgenerated = '' AND EXISTS (
                   SELECT FROM pg_catalog.regexp_matches(
                       coalesce(d.adbin, t.typdefaultbin)::pg_catalog.text, ':(?:op)?funcid ([0-9]+)', 'g') AS f(id)
                   JOIN pg_catalog.pg_proc p ON p.oid = f.id[1]::pg_catalog.oid
                   WHERE p.provolatile = 'v'
                     -- They repeat what nextval gave before.
                     AND NOT (p.pronamespace = 'pg_catalog'::pg_catalog.regnamespace
                              AND p.proname IN ('currval', 'lastval')))
        FROM pg_catalog.pg_attribute a
        JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
        LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
        WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped
        ORDER BY a.attnum";
    let rows = client.query_typed(sql, &[(&relation, Type::OID)]).await?;
    let column = |row: &Row| Column {
        name: row.get(0),
        type_name: row.get(1),
        nullable: row.get(2),
        default: row.get(3),
        comment: row.get(4),
        identity: row.get(5),
        generated: row.get(6),
        quoted: row.get(7),
        collation: row.get(8),
        local: row.get(9),
        sequence: row.get(10),
        volatile: row.get(11),
    };
    Ok(rows.iter().map(column).collect())
}

async fn indexes(client: &Client, relation: u32) -> Result<Vec<Index>, PgFail> {
    let sql = "
        SELECT c.relname::text, pg_catalog.pg_get_indexdef(c.oid),
               c.relispartition OR EXISTS (SELECT FROM pg_catalog.pg_constraint o
                   WHERE o.conindid = c.oid AND o.conrelid = i.indrelid
                     AND o.contype IN ('p', 'u', 'x'))
        FROM pg_catalog.pg_index i
        JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
        WHERE i.indrelid = $1
        ORDER BY NOT i.indisprimary, 1";
    let rows = client.query_typed(sql, &[(&relation, Type::OID)]).await?;
    let index = |row: &Row| Index { name: row.get(0), definition: row.get(1), implied: row.get(2) };
    Ok(rows.iter().map(index).collect())
}

async fn constraints(client: &Client, relation: u32) -> Result<Vec<Constraint>, PgFail> {
    // NOT NULL is shown with its column. Newer versions also list it here, as 'n'.
    let sql = "
        SELECT conname::text, contype::text, pg_catalog.pg_get_constraintdef(oid, true),
               pg_catalog.quote_ident(conname), conislocal AND conparentid = 0
        FROM pg_catalog.pg_constraint
        WHERE conrelid = $1 AND contype IN ('p', 'u', 'f', 'c', 'x')
        ORDER BY pg_catalog.strpos('pufcx', contype::text), conname";
    let rows = client.query_typed(sql, &[(&relation, Type::OID)]).await?;
    let constraint = |row: &Row| Constraint {
        name: row.get(0),
        kind: match row.get(1) {
            "p" => "primary key",
            "u" => "unique",
            "f" => "foreign key",
            "x" => "exclusion",
            _ => "check",
        },
        definition: row.get(2),
        quoted: row.get(3),
        local: row.get(4),
    };
    Ok(rows.iter().map(constraint).collect())
}

async fn triggers(client: &Client, relation: u32) -> Result<Vec<Trigger>, PgFail> {
    let sql = "
        SELECT tgname::text, pg_catalog.pg_get_triggerdef(oid), tgparentid = 0
        FROM pg_catalog.pg_trigger
        WHERE tgrelid = $1 AND NOT tgisinternal
        ORDER BY tgname";
    let rows = client.query_typed(sql, &[(&relation, Type::OID)]).await?;
    let trigger =
        |row: &Row| Trigger { name: row.get(0), definition: row.get(1), local: row.get(2) };
    Ok(rows.iter().map(trigger).collect())
}

/// Describes one object. `None` means it no longer exists.
pub async fn details(client: &Client, class: Class, oid: u32) -> Result<Option<Details>, PgFail> {
    let (table, owner) = match class {
        Class::Relation => ("pg_class", "relowner"),
        Class::Function => ("pg_proc", "proowner"),
        Class::Type => ("pg_type", "typowner"),
    };
    let sql = format!(
        "SELECT schema, name, kind, pg_catalog.obj_description(oid, '{table}'),
                pg_catalog.format('%I.%I', schema, name), arguments,
                (SELECT pg_catalog.pg_get_userbyid({owner})::text FROM pg_catalog.{table}
                 WHERE oid = $1), estimate
         FROM ({OBJECTS}) o
         WHERE oid = $1 AND {}",
        in_class(class)
    );
    let rows = client.query_typed(&sql, &[(&oid, Type::OID)]).await?;
    let Some(row) = rows.first() else { return Ok(None) };
    let mut found = Details {
        oid,
        schema: row.get(0),
        name: row.get(1),
        kind: kind_name(row.get(2)),
        comment: row.get(3),
        owner: row.get(6),
        estimate: row.get(7),
        total_bytes: None,
        index_bytes: None,
        columns: Vec::new(),
        indexes: Vec::new(),
        constraints: Vec::new(),
        triggers: Vec::new(),
        ddl: None,
    };
    let quoted: String = row.get(4);
    if class == Class::Relation && found.kind != "sequence" {
        (found.columns, found.indexes, found.constraints, found.triggers) = tokio::try_join!(
            columns(client, oid),
            indexes(client, oid),
            constraints(client, oid),
            triggers(client, oid),
        )?;
    }
    if ["table", "materialized view"].contains(&found.kind) {
        let sql = "SELECT pg_catalog.pg_total_relation_size($1::oid),
                          pg_catalog.pg_indexes_size($1::oid)";
        if let Some(row) = client.query_typed(sql, &[(&oid, Type::OID)]).await?.first() {
            (found.total_bytes, found.index_bytes) = (row.get(0), row.get(1));
        }
    }
    found.ddl = match class {
        Class::Relation if found.kind == "sequence" => {
            Some(ddl::sequence(client, oid, &quoted).await?)
        }
        Class::Relation if found.kind.ends_with("view") => {
            Some(ddl::view(client, &found, &quoted).await?)
        }
        Class::Relation => Some(ddl::table(client, &found, &quoted).await?),
        Class::Function => ddl::function(client, &found).await?,
        Class::Type => ddl::type_(client, oid, &quoted).await?,
    };
    if let (Some(ddl), Some(comment)) = (&mut found.ddl, &found.comment) {
        let target = match row.get::<_, Option<String>>(5) {
            Some(arguments) => format!("{quoted}({arguments})"),
            None => quoted,
        };
        ddl.push_str(&ddl::comment(&found.kind.to_uppercase(), &target, comment));
    }
    Ok(Some(found))
}
