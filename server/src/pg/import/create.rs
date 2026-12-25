//! Creates the table of an import, for a file that has no table yet.
//!
//! The table is created only after every value was checked, right before the rows are written. From
//! then on whoever wants the same name has to wait until the import ends, and sending a file can
//! take long. The check needs only the types, and those are built in.

use super::{
    Described, Existing, Import, ImportFail, Layout, Mapped, Request, Target, can_check_quickly,
    existing::Plan, insert_sql, strange_name,
};
use crate::{
    import::{Format, detect::Kind, shorten},
    pg::{catalog::Object, edit::quote, event::PgFail},
};
use tokio_postgres::{Client, error::SqlState, types::Type};

/// The most bytes of a name that Postgres keeps. It would cut the rest without an error.
const MAX_NAME: usize = 63;
/// The most columns that a table can have.
const MAX_COLUMNS: usize = 1600;
/// The names of the columns that every table has.
const HIDDEN: [&str; 6] = ["tableoid", "cmax", "xmax", "cmin", "xmin", "ctid"];
const ALTERED: &str = "An event trigger of this database changed the new table, so its columns are \
                       not the chosen ones. Nothing was written.";
const CLOSED: &str = "This role may not insert into the new table, because default privileges or \
                      an event trigger of this database took that right away. Nothing was written.";

/// The statement for a new table.
pub(super) struct Create {
    schema: String,
    table: String,
    pub(super) sql: String,
}

/// Refuses a choice that makes no sense for a new table, or only for one.
pub(super) fn check_choice(request: &Request) -> Result<(), String> {
    let mut columns = request.columns.iter();
    if !request.create {
        return match columns.find(|column| column.kind.is_some()) {
            Some(Mapped { to, .. }) => {
                Err(format!("Only a new table can get a type for the column {to}."))
            }
            None => Ok(()),
        };
    }
    if request.existing != Existing::Keep {
        return Err("A new table has no rows to replace or to match.".into());
    }
    if request.columns.len() > MAX_COLUMNS {
        return Err("A table can have at most 1,600 columns.".into());
    }
    match columns.find(|column| column.kind.is_none()) {
        Some(Mapped { to, .. }) => Err(format!("The new column {to} needs a type.")),
        None => Ok(()),
    }
}

/// Decides how the values will be read, and says why the table cannot be created, as far as that
/// can be known now. It reads only catalogs, so it waits for nobody. Needs an empty search path.
pub(super) async fn describe(client: &Client, request: &Request) -> Result<Described, ImportFail> {
    let typed = !matches!(request.format, Format::Csv(_));
    let targets: Vec<Target> =
        request.columns.iter().filter_map(|column| target(column, typed)).collect();
    let table = format!("{}.{}", quote(&request.schema), quote(&request.table));
    let columns: Vec<String> = targets
        .iter()
        .map(|target| format!("    {} {}", quote(&target.to), target.exact_type))
        .collect();
    let create = Create {
        schema: request.schema.clone(),
        table: request.table.clone(),
        sql: format!("CREATE TABLE {table} (\n{}\n)", columns.join(",\n")),
    };
    let quick = can_check_quickly(client).await?;
    let lacks = match wrong_name(request) {
        Some(problem) => Some(problem),
        None => match refused_name(client, request).await? {
            Some(problem) => Some(problem),
            None => refused_place(client, &request.schema, &request.table).await?,
        },
    };
    Ok(Described {
        layout: Layout::of_new(&table, &targets),
        plan: Plan::create(create, insert_sql(&table, &targets)),
        targets,
        quick,
        lacks,
    })
}

/// How the values of a new column are read. Nothing when it has no type, which was refused before.
fn target(column: &Mapped, typed: bool) -> Option<Target> {
    let kind = column.kind?;
    // The first are words of the language. The others are names, which a search path can change.
    let (schema, name) = match kind {
        Kind::Boolean => ("", "boolean"),
        Kind::Bigint => ("", "bigint"),
        Kind::Timestamp => ("", "timestamp without time zone"),
        Kind::Timestamptz => ("", "timestamp with time zone"),
        Kind::Numeric => ("pg_catalog.", "numeric"),
        Kind::Date => ("pg_catalog.", "date"),
        Kind::Uuid => ("pg_catalog.", "uuid"),
        Kind::Jsonb => ("pg_catalog.", "jsonb"),
        Kind::Text => ("pg_catalog.", "text"),
    };
    Some(Target {
        from: column.from.clone(),
        to: column.to.clone(),
        type_name: name.to_owned(),
        exact_type: format!("{schema}{name}"),
        json: typed && kind == Kind::Jsonb,
        list: None,
        json_type: (kind == Kind::Jsonb).then_some("pg_catalog.jsonb"),
        is_list: false,
        unlimited: None,
        unrounded: None,
        required: false,
        guessed: Some(kind),
        place: None,
    })
}

/// Says which name Postgres would refuse or cut.
fn wrong_name(request: &Request) -> Option<String> {
    let Request { schema, table, columns, .. } = request;
    if table.is_empty() {
        return Some("The new table needs a name.".into());
    }
    if let Some(Mapped { from, .. }) = columns.iter().find(|column| column.to.is_empty()) {
        return Some(format!("The column for \"{}\" needs a name.", shorten(from)));
    }
    let mut names = [schema, table].into_iter().chain(columns.iter().map(|column| &column.to));
    if names.any(|name| name.contains('\0')) {
        return Some("A name cannot have a zero character.".into());
    }
    let mut names = [table].into_iter().chain(columns.iter().map(|column| &column.to));
    if let Some(name) = names.find(|name| name.len() > MAX_NAME) {
        let name = shorten(name);
        return Some(format!(
            "The name \"{name}\" is longer than {MAX_NAME} bytes, and Postgres would cut it."
        ));
    }
    let hidden = columns.iter().find(|column| HIDDEN.contains(&&*column.to))?;
    Some(format!("Every table of Postgres has a hidden column {} already.", hidden.to))
}

