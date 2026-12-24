//! Finds the values that do not fit their columns, before any of them is written.
//!
//! A NULL is a mistake where the column or its type does not allow it.
//!
//! Each value is read by the same function that will read it for the table, and with the same
//! length or precision. For a few types Postgres shortens a text without an error, so there the
//! result is also compared with the text.

use super::{Import, ImportFail, Problem, Rows, STAGE, Target, record};
use crate::{
    import::{MAX_MESSAGE, shorten},
    pg::{
        ddl::literal,
        event::{FailKind, PgFail},
    },
};
use tokio_postgres::{Client, error::SqlState};

const SAVEPOINT: &str = "rustgres_check";
const NO_NULL: &str = "This column does not allow NULL.";

/// The columns to check, with their names in the temporary table.
pub(super) type Columns<'a> = [(String, &'a Target)];

/// How the rows are checked.
pub(super) struct Check {
    /// The values of the row `i`.
    pub(super) values: String,
    /// A condition on a row.
    pub(super) invalid: String,
    /// What is wrong with each column, or NULL.
    pub(super) messages: Vec<String>,
}

impl Check {
    /// A check that finds NULL too. The columns are the ones of `messages`.
    fn new(columns: &Columns, invalid: Vec<String>, messages: Vec<String>) -> Check {
        let empty = columns.iter().filter_map(refused_null);
        let message = |(column, message): (&(String, &Target), String)| match refused_null(column) {
            Some(empty) => format!("CASE WHEN {empty} THEN '{NO_NULL}' ELSE {message} END"),
            None => message,
        };
        Check {
            values: texts("i.data", columns),
            invalid: empty.chain(invalid).collect::<Vec<_>>().join(" OR "),
            messages: columns.iter().zip(messages).map(message).collect(),
        }
    }

    /// Asks Postgres 16 or later.
    fn quick(columns: &Columns) -> Check {
        let (mut invalid, mut messages) = (Vec::new(), Vec::new());
        for (column, target) in columns {
            if takes_anything(target) {
                messages.push("NULL".into());
                continue;
            }
            let text = format!("t.{column}");
            let name = literal(&target.exact_type);
            let valid = format!("pg_catalog.pg_input_is_valid({text}, {name})");
            let message = format!("(pg_catalog.pg_input_error_info({text}, {name})).message");
            let Some(short) = is_shortened(&text, target) else {
                invalid.push(format!("{valid} IS FALSE"));
                messages.push(message);
                continue;
            };
            invalid.push(format!("CASE WHEN {valid} THEN {short} ELSE {text} IS NOT NULL END"));
            messages.push(format!(
                "CASE WHEN {valid} THEN CASE WHEN {short} THEN {} END ELSE {message} END",
                too_long(target)
            ));
        }
        Check::new(columns, invalid, messages)
    }

    /// Calls the functions that `slow_functions` creates.
    fn slow(columns: &Columns) -> Check {
        let message = |(column, target): &(String, &Target)| match takes_anything(target) {
            true => "NULL".to_owned(),
            false => format!("pg_temp.rustgres_check_{column}(t.{column})"),
        };
        let messages: Vec<String> = columns.iter().map(message).collect();
        let any = messages.iter().filter(|message| *message != "NULL");
        let any: Vec<String> = any.map(|message| format!("{message} IS NOT NULL")).collect();
        let short = match cut_texts(columns) {
            Some((from, short)) => format!("(SELECT {short} FROM {from})"),
            None => "false".into(),
        };
        // The first condition is about `i` alone, so Postgres looks at single values only in the
        // rows that it finds. A NULL that a domain refuses is found there, but not among them.
        let invalid = format!(
            "(CASE WHEN {READ} IS NULL THEN {short} ELSE true END AND ({}))",
            any.join(" OR ")
        );
        Check::new(columns, vec![invalid], messages)
    }
}

/// Finds a NULL that a column does not allow. Nothing when it allows them.
fn refused_null((column, target): &(String, &Target)) -> Option<String> {
    target.required.then(|| format!("t.{column} IS NULL"))
}

/// The type for a whole row.
const ROW: &str = "pg_temp.rustgres_row";
/// Reads a row, and returns the error or NULL.
const READ: &str = "pg_temp.rustgres_check(i.data)";

