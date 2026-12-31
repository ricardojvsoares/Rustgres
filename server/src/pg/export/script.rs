//! Writes rows as SQL that puts them into a table again.
//!
//! People paste scripts into an interactive `psql`. When a `COPY` fails there, `psql` reads its rows
//! as commands. So no row has a character that ends a statement or begins a command that exists, and
//! none begins like a statement. What stays open: a terminal can cut a long pasted line, which loses
//! data and could end a text of an `INSERT` in the wrong place, so `psql -f` is the safe way.

use super::{Format, Kind, Target, is_number, unique};
use crate::pg::{
    ddl::literal,
    edit::quote,
    event::{ColumnInfo, Fill},
};
use std::fmt::Write;

/// The most rows and bytes in one `INSERT`, so that an error still points near its row.
const MAX_ROWS: usize = 500;
const MAX_BYTES: usize = 1024 * 1024;
/// Postgres cuts longer names, and could then find another table.
const MAX_NAME: usize = 63;

/// Fails before `COMMIT` where `\xc2\x85` would be two characters.
const ONLY_UTF8: &str = "DO $$BEGIN IF current_setting('server_encoding') NOT IN ('UTF8', 'SQL_ASCII') \
     THEN RAISE 'These rows need a database in UTF8. Export them as INSERT.'; END IF; END$$;\n";

pub(super) struct Script {
    /// Whether it is one `COPY` instead of many `INSERT`s.
    copy: bool,
    /// What stands before the rows of each statement.
    start: String,
    /// Which values are written, and what they are.
    places: Vec<(usize, Kind)>,
    /// Whether a value of `COPY` has bytes that are right only in UTF-8.
    utf8: bool,
    /// Whether the statements stand alone, without a transaction around them.
    bare: bool,
    /// How many rows and bytes the open `INSERT` has.
    rows: usize,
    bytes: usize,
}

