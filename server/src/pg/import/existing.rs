//! What happens to the rows that are in the table already, and the statements that write.

use super::{
    CHANGED, Import, ImportFail, Layout, Problems, Rows, Target, create::Create, insert_sql,
    unsuitable,
};
use crate::pg::{
    catalog::TableMeta,
    edit::{self, quote},
    import::{MAX_PROBLEMS, STAGE, record},
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, error::Error};
use tokio_postgres::{
    Client, Row,
    error::SqlState,
    types::{FromSql, Type, accepts},
};

const SAVEPOINT: &str = "rustgres_state";

/// The choice of the user. Without one, nothing that is there is touched.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(tag = "rows", rename_all = "camelCase")]
pub enum Existing {
    #[default]
    Keep,
    Replace,
    /// `key` holds the columns of a primary key or unique constraint. `update` says whether a row
    /// with the same key is changed or left.
    Match {
        key: Vec<String>,
        update: bool,
    },
}

/// A unique index that `ON CONFLICT` can use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Key {
    pub name: String,
    pub primary: bool,
    /// In the order of the index.
    pub columns: Vec<String>,
    /// What to write after a value of each column, so that it is compared as in the index.
    #[serde(skip)]
    collations: Vec<String>,
    /// Whether NULL is a value like any other.
    #[serde(skip)]
    null_is_equal: bool,
}

/// The unique indexes that can tell whether a row is there already. Needs an empty search path.
async fn keys(client: &Client, table: u32) -> Result<Vec<Key>, tokio_postgres::Error> {
    // An index can compare values with other operators than its type usually does, and then nothing
    // else would find the repeated ones. The strategy 3 of a B-tree is "equal".
    let equal = |class: &str| {
        format!(
            "(SELECT amopopr FROM pg_catalog.pg_amop
              WHERE amopfamily = {class}.opcfamily AND amoplefttype = {class}.opcintype
                AND amoprighttype = {class}.opcintype AND amopstrategy = 3)"
        )
    };
    let sql = format!(
        "SELECT i.relname::text, x.indisprimary, x.indnullsnotdistinct, x.indimmediate,
                ARRAY(SELECT a.attname::text
                      FROM pg_catalog.unnest(x.indkey) WITH ORDINALITY AS k(attnum, place)
                      JOIN pg_catalog.pg_attribute a
                          ON a.attrelid = x.indrelid AND a.attnum = k.attnum
                      WHERE k.place <= x.indnkeyatts ORDER BY k.place),
                ARRAY(SELECT coalesce((SELECT pg_catalog.format(' COLLATE %I.%I', n.nspname,
                                                                c.collname)
                                       FROM pg_catalog.pg_collation c
                                       JOIN pg_catalog.pg_namespace n ON n.oid = c.collnamespace
                                       WHERE c.oid = k.rule), '')
                      FROM pg_catalog.unnest(x.indcollation) WITH ORDINALITY
                          AS k(rule, place)
                      ORDER BY k.place)
         FROM pg_catalog.pg_index x
         JOIN pg_catalog.pg_class i ON i.oid = x.indexrelid
         JOIN pg_catalog.pg_am m ON m.oid = i.relam AND m.amname = 'btree'
         WHERE x.indrelid = $1 AND x.indisunique AND x.indisvalid
           AND x.indpred IS NULL AND x.indexprs IS NULL
           AND NOT EXISTS (
               SELECT FROM pg_catalog.pg_opclass c
               WHERE c.oid = ANY (x.indclass) AND NOT EXISTS (
                   SELECT FROM pg_catalog.pg_opclass d
                   WHERE d.opcdefault AND d.opcmethod = c.opcmethod AND d.opcintype = c.opcintype
                     AND {} = {}))
         ORDER BY NOT x.indisprimary, i.relname",
        equal("c"),
        equal("d")
    );
    let rows = client.query_typed(&sql, &[(&table, Type::OID)]).await?;
    let sorted = |row: &Row| {
        let mut columns: Vec<String> = row.get(4);
        columns.sort_unstable();
        columns
    };
    // `ON CONFLICT` uses every index on the same columns, and fails when one can be checked late.
    let late = rows.iter().filter(|row| !row.get::<_, bool>(3));
    let late: HashSet<Vec<String>> = late.map(sorted).collect();
    let usable = rows.iter().filter(|row| !late.contains(&sorted(row)));
    let key = |row: &Row| Key {
        name: row.get(0),
        primary: row.get(1),
        null_is_equal: row.get(2),
        columns: row.get(4),
        collations: row.get(5),
    };
    Ok(usable.map(key).collect())
}

