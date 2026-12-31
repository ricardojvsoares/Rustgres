//! Writes rows as the text of a file, one row at a time.

mod script;

use super::event::{ColumnInfo, Styles};
use script::Script;
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Format {
    Csv,
    Tsv,
    Json,
    Jsonl,
    Markdown,
    Insert,
    Copy,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Tsv => "tsv",
            Format::Json => "json",
            Format::Jsonl => "jsonl",
            Format::Markdown => "md",
            Format::Insert | Format::Copy => "sql",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Format::Csv => "text/csv; charset=utf-8",
            Format::Tsv => "text/tab-separated-values; charset=utf-8",
            Format::Json => "application/json",
            Format::Jsonl => "application/jsonl",
            Format::Markdown => "text/markdown; charset=utf-8",
            Format::Insert | Format::Copy => "application/sql",
        }
    }

    pub fn is_script(self) -> bool {
        matches!(self, Format::Insert | Format::Copy)
    }
}

/// What the user chose for a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choices {
    pub format: Format,
    /// Where a script writes the rows.
    pub table: Option<Target>,
    /// Whether texts that a spreadsheet could run get a `'` before them.
    pub harmless_formulas: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub schema: String,
    pub name: String,
}

/// What a column's values are, where that decides how they are written.
#[derive(Clone, Copy)]
enum Kind {
    Integer,
    Number,
    Boolean,
    Json,
    Text,
}

impl Kind {
    fn of(column: &ColumnInfo) -> Kind {
        match column.type_name.as_str() {
            "int2" | "int4" | "int8" | "oid" => Kind::Integer,
            "numeric" | "float4" | "float8" => Kind::Number,
            "bool" => Kind::Boolean,
            "json" | "jsonb" => Kind::Json,
            _ => Kind::Text,
        }
    }
}

struct Column {
    /// The heading, or the JSON key with its colon.
    head: Vec<u8>,
    kind: Kind,
}

enum Writer {
    Delimited(Delimited),
    Json { first: bool },
    Jsonl,
    Markdown,
    Script(Box<Script>),
}

pub struct Encoder {
    writer: Writer,
    /// Empty for a script, which has its own.
    columns: Vec<Column>,
}

impl Encoder {
    /// Fails when the choices do not fit the columns, and says why.
    pub fn new(
        choices: &Choices,
        columns: &[ColumnInfo],
        styles: &Styles,
    ) -> Result<Encoder, String> {
        let harmless = choices.harmless_formulas;
        if choices.format.is_script() {
            styles.fit_a_script()?;
        }
        let writer = match choices.format {
            Format::Csv => Writer::Delimited(Delimited { delimiter: ',', harmless }),
            Format::Tsv => Writer::Delimited(Delimited { delimiter: '\t', harmless }),
            _ if harmless => {
                return Err("Formulas can be made harmless only in CSV and TSV.".into());
            }
            Format::Json => Writer::Json { first: true },
            Format::Jsonl => Writer::Jsonl,
            Format::Markdown => Writer::Markdown,
            Format::Insert | Format::Copy => Writer::Script(Box::new(Script::new(
                choices.format,
                choices.table.as_ref(),
                columns,
            )?)),
        };
        if columns.is_empty()
            && !matches!(choices.format, Format::Csv | Format::Json | Format::Jsonl)
        {
            return Err(
                "A result without columns can be exported only as CSV, JSON or JSONL.".into()
            );
        }
        let heads: Vec<Vec<u8>> = match &writer {
            Writer::Delimited(how) => columns.iter().map(|c| how.text(&c.name)).collect(),
            Writer::Json { .. } | Writer::Jsonl => unique(columns, usize::MAX)
                .iter()
                .map(|name| [json(name), b":".to_vec()].concat())
                .collect(),
            Writer::Markdown => columns.iter().map(|c| markdown(&c.name)).collect(),
            Writer::Script(_) => Vec::new(),
        };
        let columns = columns.iter().zip(heads);
        let columns = columns.map(|(column, head)| Column { head, kind: Kind::of(column) });
        Ok(Encoder { writer, columns: columns.collect() })
    }

