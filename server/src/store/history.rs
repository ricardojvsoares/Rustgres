//! The statements that ran, and figures worked out from them.

use super::{Result, Store};
use crate::{secret::Secret, sql::mask_secrets};
use rusqlite::{
    Row, params,
    types::{FromSql, FromSqlResult, ValueRef},
};
use serde::{Deserialize, Serialize};

/// Kept for each connection, besides what is pinned.
const KEPT: i64 = 1000;
const STATISTICS_SHOWN: i64 = 200;
const RUNS_SHOWN: i64 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HistoryStatus {
    Ok,
    Failed,
    Cancelled,
}

impl HistoryStatus {
    fn as_str(self) -> &'static str {
        match self {
            HistoryStatus::Ok => "ok",
            HistoryStatus::Failed => "failed",
            HistoryStatus::Cancelled => "cancelled",
        }
    }
}

impl FromSql for HistoryStatus {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Ok(match value.as_str()? {
            "ok" => HistoryStatus::Ok,
            "cancelled" => HistoryStatus::Cancelled,
            _ => HistoryStatus::Failed,
        })
    }
}

#[derive(Debug, Clone)]
pub struct NewHistory {
    pub connection_id: String,
    /// As it ran, so it can hold a password. `add_history` hides that here and in the error.
    pub sql: Secret,
    pub ms: Option<i64>,
    pub rows: Option<i64>,
    /// Whether there were more rows than `rows`.
    pub rows_partial: bool,
    pub status: HistoryStatus,
    pub error: Option<Secret>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryItem {
    pub id: i64,
    pub connection_id: String,
    pub sql: String,
    pub ms: Option<i64>,
    pub rows: Option<i64>,
    pub rows_partial: bool,
    pub status: HistoryStatus,
    pub error: Option<String>,
    /// Seconds since 1970.
    pub at: i64,
    pub pinned: bool,
    /// Whether a password was taken out of the SQL, so that running it would do something else.
    pub masked: bool,
}

const ITEM: &str = "id, connection_id, sql, ms, rows, rows_partial, status, error, at, pinned, masked FROM history";

fn item(row: &Row) -> rusqlite::Result<HistoryItem> {
    Ok(HistoryItem {
        id: row.get(0)?,
        connection_id: row.get(1)?,
        sql: row.get(2)?,
        ms: row.get(3)?,
        rows: row.get(4)?,
        rows_partial: row.get(5)?,
        status: row.get(6)?,
        error: row.get(7)?,
        at: row.get(8)?,
        pinned: row.get(9)?,
        masked: row.get(10)?,
    })
}

#[derive(Debug, Clone)]
pub struct HistoryFilter {
    /// `None` means every connection.
    pub connection_id: Option<String>,
    /// Matches anywhere in the SQL or the error, ignoring ASCII case.
    pub query: String,
    pub status: Option<HistoryStatus>,
    /// Only what is pinned.
    pub pinned: bool,
    /// Only entries older than this one.
    pub before: Option<i64>,
    pub limit: u32,
}

impl Default for HistoryFilter {
    fn default() -> Self {
        HistoryFilter {
            connection_id: None,
            query: String::new(),
            status: None,
            pinned: false,
            before: None,
            limit: 200,
        }
    }
}

/// How often one statement ran, and how long it took when it succeeded.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryStatistics {
    pub sql: String,
    pub runs: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub min_ms: Option<i64>,
    pub average_ms: Option<f64>,
    pub max_ms: Option<i64>,
    pub last_at: i64,
    /// The rows of the last run that succeeded.
    pub last_rows: Option<i64>,
    /// As in [`HistoryItem`].
    pub masked: bool,
}

/// Takes secrets out of an error, in which Postgres may quote part of the statement.
pub(super) fn hide(error: String, secrets: &[String]) -> String {
    secrets.iter().fold(error, |error, secret| error.replace(secret, "***"))
}