impl Script {
    pub fn new(
        format: Format,
        table: Option<&Target>,
        columns: &[ColumnInfo],
    ) -> Result<Script, String> {
        let copy = format == Format::Copy;
        let table = target(table)?;
        let mut names = Vec::new();
        let mut places = Vec::new();
        for ((place, column), name) in columns.iter().enumerate().zip(unique(columns, MAX_NAME)) {
            if name.contains('\0') {
                return Err("The name of a column holds a zero character.".into());
            }
            // Postgres works these out itself, and takes no value for them.
            if column.fill != Some(Fill::Generated) {
                column.fit_a_script()?;
                names.push(identifier(&name));
                places.push((place, Kind::of(column)));
            }
        }
        if places.is_empty() && !columns.is_empty() {
            let message = "Postgres generates all of these columns, so a script would have \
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
        Ok(Script { copy, start, places, utf8: false, bare: false, rows: 0, bytes: 0 })
    }

    /// Leaves out what stands around the `INSERT`s. A `COPY` needs it.
    pub fn bare(&mut self) {
        self.bare = !self.copy;
    }

    pub fn head(&self) -> Vec<u8> {
        if self.bare {
            return Vec::new();
        }
        // Without the first line, many versions of psql run the rows as SQL when COPY fails at once.
        let (stop, start) = match self.copy {
            true => ("\\set ON_ERROR_STOP on\n", self.start.as_str()),
            false => ("", ""),
        };
        format!("{stop}BEGIN;\nSET LOCAL client_encoding = 'UTF8';\n{start}").into_bytes()
    }

    /// `lacks` tells which columns have no value, not even NULL.
    pub fn row(&mut self, values: &[Option<&str>], lacks: impl Fn(usize) -> bool) -> Vec<u8> {
        let value = |place: usize| values.get(place).copied().flatten();
        let places = self.places.iter();
        if self.copy {
            let values: Vec<Option<&str>> = places.map(|(place, _)| value(*place)).collect();
            let odd = |text: &&str| text.contains(|c: char| c.is_control() && !c.is_ascii());
            self.utf8 |= values.iter().flatten().any(odd);
            let fields: Vec<String> = values.into_iter().map(field).collect();
            return line(&fields.join("\t")).into_bytes();
        }
        let written = |(place, kind): &(usize, Kind)| match lacks(*place) {
            true => "DEFAULT".into(),
            false => constant(*kind, value(*place)),
        };
        let values: Vec<String> = places.map(written).collect();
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
            (true, _) if self.utf8 => &format!("\\.\n{ONLY_UTF8}"),
            (true, _) => "\\.\n",
            (false, 0) => "",
            (false, _) => ";\n",
        };
        let commit = if self.bare { "" } else { "COMMIT;\n" };
        format!("{end}{commit}").into_bytes()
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
    Ok(format!("{}.{}", identifier(schema), identifier(name)))
}

/// A value in an `INSERT`. Postgres reads a quoted one as the type of its column.
fn constant(kind: Kind, value: Option<&str>) -> String {
    let Some(text) = value else { return "NULL".into() };
    match (kind, text) {
        // SQL has no negative zero, only the text of one.
        (Kind::Number, text) if is_number(text) && text != "-0" => text.into(),
        // Postgres rounds other numbers here, and refuses them as a text, as when a user types them.
        (Kind::Integer, text) if is_number(text) && !text.contains(['.', 'e', 'E']) => text.into(),
        (Kind::Boolean, "t") => "true".into(),
        (Kind::Boolean, "f") => "false".into(),
        // Editors change line breaks, also that of Rustgres, and terminals act on such characters.
        (_, text) if text.contains(is_control) => {
            let mut out = String::from("E'");
            for c in text.chars() {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '\'' => out.push_str("''"),
                    '\t' => out.push_str("\\t"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    c if is_control(c) => {
                        // Right in every encoding that has the character.
                        let _ = write!(out, "\\u{:04x}", u32::from(c));
                    }
                    c => out.push(c),
                }
            }
            out + "'"
        }
        (_, text) => literal(text),
    }
}

/// A value in the text format of `COPY`.
fn field(value: Option<&str>) -> String {
    let Some(text) = value else { return "\\N".into() };
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            // `\t` and others are also commands of psql. After one that it does not know, such as
            // `\x09`, it skips the rest of the line.
            '\\' | ';' | '`' => hex(&mut out, c),
            c if is_control(c) => hex(&mut out, c),
            // The name of a variable of psql would follow. A time stays as it is.
            ':' if !chars.peek().is_some_and(char::is_ascii_digit) => hex(&mut out, c),
            c => out.push(c),
        }
    }
    out
}

/// A row of `COPY`. Nothing that begins with a digit is a statement, whatever follows, and the same
/// goes for other than ASCII. Any other first character is escaped.
fn line(fields: &str) -> String {
    let values = fields.trim_start_matches('\t');
    let (tabs, _) = fields.split_at(fields.len() - values.len());
    let mut out = String::with_capacity(fields.len() + 4);
    out.push_str(tabs);
    let mut rest = values.chars();
    match rest.next() {
        Some(c) if c.is_ascii() && !c.is_ascii_digit() && c != '\\' => {
            hex(&mut out, c);
            out.push_str(rest.as_str());
        }
        _ => out.push_str(values),
    }
    out.push('\n');
    out
}

/// A quoted name. Only this form of one can hold escapes.
fn identifier(name: &str) -> String {
    if !name.contains(is_control) {
        return quote(name);
    }
    let mut out = String::new();
    for c in name.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            c if is_control(c) => {
                let _ = write!(out, "\\{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    format!("U&{}", quote(&out))
}

/// Terminals and their line editors act on these. U+0088 deletes a word, which can be an escape.
fn is_control(c: char) -> bool {
    c.is_control()
}

/// Writes the bytes of a character as escapes. They have two digits, so that no other can follow.
fn hex(out: &mut String, c: char) {
    for byte in c.encode_utf8(&mut [0; 4]).bytes() {
        let _ = write!(out, "\\x{byte:02x}");
    }
}
