//! Reading and changing the rows of one table.

use super::{
    catalog::{ColumnMeta, TableMeta},
    ddl::literal,
    event::{FailKind, PgFail},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// A quoted name. Always quoting avoids a list of reserved words.
pub fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub(super) fn target(meta: &TableMeta) -> String {
    format!("{}.{}", quote(&meta.schema), quote(&meta.name))
}

/// Why rows cannot be edited, or `None` when they can.
pub fn not_editable(meta: &TableMeta, read_only: bool) -> Option<String> {
    if read_only {
        return Some("This connection is read-only.".into());
    }
    if meta.kind != "table" {
        return Some(format!("Rows of a {} cannot be edited here.", meta.kind));
    }
    if meta.primary_key.is_empty() {
        return Some("This table has no primary key, so its rows cannot be told apart.".into());
    }
    None
}

#[derive(Debug, Clone, Deserialize)]
pub struct Sort {
    pub column: String,
    pub descending: bool,
}

/// The query behind a table tab. When `editable`, a last column holds each row's version: see `Version`.
pub fn select_sql(
    meta: &TableMeta,
    editable: bool,
    filter: Option<&str>,
    sort: Option<&Sort>,
) -> Result<String, String> {
    let mut columns: Vec<String> = meta.columns.iter().map(|c| quote(&c.name)).collect();
    if editable {
        // The table cannot have a column of this name, so nothing else is meant when it is sorted.
        columns
            .push(format!("xmin::text || ' ' || tableoid || ' ' || ctid || ' ' || {FILE} AS xmin"));
    }
    let mut sql = format!("SELECT {} FROM {}", columns.join(", "), target(meta));
    if let Some(filter) = filter.filter(|text| !text.trim().is_empty()) {
        // The line break ends a trailing comment.
        sql.push_str(&format!(" WHERE ({filter}\n)"));
    }
    let mut order = Vec::new();
    if let Some(sort) = sort {
        let column = find(meta, &sort.column)?;
        order.push(quote(&column.name) + if sort.descending { " DESC" } else { "" });
    }
    let key = meta.primary_key.iter().filter(|name| sort.is_none_or(|s| s.column != **name));
    order.extend(key.map(|name| quote(name)));
    if meta.twins && !meta.primary_key.is_empty() {
        order.push("tableoid".into());
    }
    if !order.is_empty() {
        sql.push_str(&format!(" ORDER BY {}", order.join(", ")));
    }
    Ok(sql)
}

/// One staged change. `key` holds the original primary key, in key order, and `xmin` the row's version as
/// it was read: see `Version`.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Change {
    Update { key: Vec<String>, xmin: String, set: BTreeMap<String, Option<String>> },
    Insert { values: BTreeMap<String, Option<String>> },
    Delete { key: Vec<String>, xmin: String },
}

pub(super) fn find<'a>(meta: &'a TableMeta, name: &str) -> Result<&'a ColumnMeta, String> {
    let found = meta.columns.iter().find(|column| column.name == name);
    found.ok_or_else(|| format!("The table has no column {name}."))
}

/// What applies changes.
#[derive(Debug, Default)]
pub struct EditSql {
    /// One for each change, as they are reviewed.
    pub statements: Vec<String>,
    /// Gives the number of the first change to a row whose table was written anew since it was read, or
    /// whose table has lost its name to another.
    ///
    /// It must run after the statements and in their transaction. Each has locked the table that it has
    /// written by then, and nobody can write that anew or rename it before the transaction ends. Locking it
    /// before would need more rights than changing a column does.
    pub rewritten: Option<String>,
}

pub fn edit_sql(meta: &TableMeta, changes: &[Change]) -> Result<EditSql, String> {
    if changes.is_empty() {
        return Err("There are no changes.".into());
    }
    let statements =
        changes.iter().map(|change| statement(meta, change)).collect::<Result<_, _>>()?;
    Ok(EditSql { statements, rewritten: rewritten(meta, changes)? })
}