/// Creates a type for a whole row.
fn row_type(columns: &Columns) -> String {
    let fields = columns.iter().map(|(column, target)| format!("{column} {}", target.read_as()));
    format!("CREATE TYPE {ROW} AS ({})", fields.collect::<Vec<_>>().join(", "))
}

/// Functions that try to read values, and return the error. This works for every type and version,
/// but is slower. One takes a whole row, because a call for every value would take many times
/// longer. The others take the text of one column, to find the mistakes in a row that has some.
///
/// `typed` says whether the type for a row exists.
fn slow_functions(columns: &Columns, typed: bool) -> String {
    let argument = "pg_catalog.json";
    let row = match typed {
        // A query inside a function has to be started for each row. This is no query, so it is
        // several times faster. It reads the values as `json_to_record` does.
        true => {
            let read = columns.iter().filter(|(_, target)| target.json_type.is_some());
            let read = read.map(|(column, target)| {
                // This is never true, but makes Postgres read the text.
                let text = format!("r.{column}");
                format!(" WHEN {text} IS NOT NULL AND {} IS NULL THEN ''", target.value(&text))
            });
            let body = format!(
                "DECLARE r {ROW};
                BEGIN
                    r := pg_catalog.json_populate_record(NULL::{ROW}, $1);
                    RETURN CASE WHEN false THEN ''{} END;
                EXCEPTION WHEN others THEN RETURN sqlerrm;
                END",
                read.collect::<String>()
            );
            function("rustgres_check", argument, &body)
        }
        false => function("rustgres_check", argument, &query("$1", columns, "NULL")),
    };
    let one = |column: &(String, &Target)| {
        let (name, target) = column;
        let result = match is_shortened("$1", target) {
            Some(short) => format!("CASE WHEN {short} THEN {} END", too_long(target)),
            None => "NULL".into(),
        };
        let data = format!("pg_catalog.json_build_object('{name}', $1)");
        let body = query(&data, std::slice::from_ref(column), &result);
        function(&format!("rustgres_check_{name}"), "pg_catalog.text", &body)
    };
    row + &columns.iter().map(one).collect::<String>()
}

fn function(name: &str, argument: &str, body: &str) -> String {
    format!(
        "CREATE FUNCTION pg_temp.{name}({argument}) RETURNS pg_catalog.text
         LANGUAGE plpgsql STRICT AS {};\n",
        literal(body)
    )
}

/// The body of a function that reads the row `data` as the INSERT does, and returns `result` when
/// that works.
fn query(data: &str, columns: &Columns, result: &str) -> String {
    let values = columns.iter().map(|(column, target)| target.value(&format!("r.{column}")));
    let types = columns.iter().map(|(column, target)| (column.clone(), target.read_as()));
    format!(
        "BEGIN
            PERFORM {} FROM {};
            RETURN {result};
        EXCEPTION WHEN others THEN RETURN sqlerrm;
        END",
        values.collect::<Vec<_>>().join(", "),
        record(data, "r", types)
    )
}

/// How to find the texts that Postgres shortens in a row that it can read: where they come from,
/// and the condition. Nothing when no column has such a type.
fn cut_texts(columns: &Columns) -> Option<(String, String)> {
    let short = columns.iter().filter_map(|column| {
        let short = is_shortened(&format!("t.{}", column.0), column.1)?;
        Some((column.clone(), short))
    });
    let (columns, short): (Vec<_>, Vec<_>) = short.unzip();
    (!columns.is_empty()).then(|| (texts("i.data", &columns), short.join(" OR ")))
}

/// The texts of a row, as they are in the file. A record can have as many columns as a table.
pub(super) fn texts(data: &str, columns: &Columns) -> String {
    record(data, "t", columns.iter().map(|(column, _)| (column.clone(), "pg_catalog.text")))
}

