//! What happens to the rows that are in the table already, and the statements that write.

use super::{CHANGED, Import, ImportFail, Layout, Target, insert_sql, unsuitable};
use crate::pg::{catalog::TableMeta, edit};
use serde::Deserialize;
use tokio_postgres::{Client, types::Type};

const SAVEPOINT: &str = "rustgres_state";

/// The choice of the user. Without one, nothing that is there is touched.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(tag = "rows", rename_all = "camelCase")]
pub enum Existing {
    #[default]
    Keep,
    Replace,
}

/// What decides how a table can be written to.
pub(super) struct State {
    may_delete: bool,
    may_read: bool,
    /// Whether the role may not see every row.
    hides_rows: bool,
    /// Whether other tables inherit from it. Their rows are not its own.
    has_heirs: bool,
}

impl State {
    /// Needs an empty search path.
    pub(super) async fn read(client: &Client, table: u32) -> Result<State, tokio_postgres::Error> {
        let sql = "SELECT pg_catalog.has_table_privilege(oid, 'DELETE'),
                          pg_catalog.has_any_column_privilege(oid, 'SELECT'),
                          pg_catalog.row_security_active(oid),
                          relkind <> 'p' AND EXISTS (SELECT FROM pg_catalog.pg_inherits
                                                     WHERE inhparent = c.oid)
                   FROM pg_catalog.pg_class c WHERE oid = $1";
        let rows = client.query_typed(sql, &[(&table, Type::OID)]).await?;
        // A table that is gone allows nothing.
        let is = |column: usize| rows.first().is_some_and(|row| row.get(column));
        Ok(State { may_delete: is(0), may_read: is(1), hides_rows: is(2), has_heirs: is(3) })
    }
}

impl Existing {
    /// Says why this cannot work.
    pub(super) fn check(&self, state: &State) -> Result<(), String> {
        let problem = match self {
            Existing::Keep => return Ok(()),
            Existing::Replace if !state.may_delete => {
                "This role may not delete the rows of this table."
            }
            Existing::Replace if !state.may_read => {
                "This role may not read this table, which is needed to see that no old row is left."
            }
            Existing::Replace if state.hides_rows => {
                "Row security applies to this role in this table. The rows that it hides would \
                 stay, so the table cannot be replaced."
            }
            Existing::Replace => return Ok(()),
        };
        Err(problem.into())
    }

    /// How the transaction begins. With a stricter level it would not see the rows that others
    /// saved while the file was sent, and would leave them behind.
    pub(super) fn begin(&self) -> &'static str {
        match self {
            Existing::Keep => "BEGIN",
            Existing::Replace => "BEGIN ISOLATION LEVEL READ COMMITTED",
        }
    }
}

/// The statements that write to the table.
pub(super) struct Plan {
    existing: Existing,
    table: u32,
    /// Whether the statements leave the tables alone that inherit from this one.
    only: bool,
    lock: String,
    delete: String,
    /// Tells whether a row was not deleted.
    left: String,
    insert: String,
}

/// What became of the rows.
#[derive(Default)]
pub(super) struct Counts {
    pub(super) inserted: u64,
    pub(super) deleted: u64,
}

impl Plan {
    pub(super) fn new(
        existing: Existing,
        meta: &TableMeta,
        state: &State,
        targets: &[Target],
    ) -> Plan {
        // An INSERT writes to the table itself, so nothing else may be deleted. All rows of a
        // partitioned table are in its partitions.
        let table = match state.has_heirs {
            true => format!("ONLY {}", edit::target(meta)),
            false => edit::target(meta),
        };
        Plan {
            existing,
            table: meta.oid,
            only: state.has_heirs,
            lock: format!("LOCK TABLE {table} IN SHARE ROW EXCLUSIVE MODE"),
            delete: format!("DELETE FROM {table}"),
            left: format!("SELECT EXISTS (SELECT FROM {table})"),
            insert: insert_sql(meta, targets),
        }
    }

    /// Everything that `write` does to the table.
    pub(super) fn sql(&self) -> String {
        let Plan { lock, delete, insert, .. } = self;
        match self.existing {
            Existing::Keep => insert.clone(),
            Existing::Replace => format!("{lock};\n{delete};\n{insert}"),
        }
    }
}

impl Import {
    /// Writes `rows` rows that were checked.
    ///
    /// Until here the import has only the lock of a reader. It takes the strongest one that it
    /// needs first, because two transactions that both raise their lock wait for each other.
    pub(super) async fn write(
        &self,
        client: &Client,
        plan: &Plan,
        layout: &Layout,
        rows: u64,
    ) -> Result<Counts, ImportFail> {
        let mut deleted = 0;
        if plan.existing == Existing::Replace {
            // A file without rows must not empty the table.
            if rows == 0 {
                return Ok(Counts::default());
            }
            deleted = self.delete(client, plan).await?;
        }
        let insert = self.step(client.prepare(&plan.insert)).await.map_err(unsuitable)?;
        // The names of types can change while the values are checked. Here the INSERT knows them.
        self.keep_table(client, layout).await?;
        let inserted = self.step(client.execute(&insert, &[])).await?;
        if plan.existing == Existing::Replace && inserted == 0 {
            let message = "A trigger or rule of the table skipped every row of the file, so \
                           nothing was replaced.";
            return Err(ImportFail::Refused(message.into()));
        }
        Ok(Counts { inserted, deleted })
    }

    /// Deletes all rows, and makes sure that none is left.
    async fn delete(&self, client: &Client, plan: &Plan) -> Result<u64, ImportFail> {
        // Others can read, but nobody can write any more.
        self.step(client.batch_execute(&plan.lock)).await.map_err(unsuitable)?;
        self.keep_state(client, plan).await?;
        let deleted = self.step(client.execute(&plan.delete, &[])).await?;
        let left = self.step(client.query_typed(&plan.left, &[])).await?;
        if left.first().is_none_or(|row| row.get(0)) {
            let message = "A trigger or rule of the table kept rows from being deleted, so nothing \
                           was replaced.";
            return Err(ImportFail::Refused(message.into()));
        }
        Ok(deleted)
    }

    /// Makes sure that the statements still do to the table what they did when they were shown.
    async fn keep_state(&self, client: &Client, plan: &Plan) -> Result<(), ImportFail> {
        // Going back to the savepoint brings back the search path of the role.
        let empty = format!("SAVEPOINT {SAVEPOINT}; SET LOCAL search_path = ''");
        self.step(client.batch_execute(&empty)).await?;
        let state = self.step(State::read(client, plan.table)).await?;
        let back = format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}");
        self.step(client.batch_execute(&back)).await?;
        if let Err(why) = plan.existing.check(&state) {
            return Err(ImportFail::Refused(format!("{CHANGED} ({why})")));
        }
        match state.has_heirs == plan.only {
            true => Ok(()),
            false => Err(ImportFail::Refused(CHANGED.into())),
        }
    }
}