/// A table whose rows change when all rows of another one are deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Affected {
    schema: String,
    table: String,
    action: Action,
}

/// What a foreign key does to the rows that lose the one they point to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Action {
    Delete,
    SetNull,
    SetDefault,
}

/// The table with this oid, and all partitions below it. The functions of Postgres for this would
/// lock each of them, and wait for everybody who works on one.
fn with_partitions(table: &str) -> String {
    format!(
        "(WITH RECURSIVE part AS (
              SELECT {table} AS id
              UNION ALL
              SELECT p.oid
              FROM part
              JOIN pg_catalog.pg_inherits i ON i.inhparent = part.id AND NOT i.inhdetachpending
              JOIN pg_catalog.pg_class p ON p.oid = i.inhrelid AND p.relispartition)
          SELECT id FROM part)"
    )
}

/// Whether a trigger or rule does anything in this session. `enabled` is the column that says so.
fn fires(enabled: &str) -> String {
    format!(
        "{enabled} IN ('A', CASE pg_catalog.current_setting('session_replication_role')
                                WHEN 'replica' THEN 'R'::\"char\" ELSE 'O' END)"
    )
}

/// Follows the foreign keys from a table to every other one that a DELETE of all rows changes.
/// Needs an empty search path, and waits for nobody.
pub(super) async fn affected(
    client: &Client,
    table: u32,
) -> Result<Vec<Affected>, tokio_postgres::Error> {
    // The triggers of a foreign key do its work, so one that is not enforced or is disabled does
    // nothing. The bit 8 of `tgtype` is for DELETE. Each partition has triggers of its own, and
    // the same foreign key can lead to a partitioned table and to its partitions.
    let sql = format!(
        "WITH RECURSIVE reached(id, action) AS (
            SELECT $1::oid, 'c'::\"char\"
            UNION
            SELECT next.id, next.action
            FROM reached CROSS JOIN LATERAL (
                SELECT part.id, 'c'::\"char\" FROM {} AS part
                UNION ALL
                SELECT k.conrelid, k.confdeltype
                FROM pg_catalog.pg_trigger g
                JOIN pg_catalog.pg_constraint k ON k.oid = g.tgconstraint
                WHERE g.tgrelid = reached.id AND g.tgtype & 8 = 8 AND {}
                  AND k.confdeltype IN ('c', 'n', 'd')
            ) AS next(id, action)
            WHERE reached.action = 'c'
        )
        SELECT DISTINCT n.nspname::text, c.relname::text, r.action
        FROM reached r
        JOIN pg_catalog.pg_class c
            ON c.oid = (WITH RECURSIVE up AS (
                            SELECT r.id, 0 AS level
                            UNION ALL
                            SELECT i.inhparent, up.level + 1
                            FROM up
                            JOIN pg_catalog.pg_class p ON p.oid = up.id AND p.relispartition
                            JOIN pg_catalog.pg_inherits i ON i.inhrelid = p.oid)
                        SELECT id FROM up ORDER BY level DESC LIMIT 1)
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE r.id NOT IN {}
        ORDER BY 1, 2, 3",
        with_partitions("reached.id"),
        fires("g.tgenabled"),
        with_partitions("$1")
    );
    let rows = client.query_typed(&sql, &[(&table, Type::OID)]).await?;
    let affected = |row: &Row| Affected {
        schema: row.get(0),
        table: row.get(1),
        action: match row.get::<_, i8>(2) as u8 {
            b'n' => Action::SetNull,
            b'd' => Action::SetDefault,
            _ => Action::Delete,
        },
    };
    Ok(rows.iter().map(affected).collect())
}

