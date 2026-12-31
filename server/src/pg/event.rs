//! What a running script reports to the browser, one JSON value per line.

use super::catalog::TableMeta;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio_postgres::{
    error::{ErrorPosition, SqlState},
    types::{Kind, Type},
};

/// Longer values may be shortened.
const CELL_LIMIT: usize = 10_240;
/// How many bytes of long values one result or page sends before shortening the rest.
pub const LONG_VALUES: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Event {
    /// Comes before the rows of a table tab.
    Table {
        editable: bool,
        /// Why the rows cannot be edited.
        reason: Option<String>,
        meta: Box<TableMeta>,
    },
    Statement {
        index: usize,
        start: usize,
        end: usize,
        sql: String,
        /// Whether it may change the schema tree.
        ddl: bool,
    },
    Columns {
        index: usize,
        /// Present when more rows can be fetched later.
        #[serde(skip_serializing_if = "Option::is_none")]
        result_id: Option<u64>,
        /// The most rows it can have, when the run set a limit.
        #[serde(skip_serializing_if = "Option::is_none")]
        limit: Option<u64>,
        columns: Vec<ColumnInfo>,
        #[serde(skip_serializing_if = "Styles::is_usual")]
        styles: Styles,
    },
    /// Sent as a bare array.
    #[serde(skip)]
    Row(Vec<Cell>),
    Done {
        index: usize,
        rows: u64,
        ms: u64,
        end: End,
        /// Whether the result can still be read from.
        open: bool,
    },
    Notice {
        severity: String,
        message: String,
    },
    Failed {
        index: usize,
        error: PgFail,
        ms: u64,
    },
    Tx {
        state: Tx,
    },
}

impl Event {
    pub fn to_line(&self) -> Vec<u8> {
        let json = match self {
            Event::Row(cells) => serde_json::to_vec(cells),
            event => serde_json::to_vec(event),
        };
        let mut line = json.unwrap_or_default();
        line.push(b'\n');
        line
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnInfo {
    pub name: String,
    pub type_name: String,
    /// Known only in a table tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Fill>,
    /// Why another session could misread its values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depends: Option<Depends>,
    /// Whether it holds dates or times, of which another session could misread what a user has
    /// typed. Known only in a table tab.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dates: bool,
}

/// What the session that reads a value decides about its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Depends {
    /// Its `extra_float_digits` rounds floats.
    Floats,
    /// Its `search_path` leaves out the schema of an object.
    Names,
    /// Its `lc_monetary` chooses the currency and the separators.
    Money,
}

/// What gives a column of a table its value when a new row has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Fill {
    /// An expression. The column takes no other value.
    Generated,
    /// A sequence. An `INSERT` must insist on another value.
    Identity,
    /// A sequence, unless there is a value.
    Sequence,
}

/// How a session writes dates and intervals, where not every Postgres would read them the same.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Styles {
    /// Its `DateStyle`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    /// Its `IntervalStyle`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<String>,
}

impl Styles {
    pub fn new(date: &str, interval: &str) -> Styles {
        // Dates in the style ISO are read the same, whatever the order of day and month.
        Styles {
            date: (!date.starts_with("ISO")).then(|| date.to_owned()),
            interval: (interval != "postgres").then(|| interval.to_owned()),
        }
    }

    pub fn is_usual(&self) -> bool {
        *self == Styles::default()
    }

    /// Whoever runs a script has a style of their own, and would read 01/02/2026 as another day.
    /// The rows are often read already, so only the user can have them written in another style.
    pub fn fit_a_script(&self) -> Result<(), String> {
        let change = match (&self.date, &self.interval) {
            (None, None) => return Ok(()),
            (Some(_), None) => "SET DateStyle = 'ISO';",
            (None, Some(_)) => "SET IntervalStyle = 'postgres';",
            (Some(_), Some(_)) => "SET DateStyle = 'ISO'; SET IntervalStyle = 'postgres';",
        };
        Err(format!(
            "Another Postgres could misread the dates or intervals of this result, because of the \
             DateStyle or IntervalStyle of its tab. Run {change} in a query tab, read the rows \
             there again, and export them then."
        ))
    }
}

