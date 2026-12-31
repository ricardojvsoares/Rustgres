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

/// The query behind a table tab. When `editable`, a last column holds each row's version: its `xmin`, and
/// where the row is when tables that inherit from this one could have others with the same key.
pub fn select_sql(
    meta: &TableMeta,
    editable: bool,
    filter: Option<&str>,
    sort: Option<&Sort>,
) -> Result<String, String> {
    let mut columns: Vec<String> = meta.columns.iter().map(|c| quote(&c.name)).collect();
    let twins = !meta.heirs.is_empty();
    if editable {
        // A table that inherits has no key of its own, so even the table and the key are not enough.
        let place = if twins { " || ' ' || tableoid || ' ' || ctid" } else { "" };
        columns.push(format!("xmin::text{place}"));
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
    if twins && !meta.primary_key.is_empty() {
        order.push("tableoid".into());
    }
    if !order.is_empty() {
        sql.push_str(&format!(" ORDER BY {}", order.join(", ")));
    }
    Ok(sql)
}

/// One staged change. `key` holds the original primary key, in key order, and `xmin` the row's version as
/// it was read: see `select_sql`.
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

/// Writes one statement for each change.
pub fn edit_sql(meta: &TableMeta, changes: &[Change]) -> Result<Vec<String>, String> {
    if changes.is_empty() {
        return Err("There are no changes.".into());
    }
    changes.iter().map(|change| statement(meta, change)).collect()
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

/// Matches the row only while it is unchanged since it was read.
fn same_row(meta: &TableMeta, key: &[String], version: &str) -> Result<String, String> {
    if key.is_empty() || key.len() != meta.primary_key.len() {
        return Err("The table's primary key has changed. Reload the table.".into());
    }
    let parts = meta.primary_key.iter().zip(key);
    let mut parts: Vec<String> =
        parts.map(|(name, value)| format!("{} = {}", quote(name), literal(value))).collect();
    let mut version = version.splitn(3, ' ');
    let xmin = version.next().unwrap_or_default();
    if let (Some(table), Some(ctid)) = (version.next(), version.next()) {
        let name = table.parse().ok().and_then(|oid| meta.heirs.get(&oid));
        let table = name.map_or_else(
            || literal(table),
            |(schema, name)| {
                format!("{}::regclass", literal(&format!("{}.{}", quote(schema), quote(name))))
            },
        );
        parts.push(format!("tableoid = {table} AND ctid = {}", literal(ctid)));
    } else if !meta.heirs.is_empty() {
        return Err("Other tables inherit from this one now. Reload the table.".into());
    }
    parts.push(format!("xmin = {}", literal(xmin)));
    Ok(parts.join(" AND "))
}

/// Why changes were not applied, as far as anybody can know.
#[derive(Debug)]
pub enum ApplyFail {
    /// Nothing was applied, because the row was changed or deleted since it was read.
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