/// What decides how a table can be written to.
pub(super) struct State {
    /// Whether the role may set at least one column of a new row.
    pub(super) may_insert: bool,
    may_delete: bool,
    may_read: bool,
    /// Whether the role may not see every row.
    hides_rows: bool,
    /// Whether other tables inherit from it. Their rows are not its own.
    has_heirs: bool,
    /// Whether a rule that works in this session can send new rows elsewhere.
    pub(super) has_insert_rule: bool,
    /// Whether a partition is on another server, which commits first and knows no locks of ours.
    has_foreign_part: bool,
    /// Whether a trigger can skip or change a new row.
    pub(super) skips_new: bool,
    /// Whether a trigger can keep a row from being changed.
    skips_changed: bool,
    /// The columns that the role may not read.
    unreadable: Vec<String>,
    /// The columns that the role may not change.
    fixed: Vec<String>,
    pub(super) keys: Vec<Key>,
    /// The columns that every new row needs a value for, because nothing else can fill them.
    pub(super) needed: Vec<String>,
}

impl State {
    /// Needs an empty search path. Reads only catalogs, so it waits for nobody.
    pub(super) async fn read(client: &Client, table: u32) -> Result<State, tokio_postgres::Error> {
        // The bits of `tgtype` are 1 for each row, 2 for before, 4 for INSERT and 16 for UPDATE.
        // The rows of a partitioned table meet the triggers of its partitions.
        let skips = |bits: u8| {
            format!(
                "EXISTS (SELECT FROM {} AS part
                         JOIN pg_catalog.pg_trigger ON tgrelid = part.id
                         WHERE tgtype & {bits} = {bits} AND {})",
                with_partitions("c.oid"),
                fires("tgenabled")
            )
        };
        let without = |right: &str| {
            format!(
                "ARRAY(SELECT attname::text FROM pg_catalog.pg_attribute
                       WHERE attrelid = c.oid AND attnum > 0 AND NOT attisdropped
                         AND NOT pg_catalog.has_column_privilege(attrelid, attnum, '{right}'))"
            )
        };
        let insert_rule = format!(
            "EXISTS (SELECT FROM pg_catalog.pg_rewrite
                     WHERE ev_class = c.oid AND ev_type = '3' AND {})",
            fires("ev_enabled")
        );
        // A row whose domain refuses NULL cannot even be made, so a trigger comes too late.
        let needed = format!(
            "ARRAY(SELECT a.attname::text
                   FROM pg_catalog.pg_attribute a
                   JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
                   WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
                     AND NOT a.atthasdef AND a.attidentity = '' AND t.typdefault IS NULL
                     AND NOT {insert_rule}
                     AND ((a.attnotnull AND NOT {})
                          OR EXISTS (WITH RECURSIVE base AS (
                                         SELECT t.typbasetype AS next, t.typnotnull AS filled
                                         UNION ALL
                                         SELECT b.typbasetype, b.typnotnull
                                         FROM base JOIN pg_catalog.pg_type b ON b.oid = base.next)
                                     SELECT FROM base WHERE filled))
                   ORDER BY a.attnum)",
            skips(7)
        );
        let sql = format!(
            "SELECT pg_catalog.has_table_privilege(oid, 'DELETE'),
                    pg_catalog.has_any_column_privilege(oid, 'SELECT'),
                    pg_catalog.row_security_active(oid),
                    relkind <> 'p' AND EXISTS (SELECT FROM pg_catalog.pg_inherits
                                               WHERE inhparent = c.oid),
                    {}, {}, {}, {},
                    EXISTS (SELECT FROM pg_catalog.pg_rewrite
                            WHERE ev_class = c.oid AND ev_type = '2'),
                    pg_catalog.has_any_column_privilege(oid, 'INSERT'),
                    {insert_rule},
                    EXISTS (SELECT FROM {} AS part
                            JOIN pg_catalog.pg_class f ON f.oid = part.id AND f.relkind = 'f'),
                    {needed}
             FROM pg_catalog.pg_class c WHERE oid = $1",
            skips(7),
            skips(19),
            without("SELECT"),
            without("UPDATE"),
            with_partitions("c.oid"),
        );
        let rows = client.query_typed(&sql, &[(&table, Type::OID)]).await?;
        // A table that is gone allows nothing.
        let is = |column: usize| rows.first().is_some_and(|row| row.get(column));
        let names = |column: usize| rows.first().map_or_else(Vec::new, |row| row.get(column));
        // Postgres refuses `ON CONFLICT` for a table with a rule for INSERT that works, and with one
        // for UPDATE even when it is disabled.
        let keys = if is(8) || is(10) { Vec::new() } else { keys(client, table).await? };
        Ok(State {
            may_insert: is(9),
            may_delete: is(0),
            may_read: is(1),
            hides_rows: is(2),
            has_heirs: is(3),
            has_insert_rule: is(10),
            has_foreign_part: is(11),
            skips_new: is(4),
            skips_changed: is(5),
            unreadable: names(6),
            fixed: names(7),
            keys,
            needed: names(12),
        })
    }

    /// The indexes on exactly these columns.
    fn keys_on<'a>(&'a self, columns: &'a [String]) -> impl Iterator<Item = &'a Key> {
        self.keys.iter().filter(move |key| {
            key.columns.len() == columns.len() && key.columns.iter().all(|c| columns.contains(c))
        })
    }
}