fn rewritten(meta: &TableMeta, changes: &[Change]) -> Result<Option<String>, String> {
    let mut files = BTreeMap::new();
    for (index, change) in changes.iter().enumerate() {
        if let Change::Update { xmin, .. } | Change::Delete { xmin, .. } = change {
            let version = Version::read(xmin)?;
            files.entry((version.table, version.file)).or_insert(index);
        }
    }
    let files: Vec<String> = files
        .iter()
        .map(|((table, file), index)| {
            let name = holder(meta, *table).map_or("NULL".into(), |name| literal(&name));
            format!("({index}, '{table}'::oid, '{file}'::oid, {name})")
        })
        .collect();
    Ok((!files.is_empty()).then(|| {
        format!(
            "SELECT index FROM (VALUES {}) AS read(index, tableoid, file, name) WHERE {FILE} <> file \
             OR pg_catalog.to_regclass({}) IS DISTINCT FROM '{}'::oid \
             OR (name IS NOT NULL AND pg_catalog.to_regclass(name) IS DISTINCT FROM tableoid) \
             ORDER BY index LIMIT 1",
            files.join(", "),
            literal(&target(meta)),
            meta.oid
        )
    }))
}

/// Stands for a list of texts, such as statements, so that they need not be sent back. No two lists
/// share one.
pub fn digest(texts: &[String]) -> String {
    let mut hash = Sha256::new();
    for text in texts {
        // Otherwise the end of one could as well be the beginning of the next.
        hash.update((text.len() as u64).to_le_bytes());
        hash.update(text);
    }
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

fn statement(meta: &TableMeta, change: &Change) -> Result<String, String> {
    let table = target(meta);
    Ok(match change {
        Change::Update { key, xmin, set } => {
            if set.is_empty() {
                return Err("A changed row has no new values.".into());
            }
            let set = assignments(meta, set)?;
            let set: Vec<String> = set.iter().map(|(name, v)| format!("{name} = {v}")).collect();
            format!("UPDATE {table} SET {} WHERE {}", set.join(", "), same_row(meta, key, xmin)?)
        }
        Change::Insert { values } if values.is_empty() => {
            format!("INSERT INTO {table} DEFAULT VALUES")
        }
        Change::Insert { values } => {
            let (names, values): (Vec<_>, Vec<_>) = assignments(meta, values)?.into_iter().unzip();
            format!("INSERT INTO {table} ({}) VALUES ({})", names.join(", "), values.join(", "))
        }
        Change::Delete { key, xmin } => {
            format!("DELETE FROM {table} WHERE {}", same_row(meta, key, xmin)?)
        }
    })
}

/// Quoted names and values, in the table's column order.
fn assignments(
    meta: &TableMeta,
    values: &BTreeMap<String, Option<String>>,
) -> Result<Vec<(String, String)>, String> {
    for name in values.keys() {
        if !find(meta, name)?.writable {
            return Err(format!("Postgres sets the column {name} itself."));
        }
    }
    let value = |column: &ColumnMeta| {
        let value = values.get(&column.name)?;
        Some((quote(&column.name), value.as_deref().map_or("NULL".into(), literal)))
    };
    Ok(meta.columns.iter().filter_map(value).collect())
}

/// The file that a table is in. It is another one whenever the table is written anew, such as by
/// `VACUUM FULL`, `CLUSTER` or `TRUNCATE`. Foreign tables have none, which is 0 here.
const FILE: &str = "coalesce(pg_catalog.pg_relation_filenode(tableoid), 0)";

/// What makes a row that was read the only one: the transaction that wrote it, the table that holds it,
/// and its place in the file of that table. The key alone does not. Its text can stand for another value
/// than the one it was written from, such as a rounded float, and rows that were written together share
/// their `xmin`.
struct Version<'a> {
    xmin: &'a str,
    table: u32,
    ctid: &'a str,
    file: u32,
}

