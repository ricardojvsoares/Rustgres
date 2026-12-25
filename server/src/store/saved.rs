//! Queries the user keeps by name.

use super::{Result, Store};
use crate::secret::{Secret, reveal};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSavedQuery {
    pub name: String,
    /// Empty when the query is in no folder.
    #[serde(default)]
    pub folder: String,
    pub sql: Secret,
    #[serde(default)]
    pub favorite: bool,
    /// The connection it is meant for. `None` fits any.
    #[serde(default)]
    pub connection_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedQuery {
    pub id: i64,
    pub name: String,
    pub folder: String,
    #[serde(serialize_with = "reveal")]
    pub sql: Secret,
    pub favorite: bool,
    pub connection_id: Option<String>,
    /// Seconds since 1970.
    pub created_at: i64,
    pub updated_at: i64,
}

const COLUMNS: &str = "id, name, folder, sql, favorite, connection_id, created_at, updated_at";

fn saved(row: &Row) -> rusqlite::Result<SavedQuery> {
    Ok(SavedQuery {
        id: row.get(0)?,
        name: row.get(1)?,
        folder: row.get(2)?,
        sql: Secret::new(row.get(3)?),
        favorite: row.get(4)?,
        connection_id: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

impl Store {
    pub fn saved_queries(&self) -> Result<Vec<SavedQuery>> {
        let db = self.db();
        let mut query = db.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM saved_queries
             ORDER BY folder COLLATE NOCASE, name COLLATE NOCASE, id"
        ))?;
        Ok(query.query_map([], saved)?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn create_saved_query(&self, query: &NewSavedQuery) -> Result<SavedQuery> {
        let sql = format!(
            "INSERT INTO saved_queries (name, folder, sql, favorite, connection_id)
             VALUES (?1, ?2, ?3, ?4, ?5) RETURNING {COLUMNS}"
        );
        let NewSavedQuery { name, folder, sql: text, favorite, connection_id } = query;
        let values = params![name, folder, text.expose(), favorite, connection_id];
        Ok(self.db().query_row(&sql, values, saved)?)
    }

    /// Returns `None` when there is no such query.
    pub fn update_saved_query(&self, id: i64, query: &NewSavedQuery) -> Result<Option<SavedQuery>> {
        let sql = format!(
            "UPDATE saved_queries SET name = ?2, folder = ?3, sql = ?4, favorite = ?5,
                                      connection_id = ?6, updated_at = unixepoch()
             WHERE id = ?1 RETURNING {COLUMNS}"
        );
        let NewSavedQuery { name, folder, sql: text, favorite, connection_id } = query;
        let values = params![id, name, folder, text.expose(), favorite, connection_id];
        Ok(self.db().query_row(&sql, values, saved).optional()?)
    }

    /// Returns whether the query existed.
    pub fn delete_saved_query(&self, id: i64) -> Result<bool> {
        Ok(self.db().execute("DELETE FROM saved_queries WHERE id = ?1", [id])? > 0)
    }
}