    /// Writes only the `INSERT` statements, without a transaction around them, to paste them among
    /// others. Changes no other format.
    pub fn bare(mut self) -> Encoder {
        if let Writer::Script(script) = &mut self.writer {
            script.bare();
        }
        self
    }

    pub fn head(&self) -> Vec<u8> {
        let heads = self.columns.iter().map(|c| c.head.clone());
        match &self.writer {
            Writer::Delimited(how) => how.line(heads),
            Writer::Json { .. } => b"[\n".to_vec(),
            Writer::Jsonl => Vec::new(),
            Writer::Markdown => {
                let mut out = table_line(heads);
                out.extend(table_line(self.columns.iter().map(|_| b"---".to_vec())));
                out
            }
            Writer::Script(script) => script.head(),
        }
    }

    pub fn row(&mut self, values: &[Option<&str>]) -> Vec<u8> {
        self.row_with(values, |_| false)
    }

    /// Writes a row that may lack values, which is not the same as NULL. Only an `INSERT` can say
    /// that Postgres shall fill them in.
    pub fn row_with(&mut self, values: &[Option<&str>], lacks: impl Fn(usize) -> bool) -> Vec<u8> {
        match &mut self.writer {
            Writer::Delimited(how) => {
                let field = |(column, value): (&Column, &Option<&str>)| {
                    value.map_or(Vec::new(), |text| how.value(column.kind, text))
                };
                how.line(self.columns.iter().zip(values).map(field))
            }
            Writer::Json { first } => {
                let mut out = if *first { Vec::new() } else { b",\n".to_vec() };
                *first = false;
                object(&self.columns, values, &mut out);
                out
            }
            Writer::Jsonl => {
                let mut out = Vec::new();
                object(&self.columns, values, &mut out);
                // Texts have theirs escaped, so these stand between the parts of a `json` value.
                for byte in out.iter_mut().filter(|byte| matches!(byte, b'\n' | b'\r')) {
                    *byte = b' ';
                }
                out.push(b'\n');
                out
            }
            Writer::Markdown => {
                table_line(values.iter().map(|v| v.map_or(b"*NULL*".to_vec(), markdown)))
            }
            Writer::Script(script) => script.row(values, lacks),
        }
    }

    pub fn tail(&self) -> Vec<u8> {
        match &self.writer {
            Writer::Json { first: true } => b"]\n".to_vec(),
            Writer::Json { first: false } => b"\n]\n".to_vec(),
            Writer::Script(script) => script.tail(),
            Writer::Delimited(_) | Writer::Jsonl | Writer::Markdown => Vec::new(),
        }
    }
}

/// CSV, also with another delimiter.
struct Delimited {
    delimiter: char,
    harmless: bool,
}

impl Delimited {
    fn line(&self, fields: impl Iterator<Item = Vec<u8>>) -> Vec<u8> {
        let mut out = fields.collect::<Vec<_>>().join(&(self.delimiter as u8));
        out.extend(b"\r\n");
        out
    }

    fn value(&self, kind: Kind, text: &str) -> Vec<u8> {
        match kind {
            Kind::Integer | Kind::Number => self.plain(text),
            Kind::Boolean | Kind::Json | Kind::Text => self.text(text),
        }
    }

    fn text(&self, text: &str) -> Vec<u8> {
        match self.harmless {
            true if is_formula(text) => quoted(&format!("'{text}")),
            true => quoted(text),
            false => self.plain(text),
        }
    }

    /// NULL is an empty field, so an empty text gets quotes.
    fn plain(&self, text: &str) -> Vec<u8> {
        let edge = |c: Option<char>| c.is_some_and(char::is_whitespace);
        let plain = !text.is_empty()
            && !text.contains(['"', self.delimiter, '\r', '\n'])
            && !edge(text.chars().next())
            && !edge(text.chars().next_back());
        if plain { text.as_bytes().to_vec() } else { quoted(text) }
    }
}

fn quoted(text: &str) -> Vec<u8> {
    format!("\"{}\"", text.replace('"', "\"\"")).into_bytes()
}

