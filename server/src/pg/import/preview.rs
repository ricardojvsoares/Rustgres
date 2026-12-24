//! Tells what an import would do with the first rows of a file, before it begins.

use super::{
    Existing, Import, ImportFail, Mapped, Problem, Request, STAGE, Target,
    check::{Check, Columns, texts},
    existing::{State, affected},
    record,
};
use crate::{
    import::{Format, shorten},
    pg::catalog::{self, ColumnMeta},
};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio_postgres::Client;

/// Nobody waits longer for a preview.
const PATIENCE: Duration = Duration::from_secs(10);
/// The most warnings of one preview. A hundred rows can have sixteen times as many wrong values.
const MAX_WARNINGS: usize = 10_000;

/// Where the rows of a preview would go.
#[derive(Debug, Clone, Deserialize)]
pub struct Into {
    schema: String,
    table: String,
    columns: Vec<Mapped>,
    /// Whether the import would create the table. A preview does not.
    #[serde(default)]
    create: bool,
    /// The choice of the user, when there is one already.
    #[serde(default)]
    existing: Existing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// The import would stop at this value, or skip its row.
    Invalid,
    /// Postgres would store another value.
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Warning {
    row: u64,
    /// The name in the file.
    column: String,
    kind: Kind,
    message: String,
}

/// Finds the values in the first `rows` rows of `text` that an import would refuse or change.
/// `last` says whether the file ends there. The rows go the way of an import, which then is undone.
///
/// Also returns why the import would not begin, and why not all warnings are there.
pub async fn warnings(
    config: &super::ConnConfig,
    into: Into,
    format: Format,
    (text, last): (&[u8], bool),
    rows: u64,
) -> Result<(Vec<Warning>, Option<String>), ImportFail> {
    let Into { schema, table, columns, create, existing } = into;
    let request = Request {
        schema,
        table,
        create,
        format,
        columns,
        seen: Vec::new(),
        existing,
        skip_invalid: true,
    };
    let work = async {
        let (import, lacks) = Import::open(config, request, true).await?;
        let (warnings, many) = import.warnings(text, last, rows).await?;
        let reasons: Vec<String> = lacks.into_iter().chain(many).collect();
        Ok((warnings, (!reasons.is_empty()).then(|| reasons.join(" "))))
    };
    match tokio::time::timeout(PATIENCE, work).await {
        Ok(found) => found,
        Err(_) => Err(ImportFail::Refused(format!(
            "Postgres needed more than {} seconds.",
            PATIENCE.as_secs()
        ))),
    }
}

impl Import {
    async fn warnings(
        &self,
        text: &[u8],
        last: bool,
        rows: u64,
    ) -> Result<(Vec<Warning>, Option<String>), ImportFail> {
        // Whatever happens, this is never committed.
        let mut open = self.stage.lock().await.take()?;
        // Postgres does not notice at once that nobody waits any more.
        let limit = format!("SET LOCAL statement_timeout = {}", PATIENCE.as_millis());
        self.step(open.client.batch_execute(&limit)).await?;
        for part in [Some(text)].into_iter().chain(last.then_some(None)) {
            match self.copy(&mut open, part).await {
                // The preview shows this and the rows before it.
                Err(ImportFail::Broken(_)) => break,
                done => done?,
            }
        }
        let super::Open { client, rows: mut read, layout, quick, .. } = *open;
        let rest =
            format!("DELETE FROM {STAGE} AS i WHERE i.\"row\" OPERATOR(pg_catalog.>) {rows}");
        self.step(client.batch_execute(&rest)).await?;

        // One more tells that there are more.
        read.limit = MAX_WARNINGS + 1;
        self.check(&client, &mut read, &layout.types, quick, true).await?;
        // The values of the other rows can be read. In an invalid row nothing would be rounded.
        let columns = columns(&read.targets);
        let changed = match rounded(&columns) {
            Some(check) => self.find(&client, &columns, &check, MAX_WARNINGS + 1).await?.1,
            None => Vec::new(),
        };

        let warning = |kind: Kind| {
            let targets = &read.targets;
            move |problem: Problem| {
                // The preview says itself what is wrong with a row as a whole.
                let column = problem.column?;
                let target = targets.iter().find(|target| shorten(&target.from) == column)?;
                let (row, message) = (problem.row, problem.message);
                Some((target.place, Warning { row, column: target.from.clone(), kind, message }))
            }
        };
        let invalid = read.problems.first.into_iter().filter(|problem| problem.row <= rows);
        let invalid = invalid.filter_map(warning(Kind::Invalid));
        let changed = changed.into_iter().filter_map(warning(Kind::Changed));
        let mut warnings: Vec<_> = invalid.chain(changed).collect();
        warnings.sort_by_key(|(place, warning)| (warning.row, *place));
        let reason = (warnings.len() > MAX_WARNINGS)
            .then(|| "More than 10,000 values do not fit. The first ones are shown.".to_owned());
        warnings.truncate(MAX_WARNINGS);
        Ok((warnings.into_iter().map(|(_, warning)| warning).collect(), reason))
    }
}

/// The columns with their names in the temporary table.
fn columns(targets: &[Target]) -> Vec<(String, &Target)> {
    (1..).zip(targets).map(|(n, target)| (format!("c{n}"), target)).collect()
}

/// How to find the numbers that have more decimals than their column keeps. Nothing when no column
/// has numbers with decimals.
fn rounded(columns: &Columns) -> Option<Check> {
    let message = |(column, target): &(String, &Target)| {
        let Some(unrounded) = target.unrounded else { return "NULL".to_owned() };
        // Alone, so that a NULL that another type refuses is not in the way.
        let data = format!("pg_catalog.json_build_object('v', t.{column})");
        let read = |name: &str, kind: &str| record(&data, name, [("v".into(), kind)].into_iter());
        format!(
            "CASE WHEN t.{column} IS NOT NULL THEN
                 (SELECT pg_catalog.format('Will be rounded to %s.', r.v)
                  FROM {} CROSS JOIN LATERAL {}
                  WHERE r.v::{unrounded} OPERATOR(pg_catalog.<>) g.v) END",
            read("r", &target.exact_type),
            read("g", unrounded)
        )
    };
    let messages: Vec<String> = columns.iter().map(message).collect();
    let any = messages.iter().filter(|message| *message != "NULL");
    let any: Vec<String> = any.map(|message| format!("{message} IS NOT NULL")).collect();
    (!any.is_empty()).then(|| Check {
        values: texts("i.data", columns),
        invalid: any.join(" OR "),
        messages,
    })
}

/// What an import can do with a table.
#[derive(Debug, Serialize)]
pub struct Described {
    columns: Vec<Column>,
    keys: Vec<super::existing::Key>,
    /// Why nothing can be imported.
    reason: Option<String>,
    /// The other tables whose rows change when this one is replaced.
    affects: Vec<super::existing::Affected>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Column {
    name: String,
    type_name: String,
    /// False when Postgres always sets it.
    writable: bool,
    /// Whether every new row needs a value for it.
    required: bool,
}

/// Describes a table for the screen. Needs an empty search path.
pub async fn target(
    client: &Client,
    schema: &str,
    table: &str,
    read_only: bool,
) -> Result<Described, ImportFail> {
    let meta = catalog::table_meta(client, schema, table).await?;
    let state = State::read(client, meta.oid).await?;
    let affects = affected(client, meta.oid).await?;
    let reason = if meta.kind != "table" {
        Some(super::no_table(meta.kind))
    } else if read_only {
        Some(super::READ_ONLY.to_owned())
    } else if !state.may_insert {
        Some("This role may not insert into this table.".to_owned())
    } else {
        None
    };
    let column = |column: ColumnMeta| Column {
        required: state.needed.contains(&column.name),
        name: column.name,
        type_name: column.type_name,
        writable: column.writable,
    };
    Ok(Described {
        columns: meta.columns.into_iter().map(column).collect(),
        keys: state.keys,
        reason,
        affects,
    })
}