impl Existing {
    /// Says why this cannot work. `chosen` has the columns that get values from the file.
    pub(super) fn check(&self, chosen: &[&str], state: &State) -> Result<(), String> {
        let problem = match self {
            Existing::Keep => return Ok(()),
            Existing::Match { key, update } => return check_match(key, *update, chosen, state),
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
            Existing::Replace if state.has_insert_rule => {
                "This table has a rule for INSERT, which could send the new rows elsewhere, so the \
                 table cannot be replaced."
            }
            Existing::Replace if state.has_foreign_part => {
                "A partition of this table is a foreign table. Nobody can lock its rows from here, \
                 so the table cannot be replaced."
            }
            Existing::Replace => return Ok(()),
        };
        Err(problem.into())
    }

    /// How the transaction begins. With a stricter level it would not see the rows that others
    /// saved while the file was sent. A DELETE would leave them behind, and matching would fail.
    pub(super) fn begin(&self) -> &'static str {
        match self {
            Existing::Keep => "BEGIN",
            Existing::Replace | Existing::Match { .. } => "BEGIN ISOLATION LEVEL READ COMMITTED",
        }
    }
}

fn check_match(key: &[String], update: bool, chosen: &[&str], state: &State) -> Result<(), String> {
    if state.keys_on(key).next().is_none() {
        return Err(format!(
            "No primary key or unique constraint that can be used has exactly these columns: {}.",
            key.join(", ")
        ));
    }
    if let Some(name) = key.iter().find(|name| !chosen.contains(&name.as_str())) {
        return Err(format!("Rows cannot be matched without a value for the column {name}."));
    }
    let is_in = |names: &[String], name: &str| names.iter().any(|other| other == name);
    if let Some(name) = key.iter().find(|name| is_in(&state.unreadable, name)) {
        return Err(format!(
            "This role may not read the column {name}, which is needed to match rows."
        ));
    }
    if !update {
        return Ok(());
    }
    let others: Vec<&str> = chosen.iter().copied().filter(|name| !is_in(key, name)).collect();
    if others.is_empty() {
        return Err("There is no column to update besides the key.".into());
    }
    if let Some(name) = others.iter().find(|name| is_in(&state.fixed, name)) {
        return Err(format!("This role may not update the column {name}."));
    }
    match others.iter().find(|name| is_in(&state.unreadable, name)) {
        Some(name) => {
            Err(format!("This role may not read the column {name}, which is needed to update it."))
        }
        None => Ok(()),
    }
}