impl Version<'_> {
    fn read(text: &str) -> Result<Version<'_>, String> {
        let mut parts = text.split(' ');
        let mut read = || {
            let (xmin, table) = (parts.next()?, parts.next()?.parse().ok()?);
            Some(Version { xmin, table, ctid: parts.next()?, file: parts.next()?.parse().ok()? })
        };
        // The page can be older than the server.
        read().ok_or_else(|| "These rows were read by an older Rustgres. Reload the page.".into())
    }

    /// Matches the row only while it is unchanged, and where it was. The file is not in it, because people
    /// read this: see `EditSql::rewritten`.
    fn condition(&self, meta: &TableMeta) -> String {
        let table = match holder(meta, self.table) {
            Some(name) => format!("tableoid = {}::regclass AND ", literal(&name)),
            None if self.table == meta.oid => String::new(),
            None => format!("tableoid = '{}' AND ", self.table),
        };
        format!("{table}ctid = {} AND xmin = {}", literal(self.ctid), literal(self.xmin))
    }
}

/// The name of a table that holds rows of this one, where a statement has to say which.
fn holder(meta: &TableMeta, table: u32) -> Option<String> {
    meta.holders.get(&table).map(|(schema, name)| format!("{}.{}", quote(schema), quote(name)))
}

/// Matches the key as it was shown.
fn same_key(meta: &TableMeta, key: &[String]) -> Result<String, String> {
    if key.is_empty() || key.len() != meta.primary_key.len() {
        return Err("The table's primary key has changed. Reload the table.".into());
    }
    let parts = meta.primary_key.iter().zip(key);
    let parts: Vec<String> =
        parts.map(|(name, value)| format!("{} = {}", quote(name), literal(value))).collect();
    Ok(parts.join(" AND "))
}

fn same_row(meta: &TableMeta, key: &[String], version: &str) -> Result<String, String> {
    let version = Version::read(version)?;
    if version.file == 0 {
        // It has no `xmin`, so nothing would tell whether it is still the same.
        return Err("A row that is in a foreign table cannot be edited here.".into());
    }
    Ok(format!("{} AND {}", same_key(meta, key)?, version.condition(meta)))
}

/// A query that finds the row of a change only when Postgres reads its key as another value than the one
/// it was written from.
pub fn misread(meta: &TableMeta, change: &Change) -> Option<String> {
    let (Change::Update { key, xmin, .. } | Change::Delete { key, xmin }) = change else {
        return None;
    };
    let version = Version::read(xmin).ok()?;
    let place = version.condition(meta);
    // As it is shown, which a cast to text is not for every type.
    let shown = meta.primary_key.iter().zip(key);
    let shown: Vec<String> = shown
        .map(|(name, value)| format!("pg_catalog.concat({}) = {}", quote(name), literal(value)))
        .collect();
    Some(format!(
        "SELECT 1 FROM {} WHERE {place} AND {FILE} = {} AND {} AND ({}) IS NOT TRUE",
        target(meta),
        version.file,
        shown.join(" AND "),
        same_key(meta, key).ok()?
    ))
}

/// Why changes were not applied, as far as anybody can know.
#[derive(Debug)]
pub enum ApplyFail {
    /// Nothing was applied, because the row was not found as it was read.
    Conflict { index: usize },
    /// Nothing was applied. `index` is there only when that statement is at fault.
    Error { index: Option<usize>, error: Box<PgFail> },
    /// The connection was lost during `COMMIT`.
    Unknown { error: Box<PgFail> },
}

impl ApplyFail {
    pub(super) fn error(index: Option<usize>, error: PgFail) -> ApplyFail {
        match error.kind {
            FailKind::Cancelled => ApplyFail::stopped(),
            // A connection breaks for reasons of its own.
            FailKind::Connection => ApplyFail::Error { index: None, error: Box::new(error) },
            _ => ApplyFail::Error { index, error: Box::new(error) },
        }
    }

    pub(super) fn stopped() -> ApplyFail {
        let error = PgFail::new(FailKind::Cancelled, "Stopped. Nothing was applied.");
        ApplyFail::Error { index: None, error: Box::new(error) }
    }
}