/// Says which name has a character that the database cannot store. Postgres then answers nothing
/// more in this transaction.
async fn refused_name(client: &Client, request: &Request) -> Result<Option<String>, ImportFail> {
    let columns = request.columns.iter().map(|column| &*column.to);
    let names: Vec<&str> = [&*request.schema, &*request.table].into_iter().chain(columns).collect();
    let all = names.join(" ");
    match client.query_typed("SELECT $1", &[(&all, Type::TEXT)]).await {
        Ok(_) => Ok(None),
        Err(e) => {
            let fail = PgFail::from(e);
            strange_name(&fail, names).map(Some).ok_or(ImportFail::Pg(fail))
        }
    }
}

/// Says why no table with this name can be created in this schema.
async fn refused_place(
    client: &Client,
    schema: &str,
    table: &str,
) -> Result<Option<String>, tokio_postgres::Error> {
    // Postgres reserves these names. A temporary table would be gone with the import.
    if schema.starts_with("pg_") {
        return Ok(Some(format!("The schema {schema} belongs to Postgres itself.")));
    }
    // A table makes a type of its name. The type of an array gives way to it, and a type that is
    // only announced becomes it.
    let sql = "
        SELECT pg_catalog.has_schema_privilege(n.oid, 'CREATE')
                   AND pg_catalog.has_schema_privilege(n.oid, 'USAGE'),
               (SELECT c.relkind::text FROM pg_catalog.pg_class c
                WHERE c.relnamespace = n.oid AND c.relname = $2),
               EXISTS (SELECT FROM pg_catalog.pg_type t
                       WHERE t.typnamespace = n.oid AND t.typname = $2 AND t.typisdefined
                         AND NOT EXISTS (SELECT FROM pg_catalog.pg_type e WHERE e.typarray = t.oid))
        FROM pg_catalog.pg_namespace n WHERE n.nspname = $1";
    let rows = client.query_typed(sql, &[(&schema, Type::TEXT), (&table, Type::TEXT)]).await?;
    let Some(row) = rows.first() else {
        return Ok(Some(format!("There is no schema {schema}.")));
    };
    let (allowed, relation, is_type) = (row.get(0), row.get::<_, Option<&str>>(1), row.get(2));
    let found = match relation {
        Some("r" | "p") => "a table",
        Some("v") => "a view",
        Some("m") => "a materialized view",
        Some("f") => "a foreign table",
        Some("S") => "a sequence",
        Some("i" | "I") => "an index",
        Some(_) => "a type",
        None if is_type => "a type",
        None if allowed => return Ok(None),
        None => {
            return Ok(Some(format!(
                "This role may not create tables in the schema {schema}. Ask for the CREATE and \
                 USAGE privileges on it."
            )));
        }
    };
    Ok(Some(format!("The schema {schema} has {found} with the name {table} already.")))
}

/// Whether Postgres refused the name of the new table. Two sessions that want it at the same time
/// meet in an index of the catalogs. An error with a context comes from an event trigger.
fn is_taken(e: &tokio_postgres::Error) -> bool {
    e.as_db_error().is_some_and(|error| {
        let code = error.code();
        let in_catalog = error.schema() == Some("pg_catalog");
        error.where_().is_none()
            && (*code == SqlState::DUPLICATE_TABLE
                || *code == SqlState::DUPLICATE_OBJECT
                || (*code == SqlState::UNIQUE_VIOLATION && in_catalog))
    })
}

impl Import {
    /// Creates the table, and makes sure that its columns are the chosen ones and that the role may
    /// write to it. Returns what the columns are now, and the table.
    pub(super) async fn create(
        &self,
        client: &Client,
        create: &Create,
        begun: Layout,
    ) -> Result<(Layout, Object), ImportFail> {
        let Create { schema, table, sql } = create;
        let mut taken = false;
        let work = async { client.batch_execute(sql).await.inspect_err(|e| taken = is_taken(e)) };
        let created = self.step(work).await;
        if taken {
            return Err(ImportFail::Refused(format!(
                "Something else in the schema {schema} got the name {table} after this import \
                 began, so nothing was written. Choose another name and import the file again."
            )));
        }
        created.map_err(|fail| match fail {
            ImportFail::Pg(pg) if pg.is(&SqlState::INVALID_SCHEMA_NAME) => {
                ImportFail::Refused(format!("There is no schema {schema} any more."))
            }
            fail => fail,
        })?;
        let made = self.step(Layout::read(client, begun.table, begun.types)).await;
        let made = made.map_err(|fail| match fail {
            // The table or a column has another name.
            ImportFail::Pg(pg)
                if pg.is(&SqlState::UNDEFINED_TABLE) || pg.is(&SqlState::UNDEFINED_COLUMN) =>
            {
                ImportFail::Refused(ALTERED.into())
            }
            fail => fail,
        })?;
        let oid = made.found.first().and_then(|found| found.0).filter(|_| made.agrees());
        let Some(oid) = oid else { return Err(ImportFail::Refused(ALTERED.into())) };
        let right = "SELECT pg_catalog.has_table_privilege($1::pg_catalog.oid, 'INSERT')";
        let rows = self.step(client.query_typed(right, &[(&oid, Type::OID)])).await?;
        if !rows.first().is_some_and(|row| row.get(0)) {
            return Err(ImportFail::Refused(CLOSED.into()));
        }
        let (schema, name) = (schema.clone(), table.clone());
        let kind = "table";
        Ok((
            made,
            Object { oid, schema, name, kind, parent: None, arguments: None, estimate: None },
        ))
    }
}