/// The statements that write to the table.
#[derive(Default)]
pub(super) struct Plan {
    existing: Existing,
    table: u32,
    /// Whether the statements leave the tables alone that inherit from this one.
    only: bool,
    /// The user was told about these. Empty unless the table is replaced.
    pub(super) affects: Vec<Affected>,
    /// Makes the table, when it is a new one.
    pub(super) create: Option<Create>,
    lock: String,
    delete: String,
    /// Tells whether a row was not deleted.
    left: String,
    insert: String,
}

/// What became of the rows.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Counts {
    pub(super) inserted: u64,
    pub(super) updated: u64,
    pub(super) kept: u64,
    pub(super) deleted: u64,
}

impl Plan {
    pub(super) fn new(
        existing: Existing,
        meta: &TableMeta,
        state: &State,
        affects: Vec<Affected>,
        targets: &[Target],
    ) -> Plan {
        // An INSERT writes to the table itself, so nothing else may be deleted. All rows of a
        // partitioned table are in its partitions.
        let table = match state.has_heirs {
            true => format!("ONLY {}", edit::target(meta)),
            false => edit::target(meta),
        };
        let insert = insert_sql(&edit::target(meta), targets);
        let insert = match &existing {
            Existing::Keep | Existing::Replace => insert,
            Existing::Match { key, update } => matching(&insert, key, *update, targets),
        };
        Plan {
            existing,
            table: meta.oid,
            only: state.has_heirs,
            affects,
            create: None,
            lock: format!("LOCK TABLE {table} IN SHARE ROW EXCLUSIVE MODE"),
            delete: format!("DELETE FROM {table}"),
            left: format!("SELECT EXISTS (SELECT FROM {table})"),
            insert,
        }
    }

    /// The plan for a table that has to be created.
    pub(super) fn create(create: Create, insert: String) -> Plan {
        Plan { create: Some(create), insert, ..Plan::default() }
    }

    /// Everything that happens to the table.
    pub(super) fn sql(&self) -> String {
        let Plan { lock, delete, insert, .. } = self;
        if let Some(create) = &self.create {
            return format!("{};\n{insert}", create.sql);
        }
        match self.existing {
            Existing::Keep | Existing::Match { .. } => insert.clone(),
            Existing::Replace => format!("{lock};\n{delete};\n{insert}"),
        }
    }
}

/// Makes an INSERT that updates or leaves the rows that are there, and counts both.
///
/// `RETURNING` could look at `xmax` instead, but not in a partitioned table, only with the right to
/// read the whole table, and never for a row that is left. `EXPLAIN` always knows how many rows met
/// another one.
fn matching(insert: &str, key: &[String], update: bool, targets: &[Target]) -> String {
    let columns = key.iter().map(|name| quote(name)).collect::<Vec<_>>().join(", ");
    let others = targets.iter().map(|target| &target.to).filter(|name| !key.contains(name));
    let action = match update {
        true => {
            let set = others.map(|name| format!("{0} = EXCLUDED.{0}", quote(name)));
            format!("UPDATE SET {}", set.collect::<Vec<_>>().join(", "))
        }
        false => "NOTHING".to_owned(),
    };
    format!(
        "EXPLAIN (ANALYZE, TIMING OFF, FORMAT JSON) \
         -- ANALYZE runs the INSERT, and tells what became of the rows.\n\
         {insert}\nON CONFLICT ({columns}) DO {action}\nRETURNING 1"
    )
}

/// Explains the error for a row that the same statement has written already. The keys of the file
/// were compared before, so only a trigger can have made two of them equal. Without one, the error
/// comes from somewhere else, such as a query in a policy that returns two rows.
fn made_equal(e: &tokio_postgres::Error) -> Option<String> {
    let error = e.as_db_error()?;
    // The same code has another reason inside a trigger, and then Postgres says where it was.
    let is_this = *error.code() == SqlState::CARDINALITY_VIOLATION && error.where_().is_none();
    is_this.then(|| {
        format!(
            "A trigger of the table gave several rows of the file the same key, so nothing was \
             written. ({})",
            error.message()
        )
    })
}

/// The answer of `EXPLAIN`.
struct Json(serde_json::Value);