impl ColumnInfo {
    pub fn new(name: &str, type_: &Type, parts: &TypeParts) -> Self {
        let type_name = match type_.kind() {
            Kind::Array(element) => format!("{}[]", element.name()),
            _ => type_.name().to_owned(),
        };
        let depends =
            [Depends::Money, Depends::Names].into_iter().find(|on| on.is_in(type_, parts));
        ColumnInfo { name: name.to_owned(), type_name, depends, ..ColumnInfo::default() }
    }

    /// Whoever runs a script has settings of their own. The rows are often read already, so only
    /// the user can have them written in another way.
    pub fn fit_a_script(&self) -> Result<(), String> {
        let Some(depends) = self.depends else { return Ok(()) };
        // Only the type itself and an array of it can be cast.
        let (one, array) = match self.type_name.strip_suffix("[]") {
            Some(one) => (one, "[]"),
            None => (self.type_name.as_str(), ""),
        };
        let can_be_cast = one == "money" || NAMES.contains(&one);
        let holds = match depends {
            Depends::Floats => {
                "numbers that Postgres has rounded, because extra_float_digits is below 1 in its tab"
            }
            Depends::Names => "names of objects, such as regclass, which can lack their schema",
            Depends::Money => "money, which another Postgres could read as another amount",
        };
        let change = match depends {
            Depends::Floats => {
                "Run SET extra_float_digits = 1; in a query tab, and stay in that tab".into()
            }
            _ if !can_be_cast => {
                "Select its parts one by one and cast them, or leave the column out".into()
            }
            Depends::Names => format!("Cast it in the query to ::oid{array} for the same database"),
            // `COPY` into a column of money can misread a plain number too.
            Depends::Money => format!(
                "Cast it in the query to ::numeric{array}, and give the target column the type \
                 numeric{array} too"
            ),
        };
        let name = &self.name;
        Err(format!(
            "The column \"{name}\" has {holds}. {change}. Then read the rows again, and export them."
        ))
    }
}

/// What the types consist of that the client library cannot explain, by their ids.
pub type TypeParts = HashMap<u32, Vec<Type>>;

/// Adds the ids of the types in `type_` that the client library cannot explain.
pub fn unexplained(type_: &Type, ids: &mut Vec<u32>) {
    match type_.kind() {
        Kind::Array(of) | Kind::Range(of) | Kind::Multirange(of) | Kind::Domain(of) => {
            unexplained(of, ids);
        }
        Kind::Composite(fields) => fields.iter().for_each(|f| unexplained(f.type_(), ids)),
        // Those of Postgres itself are known.
        Kind::Simple if Type::from_oid(type_.oid()).is_none() => ids.push(type_.oid()),
        _ => {}
    }
}

/// The types that name an object in a schema.
const NAMES: [&str; 9] = [
    "regclass",
    "regtype",
    "regproc",
    "regprocedure",
    "regoper",
    "regoperator",
    "regcollation",
    "regconfig",
    "regdictionary",
];

/// Whether the type is one of these or holds one. Looks into arrays, ranges, domains and composite
/// types. It cannot look into a `record`, nor into a type of an extension.
fn holds(type_: &Type, parts: &TypeParts, own: &dyn Fn(&Type) -> bool) -> bool {
    own(type_)
        || match type_.kind() {
            Kind::Array(of) | Kind::Range(of) | Kind::Multirange(of) | Kind::Domain(of) => {
                holds(of, parts, own)
            }
            Kind::Composite(fields) => fields.iter().any(|field| holds(field.type_(), parts, own)),
            Kind::Simple if Type::from_oid(type_.oid()).is_none() => {
                parts.get(&type_.oid()).is_some_and(|of| of.iter().any(|t| holds(t, parts, own)))
            }
            _ => false,
        }
}

/// Whether the type holds dates, times or intervals.
pub fn holds_dates(type_: &Type, parts: &TypeParts) -> bool {
    holds(type_, parts, &|type_| {
        matches!(
            *type_,
            Type::DATE
                | Type::TIMESTAMP
                | Type::TIMESTAMPTZ
                | Type::TIME
                | Type::TIMETZ
                | Type::INTERVAL
        )
    })
}