/// A condition on a valid text: the type does not keep all of it. Nothing for a type that never
/// shortens a text.
///
/// Both are compared as Postgres writes them, because an array can be written in more than one way.
fn is_shortened(text: &str, target: &Target) -> Option<String> {
    if takes_anything(target) {
        return None;
    }
    let kind = &target.exact_type;
    // Nobody can replace the cast from a text to one of these types or to a domain, and it is
    // quick. The cast to an array of domains can be replaced.
    let value = match target.is_list {
        true => {
            let data = format!("pg_catalog.json_build_object('v', {text})");
            let record = record(&data, "r", [("v".to_owned(), kind.as_str())].into_iter());
            format!("(SELECT r.v FROM {record})")
        }
        false => format!("{text}::{kind}"),
    };
    Some(format!(
        "pg_catalog.format('%s', {value}) COLLATE pg_catalog.\"C\" OPERATOR(pg_catalog.<>) \
         pg_catalog.format('%s', {text}::{})",
        target.unlimited?
    ))
}

/// The words of Postgres, for a text that it would shorten without them.
fn too_long(target: &Target) -> String {
    literal(&format!("value too long for type {}", target.type_name))
}

/// Whether every text is a value of the type.
fn takes_anything(target: &Target) -> bool {
    matches!(&*target.type_name, "text" | "character varying")
}

impl Import {
    /// Adds the values that do not fit to the problems of the file. `types` reads a NULL as each
    /// type, `quick` says whether this Postgres has functions for the check, and `skip` whether to
    /// take out the invalid rows.
    pub(super) async fn check(
        &self,
        client: &Client,
        rows: &mut Rows,
        types: &str,
        quick: bool,
        skip: bool,
    ) -> Result<(), ImportFail> {
        let limit = rows.limit;
        self.ask_about_null(client, &mut rows.targets, types).await?;
        let columns = (1..).zip(&rows.targets).map(|(n, target)| (format!("c{n}"), target));
        let mut columns: Vec<(String, &Target)> =
            columns.filter(|(_, target)| target.required || !takes_anything(target)).collect();
        if columns.is_empty() {
            return Ok(());
        }
        // The mistakes of one row are listed in the order of the file.
        columns.sort_by_key(|(_, target)| target.place);
        let mut read = columns.clone();
        read.retain(|(_, target)| !takes_anything(target));
        let mut found = None;
        if quick || read.is_empty() {
            // Some types raise an error instead of giving an answer.
            let check = Check::quick(&columns);
            let work = self.find(client, &columns, &check, limit);
            found = self.attempt(client, work).await?.map(|found| (check, found));
        }
        let (check, (count, first)) = match found {
            Some(found) => found,
            None => {
                // This needs the right to use each type, which an INSERT does not.
                let sql = row_type(&read);
                let typed = self.attempt(client, self.step(client.batch_execute(&sql))).await?;
                let functions = slow_functions(&read, typed.is_some());
                self.step(client.batch_execute(&functions)).await.map_err(explain)?;
                if self.all_fit(client, &columns).await? {
                    return Ok(());
                }
                let check = Check::slow(&columns);
                let found = self.find(client, &columns, &check, limit).await?;
                (check, found)
            }
        };
        if skip && count > 0 && self.delete_invalid(client, &check).await? != count {
            // Only a type whose rules are not always the same can do this.
            let message = "The same values were valid at one time and not at another, so nothing \
                           was imported.";
            return Err(ImportFail::Refused(message.into()));
        }
        let problems = &mut rows.problems;
        problems.rows += count;
        problems.first.extend(first);
        problems.first.sort_by_key(|problem| problem.row);
        problems.first.truncate(limit);
        Ok(())
    }

    /// Finds out which types refuse NULL, as a domain can.
    async fn ask_about_null(
        &self,
        client: &Client,
        targets: &mut [Target],
        types: &str,
    ) -> Result<(), ImportFail> {
        if self.attempt(client, self.step(client.batch_execute(types))).await?.is_some() {
            return Ok(());
        }
        for target in targets.iter_mut().filter(|target| !target.required) {
            let sql = format!("SELECT NULL::{}", target.exact_type);
            let read = self.attempt(client, self.step(client.batch_execute(&sql))).await?;
            target.required = read.is_none();
        }
        Ok(())
    }