impl FromSql<'_> for Json {
    fn from_sql(_: &Type, raw: &[u8]) -> Result<Json, Box<dyn Error + Sync + Send>> {
        Ok(Json(serde_json::from_slice(raw)?))
    }

    accepts!(JSON);
}

/// Reads from the answer of `EXPLAIN` what became of `rows` rows. Nothing when it does not say.
fn count(explained: &serde_json::Value, rows: u64, update: bool, state: &State) -> Option<Counts> {
    let plan = &explained[0]["Plan"];
    // Both are whole numbers, but Postgres 18 and later write the first with decimals.
    let number = |name: &str| format!("{:.0}", plan[name].as_f64()?).parse::<u64>().ok();
    let written = number("Actual Rows")?;
    // These include the ones that a trigger then did not let change.
    let met = number("Conflicting Tuples")?;
    let (inserted, updated) = match update {
        false => return Some(Counts { inserted: written, kept: met, ..Counts::default() }),
        true if written == rows || !state.skips_changed => (written.checked_sub(met)?, met),
        true if !state.skips_new => {
            let inserted = rows.checked_sub(met)?;
            (inserted, written.checked_sub(inserted)?)
        }
        true => (0, written),
    };
    Some(Counts { inserted, updated, ..Counts::default() })
}

impl Import {
    /// Writes the rows, after all were checked.
    ///
    /// Until here the import has only the lock of a reader. It takes the strongest one that it
    /// needs first, because two transactions that both raise their lock wait for each other.
    pub(super) async fn write(
        &self,
        client: &Client,
        plan: &Plan,
        layout: &Layout,
        rows: &Rows,
    ) -> Result<Counts, ImportFail> {
        let mut deleted = 0;
        if plan.existing == Existing::Replace {
            // A file without rows must not empty the table.
            if rows.valid() == 0 {
                return Ok(Counts::default());
            }
            deleted = self.delete(client, plan, rows).await?;
        }
        let insert = self.step(client.prepare(&plan.insert)).await.map_err(unsuitable)?;
        // The names of types can change while the values are checked. Here the INSERT knows them.
        self.keep_table(client, layout).await?;
        if let Existing::Match { key, update } = &plan.existing {
            let state = self.keep_state(client, plan, rows).await?;
            for index in state.keys_on(key) {
                self.check_keys(client, index, key, &rows.targets).await?;
            }
            let mut equal = None;
            let write = async {
                client.query(&insert, &[]).await.inspect_err(|e| {
                    equal = made_equal(e).filter(|_| state.skips_new);
                })
            };
            let explained = self.step(write).await;
            if let Some(message) = equal {
                return Err(ImportFail::Refused(message));
            }
            let explained = explained?;
            let explained = explained.first().map(|row| row.try_get::<_, Json>(0)).transpose()?;
            let counts = explained.and_then(|json| count(&json.0, rows.valid(), *update, &state));
            return counts.ok_or_else(|| {
                let message = "Postgres did not tell what became of the rows, so nothing was \
                               written.";
                ImportFail::Refused(message.into())
            });
        }
        let inserted = self.step(client.execute(&insert, &[])).await?;
        if plan.existing == Existing::Replace && inserted == 0 {
            let message = "A trigger of the table skipped every row of the file, so nothing was \
                           replaced.";
            return Err(ImportFail::Refused(message.into()));
        }
        Ok(Counts { inserted, deleted, ..Counts::default() })
    }

    /// Deletes all rows, and makes sure that none is left.
    async fn delete(&self, client: &Client, plan: &Plan, rows: &Rows) -> Result<u64, ImportFail> {
        // Others can read, but nobody can write any more.
        self.step(client.batch_execute(&plan.lock)).await.map_err(unsuitable)?;
        self.keep_state(client, plan, rows).await?;
        let deleted = self.step(client.execute(&plan.delete, &[])).await?;
        // The lock is on this table alone. The DELETE has now locked the others that it changed.
        self.keep_state(client, plan, rows).await?;
        let left = self.step(client.query_typed(&plan.left, &[])).await?;
        if left.first().is_none_or(|row| row.get(0)) {
            let message = "A trigger or rule of the table kept rows from being deleted, so nothing \
                           was replaced.";
            return Err(ImportFail::Refused(message.into()));
        }
        Ok(deleted)
    }