impl Depends {
    pub fn is_in(self, type_: &Type, parts: &TypeParts) -> bool {
        holds(type_, parts, &|type_| match self {
            Depends::Floats => matches!(
                *type_,
                Type::FLOAT4
                    | Type::FLOAT8
                    | Type::POINT
                    | Type::LSEG
                    | Type::PATH
                    | Type::BOX
                    | Type::POLYGON
                    | Type::LINE
                    | Type::CIRCLE
            ),
            // `regrole` and `regnamespace` have no schema.
            Depends::Names => {
                Type::from_oid(type_.oid()).is_some() && NAMES.contains(&type_.name())
            }
            Depends::Money => *type_ == Type::MONEY,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Cell {
    Null,
    Text(String),
    Shortened { short: String, bytes: usize },
}

impl Cell {
    /// `allowance` is what remains of [`LONG_VALUES`].
    pub fn new(value: Option<&str>, allowance: &mut usize) -> Cell {
        match value {
            None => Cell::Null,
            Some(text) if text.len() <= CELL_LIMIT => Cell::Text(text.to_owned()),
            Some(text) if text.len() <= *allowance => {
                *allowance -= text.len();
                Cell::Text(text.to_owned())
            }
            Some(text) => Cell::Shortened {
                short: text[..text.floor_char_boundary(CELL_LIMIT)].to_owned(),
                bytes: text.len(),
            },
        }
    }
}

/// Why a result stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum End {
    /// Every row was sent.
    All,
    /// The next rows can be fetched.
    More,
    /// The statement finished, but only its first rows were sent.
    Discarded,
    /// A later statement in the script closed this result.
    FirstPage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Tx {
    Auto,
    Open,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FailKind {
    /// Postgres refused the statement.
    Sql,
    /// The user stopped the statement.
    Cancelled,
    /// The connection could not be made, or was lost.
    Connection,
    /// Nothing listens at the address.
    Refused,
    /// The SSH server does not have the key that the user has confirmed.
    SshKey,
    /// Rustgres does not support the statement.
    Rejected,
    /// The result is closed. Running the query again gives a new one.
    Expired,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PgFail {
    pub kind: FailKind,
    pub message: String,
    pub detail: Option<String>,
    pub hint: Option<String>,
    pub sqlstate: Option<String>,
    /// A UTF-16 offset into the submitted script.
    pub position: Option<usize>,
}

impl PgFail {
    pub fn new(kind: FailKind, message: impl Into<String>) -> Self {
        let message = message.into();
        PgFail { kind, message, detail: None, hint: None, sqlstate: None, position: None }
    }

    pub fn is(&self, state: &SqlState) -> bool {
        self.sqlstate.as_deref() == Some(state.code())
    }
}

/// The position Postgres reported, in characters from 1.
pub fn char_position(e: &tokio_postgres::Error) -> Option<u32> {
    match e.as_db_error()?.position()? {
        ErrorPosition::Original(position) => Some(*position),
        ErrorPosition::Internal { .. } => None,
    }
}

impl From<tokio_postgres::Error> for PgFail {
    fn from(e: tokio_postgres::Error) -> Self {
        if let Some(db) = e.as_db_error() {
            // FATAL and PANIC end the connection.
            let lost = !matches!(db.severity(), "ERROR")
                && db.parsed_severity() != Some(tokio_postgres::error::Severity::Error);
            return PgFail {
                kind: if lost { FailKind::Connection } else { FailKind::Sql },
                message: db.message().to_owned(),
                detail: db.detail().map(str::to_owned),
                hint: db.hint().map(str::to_owned),
                sqlstate: Some(db.code().code().to_owned()),
                position: None,
            };
        }
        let mut message = e.to_string();
        let mut kind = FailKind::Connection;
        let mut source = std::error::Error::source(&e);
        while let Some(cause) = source {
            let text = cause.to_string();
            if !message.contains(&text) {
                message = format!("{message}: {text}");
            }
            if let Some(io) = cause.downcast_ref::<std::io::Error>()
                && io.kind() == std::io::ErrorKind::ConnectionRefused
            {
                kind = FailKind::Refused;
            }
            source = cause.source();
        }
        PgFail::new(kind, message)
    }
}