impl Store {
    /// Adds a statement, without the passwords in it.
    pub fn add_history(&self, entry: &NewHistory) -> Result<()> {
        let (sql, secrets) = mask_secrets(entry.sql.expose());
        let error = entry.error.as_ref().map(|error| hide(error.expose().clone(), &secrets));
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO history (connection_id, sql, ms, rows, rows_partial, status, error,
                                  masked)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                entry.connection_id,
                sql,
                entry.ms,
                entry.rows,
                entry.rows_partial,
                entry.status.as_str(),
                error,
                !secrets.is_empty()
            ],
        )?;
        tx.execute(
            "DELETE FROM history WHERE connection_id = ?1 AND NOT pinned AND id <= (
                SELECT id FROM history WHERE connection_id = ?1 AND NOT pinned
                ORDER BY id DESC LIMIT 1 OFFSET ?2)",
            params![entry.connection_id, KEPT],
        )?;
        Ok(tx.commit()?)
    }

    /// Newest first.
    pub fn history(&self, filter: &HistoryFilter) -> Result<Vec<HistoryItem>> {
        let db = self.db();
        let mut statement = db.prepare_cached(&format!(
            "SELECT {ITEM}
             WHERE (?1 IS NULL OR connection_id = ?1)
               AND (?2 = '' OR instr(lower(sql), lower(?2)) > 0
                    OR instr(lower(error), lower(?2)) > 0)
               AND (?3 IS NULL OR status = ?3)
               AND (pinned OR NOT ?4)
               AND (?5 IS NULL OR id < ?5)
             ORDER BY id DESC LIMIT ?6"
        ))?;
        let HistoryFilter { connection_id, query, status, pinned, before, limit } = filter;
        let status = status.map(HistoryStatus::as_str);
        let rows = statement
            .query_map(params![connection_id, query, status, pinned, before, limit], item)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Returns whether the entry exists.
    pub fn pin_history(&self, id: i64, pinned: bool) -> Result<bool> {
        let changed = self
            .db()
            .execute("UPDATE history SET pinned = ?2 WHERE id = ?1", params![id, pinned])?;
        Ok(changed > 0)
    }

    /// Returns whether the entry existed.
    pub fn delete_history(&self, id: i64) -> Result<bool> {
        Ok(self.db().execute("DELETE FROM history WHERE id = ?1", [id])? > 0)
    }

    /// Deletes the history of one connection, or of all, and returns how many entries that were.
    pub fn clear_history(&self, connection_id: Option<&str>, pinned: bool) -> Result<usize> {
        Ok(self.db().execute(
            "DELETE FROM history WHERE (?1 IS NULL OR connection_id = ?1) AND (?2 OR NOT pinned)",
            params![connection_id, pinned],
        )?)
    }

    /// The statements that ran, the latest first.
    pub fn statistics(&self, connection_id: &str) -> Result<Vec<QueryStatistics>> {
        let db = self.db();
        let mut statement = db.prepare_cached(
            "SELECT s.sql, runs, succeeded, failed, cancelled, least, average, most, last_at, r.rows,
                    s.masked
             FROM (
                SELECT sql, count(*) AS runs, sum(status = 'ok') AS succeeded,
                       sum(status = 'failed') AS failed, sum(status = 'cancelled') AS cancelled,
                       min(ms) FILTER (WHERE status = 'ok') AS least,
                       avg(ms) FILTER (WHERE status = 'ok') AS average,
                       max(ms) FILTER (WHERE status = 'ok') AS most, max(at) AS last_at,
                       max(id) FILTER (WHERE status = 'ok') AS last_ok, max(id) AS last,
                       max(masked) AS masked
                FROM history WHERE connection_id = ?1 GROUP BY sql
             ) s
             LEFT JOIN history r ON r.id = s.last_ok
             ORDER BY s.last DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![connection_id, STATISTICS_SHOWN], |row| {
            Ok(QueryStatistics {
                sql: row.get(0)?,
                runs: row.get(1)?,
                succeeded: row.get(2)?,
                failed: row.get(3)?,
                cancelled: row.get(4)?,
                min_ms: row.get(5)?,
                average_ms: row.get(6)?,
                max_ms: row.get(7)?,
                last_at: row.get(8)?,
                last_rows: row.get(9)?,
                masked: row.get(10)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The latest runs of one statement, newest first.
    pub fn runs(&self, connection_id: &str, sql: &str) -> Result<Vec<HistoryItem>> {
        let db = self.db();
        let mut statement = db.prepare_cached(&format!(
            "SELECT {ITEM} WHERE connection_id = ?1 AND sql = ?2 ORDER BY id DESC LIMIT ?3"
        ))?;
        // The stored text has its passwords hidden.
        let (sql, _) = mask_secrets(sql);
        let rows = statement.query_map(params![connection_id, sql, RUNS_SHOWN], item)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