    /// Makes sure that the statements still do to the table what they did when they were shown.
    async fn keep_state(
        &self,
        client: &Client,
        plan: &Plan,
        rows: &Rows,
    ) -> Result<State, ImportFail> {
        // Going back to the savepoint brings back the search path of the role.
        let empty = format!("SAVEPOINT {SAVEPOINT}; SET LOCAL search_path = ''");
        self.step(client.batch_execute(&empty)).await?;
        let state = self.step(State::read(client, plan.table)).await?;
        let affects = match plan.existing {
            Existing::Replace => self.step(affected(client, plan.table)).await?,
            Existing::Keep | Existing::Match { .. } => Vec::new(),
        };
        let back = format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}");
        self.step(client.batch_execute(&back)).await?;
        let chosen: Vec<&str> = rows.targets.iter().map(|target| target.to.as_str()).collect();
        if let Err(why) = plan.existing.check(&chosen, &state) {
            return Err(ImportFail::Refused(format!("{CHANGED} ({why})")));
        }
        let more = affects.iter().any(|table| !plan.affects.contains(table));
        match plan.existing == Existing::Replace && (state.has_heirs != plan.only || more) {
            true => Err(ImportFail::Refused(CHANGED.into())),
            false => Ok(state),
        }
    }

    /// Refuses a file that has a key twice. Postgres would stop at the second row without a word
    /// about its place, or leave it out as if it had been in the table.
    async fn check_keys(
        &self,
        client: &Client,
        index: &Key,
        key: &[String],
        targets: &[Target],
    ) -> Result<(), ImportFail> {
        let mut columns = Vec::new();
        let mut values = Vec::new();
        let mut names = Vec::new();
        for name in key {
            let place = index.columns.iter().position(|column| column == name);
            let target = (1..).zip(targets).find(|(_, target)| target.to == *name);
            let (Some(place), Some((n, target))) = (place, target) else { continue };
            let column = format!("c{n}");
            let collation = index.collations.get(place).map_or("", String::as_str);
            values.push(format!("{}{collation}", target.value(&format!("r.{column}"))));
            columns.push((column, target.read_as()));
            names.push(target.from.as_str());
        }
        // Rows with a NULL are never the same, unless the index says so.
        let compared = match index.null_is_equal {
            true => "true".to_owned(),
            false => {
                format!("pg_catalog.num_nulls({}) OPERATOR(pg_catalog.=) 0", values.join(", "))
            }
        };
        let sql = format!(
            "SELECT k.\"row\", k.line, k.first, pg_catalog.count(*) OVER ()
             FROM (SELECT i.\"row\", i.line, pg_catalog.first_value(i.line) OVER same AS first,
                          pg_catalog.row_number() OVER same AS place
                   FROM {STAGE} AS i CROSS JOIN LATERAL {}
                   WHERE {compared}
                   WINDOW same AS (PARTITION BY {} ORDER BY i.\"row\")) AS k
             WHERE k.place OPERATOR(pg_catalog.>) 1
             ORDER BY k.\"row\" LIMIT {MAX_PROBLEMS}",
            record("i.data", "r", columns.into_iter()),
            values.join(", ")
        );
        let found = self.step(client.query_typed(&sql, &[])).await?;
        let mut problems = Problems::default();
        for row in &found {
            let (number, line, first): (i64, i64, i64) =
                (row.try_get(0)?, row.try_get(1)?, row.try_get(2)?);
            let message = format!("The same key is in line {first}.");
            let column = names.join(", ");
            let mistake = (Some(&*column), message);
            problems.add(number.unsigned_abs(), line.unsigned_abs(), &[mistake], MAX_PROBLEMS);
        }
        match found.first() {
            Some(row) => {
                problems.rows = row.try_get::<_, i64>(3)?.unsigned_abs();
                Err(ImportFail::Repeated(problems))
            }
            None => Ok(()),
        }
    }
}