    /// Returns nothing when Postgres refuses the work, and undoes what it did.
    pub(super) async fn attempt<T>(
        &self,
        client: &Client,
        work: impl Future<Output = Result<T, ImportFail>>,
    ) -> Result<Option<T>, ImportFail> {
        self.step(client.batch_execute(&format!("SAVEPOINT {SAVEPOINT}"))).await?;
        match work.await {
            Err(ImportFail::Pg(fail))
                if fail.kind == FailKind::Sql && !fail.is(&SqlState::QUERY_CANCELED) =>
            {
                let undo = format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}");
                self.step(client.batch_execute(&undo)).await?;
                Ok(None)
            }
            done => done.map(Some),
        }
    }

    /// Whether no value is wrong, found out without a look at each one. Most files are right, and
    /// this is much faster.
    async fn all_fit(&self, client: &Client, columns: &Columns<'_>) -> Result<bool, ImportFail> {
        let mut wrong = vec![format!("{STAGE} AS i WHERE {READ} IS NOT NULL")];
        let empty: Vec<String> = columns.iter().filter_map(refused_null).collect();
        if !empty.is_empty() {
            let texts = texts("i.data", columns);
            let empty = empty.join(" OR ");
            wrong.push(format!("{STAGE} AS i CROSS JOIN LATERAL {texts} WHERE {empty}"));
        }
        // This would fail for a row that cannot be read, so it comes last.
        wrong.extend(
            cut_texts(columns).map(|(from, short)| {
                format!("{STAGE} AS i CROSS JOIN LATERAL {from} WHERE {short}")
            }),
        );
        for wrong in wrong {
            let sql = format!("SELECT EXISTS (SELECT FROM {wrong})");
            let found = self.step(client.query_typed(&sql, &[])).await?;
            if found.first().is_none_or(|row| row.get(0)) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Deletes the invalid rows, so that the INSERT sees only the others. Returns how many.
    async fn delete_invalid(&self, client: &Client, check: &Check) -> Result<u64, ImportFail> {
        let Check { values, invalid, .. } = check;
        let sql = format!("DELETE FROM {STAGE} AS i WHERE (SELECT {invalid} FROM {values})");
        self.step(client.execute(&sql, &[])).await
    }

    /// Counts the invalid rows, and describes the first `limit` mistakes.
    pub(super) async fn find(
        &self,
        client: &Client,
        columns: &Columns<'_>,
        check: &Check,
        limit: usize,
    ) -> Result<(u64, Vec<Problem>), ImportFail> {
        let Check { values, invalid, messages } = check;
        let from = format!("{STAGE} AS i CROSS JOIN LATERAL {values}");
        let sql = format!("SELECT pg_catalog.count(*) FROM {from} WHERE {invalid}");
        let counted = self.step(client.query_typed(&sql, &[])).await?;
        let count: i64 = counted.first().map(|row| row.try_get(0)).transpose()?.unwrap_or(0);
        if count == 0 {
            return Ok((0, Vec::new()));
        }
        let messages =
            (0..).zip(messages).map(|(i, message): (i32, _)| format!("({i}, {message})"));
        let messages = messages.collect::<Vec<_>>().join(", ");
        // One character more than is kept shows that a message was longer.
        let length = MAX_MESSAGE + 1;
        let sql = format!(
            "SELECT i.\"row\", i.line, found.n, pg_catalog.left(found.message, {length})
             FROM {from} CROSS JOIN LATERAL (VALUES {messages}) AS found(n, message)
             WHERE ({invalid}) AND found.message IS NOT NULL
             LIMIT {limit}"
        );
        let mut problems = Vec::new();
        for found in self.step(client.query_typed(&sql, &[])).await? {
            let (row, line): (i64, i64) = (found.try_get(0)?, found.try_get(1)?);
            let column = usize::try_from(found.try_get::<_, i32>(2)?).ok();
            let column = column.and_then(|n| columns.get(n));
            problems.push(Problem {
                row: row.unsigned_abs(),
                line: line.unsigned_abs(),
                column: column.map(|(_, target)| shorten(&target.from)),
                message: shorten(found.try_get(3)?),
            });
        }
        Ok((count.unsigned_abs(), problems))
    }
}

/// Says which right is missing when a role may not create the functions.
fn explain(fail: ImportFail) -> ImportFail {
    match fail {
        ImportFail::Pg(fail) if fail.is(&SqlState::INSUFFICIENT_PRIVILEGE) => {
            let message = "This role may not use PL/pgSQL, which checking these values needs. Ask \
                           for the USAGE privilege on the language plpgsql.";
            ImportFail::Pg(PgFail { message: message.into(), ..fail })
        }
        fail => fail,
    }
}