/// Whether a spreadsheet could run the text.
fn is_formula(text: &str) -> bool {
    text.starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠', '\t', '\r', '\n'])
}

/// Writes a row as a JSON object.
fn object(columns: &[Column], values: &[Option<&str>], out: &mut Vec<u8>) {
    out.push(b'{');
    for (i, (column, value)) in columns.iter().zip(values).enumerate() {
        if i > 0 {
            out.push(b',');
        }
        out.extend(&column.head);
        match (column.kind, value) {
            (_, None) => out.extend(b"null"),
            (Kind::Integer | Kind::Number, Some(text)) if is_number(text) => {
                out.extend(text.as_bytes())
            }
            (Kind::Boolean, Some("t" | "true")) => out.extend(b"true"),
            (Kind::Boolean, Some("f" | "false")) => out.extend(b"false"),
            (Kind::Json, Some(text)) if is_json(text) => out.extend(text.as_bytes()),
            (_, Some(text)) => out.extend(json(text)),
        }
    }
    out.push(b'}');
}

fn json(text: &str) -> Vec<u8> {
    serde_json::to_vec(text).unwrap_or_default()
}

/// Whether the text is a number in JSON and in SQL. NaN and the infinities are not, and neither is
/// much of what can be typed into the grid.
///
/// Every number of an export comes here, so it looks at each byte once.
fn is_number(text: &str) -> bool {
    fn after_digits(bytes: &[u8]) -> Option<&[u8]> {
        let digits = bytes.iter().take_while(|byte| byte.is_ascii_digit()).count();
        (digits > 0).then(|| &bytes[digits..])
    }
    let end = || {
        let mut rest = match text.strip_prefix('-').unwrap_or(text).as_bytes() {
            // JSON has no zeros in front of other digits.
            [b'0', rest @ ..] => rest,
            digits => after_digits(digits)?,
        };
        if let [b'.', fraction @ ..] = rest {
            rest = after_digits(fraction)?;
        }
        if let [b'e' | b'E', b'+' | b'-', exponent @ ..] | [b'e' | b'E', exponent @ ..] = rest {
            rest = after_digits(exponent)?;
        }
        Some(rest)
    };
    end().is_some_and(<[u8]>::is_empty)
}

/// Always true for whole values. The browser may hold only the start of a long one.
fn is_json(text: &str) -> bool {
    serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok()
}

fn table_line(cells: impl Iterator<Item = Vec<u8>>) -> Vec<u8> {
    let mut out = b"|".to_vec();
    for cell in cells {
        out.push(b' ');
        out.extend(cell);
        out.extend(b" |");
    }
    out.push(b'\n');
    out
}

/// A cell of a table in Markdown, as GitHub reads it.
fn markdown(text: &str) -> Vec<u8> {
    let mut out = String::with_capacity(text.len());
    for c in text.replace("\r\n", "\n").chars() {
        match c {
            '\n' | '\r' => out.push_str("<br>"),
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '|' | '~' | '&' | '$' => {
                out.extend(['\\', c]);
            }
            c => out.push(c),
        }
    }
    out.into_bytes()
}

/// Numbers repeated names, because a JSON object or a table can hold each name only once. Cuts a
/// name so that it has at most `limit` bytes with its number.
fn unique(columns: &[ColumnInfo], limit: usize) -> Vec<String> {
    let given: HashSet<&str> = columns.iter().map(|c| c.name.as_str()).collect();
    let mut used = HashSet::new();
    let numbered = |name: &str, n: usize| {
        let number = format!("_{n}");
        let end = name.floor_char_boundary(limit.saturating_sub(number.len()));
        format!("{}{number}", &name[..end])
    };
    let name = |column: &ColumnInfo| {
        let mut name = column.name.clone();
        let mut n = 2;
        while !used.insert(name.clone()) {
            name = numbered(&column.name, n);
            while given.contains(name.as_str()) {
                n += 1;
                name = numbered(&column.name, n);
            }
            n += 1;
        }
        name
    };
    columns.iter().map(name).collect()
}
