//! Writes rows as SQL that puts them into a table again.

use super::{Format, Kind, Target, is_number, unique};
use crate::pg::{
    ddl::literal,
    edit::quote,
    event::{ColumnInfo, Fill, Styles},
};

/// The most rows and bytes in one `INSERT`, so that an error still points near its row.
const MAX_ROWS: usize = 500;
const MAX_BYTES: usize = 1024 * 1024;
/// Postgres cuts longer names, and could then find another table.
const MAX_NAME: usize = 63;

pub(super) struct Script {
    /// Whether it is one `COPY` instead of many `INSERT`s.
    copy: bool,
    /// The settings that the values need.
    settings: String,
    /// What stands before the rows of each statement.
    start: String,
    /// Which values are written, and what they are.
    places: Vec<(usize, Kind)>,
    /// How many rows and bytes the open `INSERT` has.
    rows: usize,
    bytes: usize,
}

impl Script {
    pub fn new(
        format: Format,
        table: Option<&Target>,
        columns: &[ColumnInfo],
        styles: &Styles,
    ) -> Result<Script, String> {
        let copy = format == Format::Copy;
        let table = target(table)?;
        let mut names = Vec::new();
        let mut places = Vec::new();
        for ((place, column), name) in columns.iter().enumerate().zip(unique(columns)) {
            if name.contains('\0') {
                return Err("The name of a column holds a zero character.".into());
            }
            // Postgres works these out itself, and takes no value for them.
            if column.fill != Some(Fill::Generated) {
                names.push(quote(&name));
                places.push((place, Kind::of(column)));
            }
        }
        if places.is_empty() && !columns.is_empty() {
            let message = "Postgres generates all columns of this table, so a script would have \
                           nothing to write.";
            return Err(message.into());
        }
        let names = names.join(", ");
        let insist = match columns.iter().any(|column| column.fill == Some(Fill::Identity)) {
            true => " OVERRIDING SYSTEM VALUE",
            false => "",
        };
        let start = match copy {
            true => format!("COPY {table} ({names}) FROM stdin;\n"),
            false => format!("INSERT INTO {table} ({names}){insist} VALUES\n"),
        };
        let mut settings = String::new();
        for (name, value) in [("DateStyle", &styles.date), ("IntervalStyle", &styles.interval)] {
            if let Some(value) = value {
                settings += &format!("SET LOCAL {name} = {};\n", literal(value));
            }
        }
        Ok(Script { copy, settings, start, places, rows: 0, bytes: 0 })
    }

    pub fn head(&self) -> Vec<u8> {
        // Without the first line, many versions of psql run the rows as SQL when COPY fails at once.
        let (stop, start) = match self.copy {
            true => ("\\set ON_ERROR_STOP on\n", self.start.as_str()),
            false => ("", ""),
        };
        let settings = &self.settings;
        format!("{stop}BEGIN;\nSET LOCAL client_encoding = 'UTF8';\n{settings}{start}").into_bytes()
    }

    pub fn row(&mut self, values: &[Option<&str>]) -> Vec<u8> {
        let places = self.places.iter();
        let values = places.map(|(place, kind)| (*kind, values.get(*place).copied().flatten()));
        if self.copy {
            let fields: Vec<String> = values.map(|(_, value)| field(value)).collect();
            return format!("{}\n", fields.join("\t")).into_bytes();
        }
        let values: Vec<String> = values.map(|(kind, value)| constant(kind, value)).collect();
        let row = format!("({})", values.join(", "));
        let full = self.rows == MAX_ROWS || self.bytes + row.len() > MAX_BYTES;
        let before = match self.rows {
            0 => self.start.clone(),
            _ if full => format!(";\n{}", self.start),
            _ => ",\n".into(),
        };
        if full {
            (self.rows, self.bytes) = (0, 0);
        }
        self.rows += 1;
        self.bytes += row.len();
        [before, row].concat().into_bytes()
    }

    pub fn tail(&self) -> Vec<u8> {
        let end = match (self.copy, self.rows) {
            (true, _) => "\\.\n",
            (false, 0) => "",
            (false, _) => ";\n",
        };
        format!("{end}COMMIT;\n").into_bytes()
    }
}

/// The quoted name of the table.
fn target(table: Option<&Target>) -> Result<String, String> {
    let missing = "Give the schema and the name of the table that the script writes to.";
    let Target { schema, name } = table.ok_or(missing)?;
    for name in [schema, name] {
        if name.is_empty() {
            return Err(missing.into());
        }
        if name.contains('\0') {
            return Err("The name of the table holds a zero character.".into());
        }
        if name.len() > MAX_NAME {
            return Err(format!(
                "The name \"{name}\" is longer than {MAX_NAME} bytes, and Postgres would cut it."
            ));
        }
    }
    Ok(format!("{}.{}", quote(schema), quote(name)))
}

/// A value in an `INSERT`. Postgres reads a quoted one as the type of its column.
fn constant(kind: Kind, value: Option<&str>) -> String {
    let Some(text) = value else { return "NULL".into() };
    match (kind, text) {
        // SQL has no negative zero, only the text of one.
        (Kind::Number, text) if is_number(text) && text != "-0" => text.into(),
        (Kind::Boolean, "t") => "true".into(),
        (Kind::Boolean, "f") => "false".into(),
        // Editors change line breaks, also that of Rustgres. An escaped one stays as it is.
        (_, text) if text.contains(['\r', '\n']) => {
            let escaped = text.replace('\\', "\\\\").replace('\'', "''");
            format!("E'{}'", escaped.replace('\r', "\\r").replace('\n', "\\n"))
        }
        (_, text) => literal(text),
    }
}

/// A value in the text format of `COPY`.
fn field(value: Option<&str>) -> String {
    let Some(text) = value else { return "\\N".into() };
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}
