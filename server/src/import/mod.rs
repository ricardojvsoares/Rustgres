//! Reads rows from a file that arrives in parts.

pub mod csv;
pub mod detect;
pub mod json;

use serde::{Deserialize, Serialize};
use std::mem;

/// The most columns that a Postgres table can have.
pub const MAX_COLUMNS: usize = 1600;
/// The most bytes in one row, so that a forgotten quote cannot fill the memory.
pub const MAX_ROW: usize = 16 * 1024 * 1024;

/// How much memory stays reserved for the next row after a long one.
const MAX_KEPT: usize = 1024 * 1024;
/// The most bytes in all names of a JSON file, because they stay in memory.
const MAX_NAMES: usize = 1024 * 1024;

/// The most empty lines before the first row of a CSV file without names. They become rows all at
/// once when that row turns out to have one column.
pub const MAX_EMPTY: u64 = 1_000_000;

/// The most bytes of a text that a message repeats.
pub const MAX_MESSAGE: usize = 500;

const BYTE_ORDER_MARK: &[u8] = b"\xef\xbb\xbf";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Format {
    Csv(Csv),
    Json,
    Jsonl,
}

/// Missing fields take the defaults of the spec.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Csv {
    pub delimiter: char,
    /// `None` when no field is quoted.
    pub quote: Option<char>,
    /// `None` when a quote is escaped by doubling it.
    pub escape: Option<char>,
    pub header: bool,
    pub null_text: String,
}

impl Default for Csv {
    fn default() -> Csv {
        Csv {
            delimiter: ',',
            quote: Some('"'),
            escape: None,
            header: true,
            null_text: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Null,
    /// The JSON object does not have the name.
    Missing,
    Text(String),
    /// A JSON number, as it was written.
    Number(String),
    Bool(bool),
    /// A JSON object or list, as it was written.
    Json(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Counts the rows of data from 1, invalid ones included.
    pub number: u64,
    /// The line of the file where the row starts, from 1.
    pub line: u64,
    /// In the order of `Reader::columns`, or why the row is invalid. JSON rows end at the
    /// last column known when they were read, and the later ones are missing.
    pub values: Result<Vec<Value>, String>,
}

/// Why the rest of a file cannot be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Broken {
    pub line: u64,
    pub message: String,
}

impl Broken {
    fn new(line: u64, message: impl Into<String>) -> Broken {
        Broken { line, message: message.into() }
    }

    fn too_large(line: u64) -> Broken {
        Broken::new(line, format!("The row is larger than {} MB.", MAX_ROW / 1024 / 1024))
    }

    fn too_many_columns(line: u64) -> Broken {
        Broken::new(
            line,
            format!("The file has more than {MAX_COLUMNS} columns, which Postgres does not allow."),
        )
    }

    fn names_too_large(line: u64) -> Broken {
        let limit = MAX_NAMES / 1024 / 1024;
        Broken::new(line, format!("The names in the file take more than {limit} MB."))
    }

    fn not_utf8(line: u64) -> Broken {
        Broken::new(line, "The row holds bytes that are not UTF-8 text.")
    }
}

/// Cuts a long message, or a long name in one. Both can be as long as a row, and a file can have
/// very many mistakes.
pub fn shorten(text: &str) -> String {
    match text.get(..text.floor_char_boundary(MAX_MESSAGE)) {
        Some(start) if start.len() < text.len() => format!("{start}…"),
        _ => text.to_owned(),
    }
}

/// Adds to the text of an unfinished row. A row has a limit, so its buffer needs no more either,
/// though `Vec` would double it.
fn append(row: &mut Vec<u8>, more: &[u8]) {
    let needed = row.len() + more.len();
    if needed > row.capacity() {
        let wanted = (row.capacity() * 2).min(MAX_ROW).max(needed);
        row.reserve_exact(wanted - row.len());
    }
    row.extend_from_slice(more);
}

/// Makes room for the next row, and gives the memory of a long one back.
fn clear(row: &mut Vec<u8>) {
    row.clear();
    row.shrink_to(MAX_KEPT);
}

/// Takes each row, with the names of the columns that are known by then.
type Each<'a> = &'a mut dyn FnMut(&[String], Row);

/// Where a parser of any format puts what it reads.
struct Table<'a> {
    columns: &'a mut Vec<String>,
    count: &'a mut u64,
    each: Each<'a>,
}

impl Table<'_> {
    fn add(&mut self, line: u64, values: Result<Vec<Value>, String>) {
        *self.count += 1;
        (self.each)(self.columns, Row { number: *self.count, line, values });
    }
}

enum Parser {
    Csv(Box<csv::Parser>),
    Json(json::List),
    Jsonl(json::Lines),
}

impl Parser {
    fn push(&mut self, part: &[u8], table: &mut Table) -> Result<(), Broken> {
        match self {
            Parser::Csv(parser) => parser.push(part, table),
            Parser::Json(parser) => parser.push(part, table),
            Parser::Jsonl(parser) => parser.push(part, table),
        }
    }

    fn finish(&mut self, table: &mut Table) -> Result<(), Broken> {
        match self {
            Parser::Csv(parser) => parser.finish(table),
            Parser::Json(parser) => parser.finish(table),
            Parser::Jsonl(parser) => parser.finish(table),
        }
    }
}

/// Reads one file. The bytes must be UTF-8.
pub struct Reader {
    parser: Parser,
    columns: Vec<String>,
    count: u64,
    /// How much of the byte order mark was found.
    mark: usize,
    broken: Option<Broken>,
}

impl Reader {
    /// Fails when the options contradict each other.
    pub fn new(format: &Format) -> Result<Reader, String> {
        let parser = match format {
            Format::Csv(options) => Parser::Csv(Box::new(csv::Parser::new(options)?)),
            Format::Json => Parser::Json(json::List::new()),
            Format::Jsonl => Parser::Jsonl(json::Lines::new()),
        };
        Ok(Reader { parser, columns: Vec::new(), count: 0, mark: 0, broken: None })
    }

    /// Takes the next part and calls `each` with every row that it completes, and with the names
    /// known by then.
    ///
    /// Rows can take far more memory than their text, so they are handed over one by one.
    pub fn push(
        &mut self,
        part: &[u8],
        mut each: impl FnMut(&[String], Row),
    ) -> Result<(), Broken> {
        self.run(|reader| reader.read(part, &mut each))
    }

    /// Ends the file. Its last row comes only now when no line break follows it.
    pub fn finish(&mut self, mut each: impl FnMut(&[String], Row)) -> Result<(), Broken> {
        self.run(|reader| {
            reader.end_mark(&mut each)?;
            let (parser, mut table) = reader.parts(&mut each);
            parser.finish(&mut table)
        })
    }

    /// Unique names. Grows while a JSON file is read.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    fn run(&mut self, work: impl FnOnce(&mut Reader) -> Result<(), Broken>) -> Result<(), Broken> {
        if self.broken.is_none() {
            self.broken = work(self).err();
        }
        self.broken.clone().map_or(Ok(()), Err)
    }

    fn parts<'a>(&'a mut self, each: Each<'a>) -> (&'a mut Parser, Table<'a>) {
        (&mut self.parser, Table { columns: &mut self.columns, count: &mut self.count, each })
    }

    fn read(&mut self, mut part: &[u8], each: Each) -> Result<(), Broken> {
        while let (Some(expected), Some((byte, rest))) =
            (BYTE_ORDER_MARK.get(self.mark), part.split_first())
        {
            if byte != expected {
                self.end_mark(each)?;
                break;
            }
            self.mark += 1;
            part = rest;
        }
        let (parser, mut table) = self.parts(each);
        parser.push(part, &mut table)
    }

    /// Reads bytes that only began like a byte order mark as text.
    fn end_mark(&mut self, each: Each) -> Result<(), Broken> {
        let found = mem::replace(&mut self.mark, BYTE_ORDER_MARK.len());
        match BYTE_ORDER_MARK.split_at_checked(found) {
            Some((text, [_, ..])) => {
                let (parser, mut table) = self.parts(each);
                parser.push(text, &mut table)
            }
            _ => Ok(()),
        }
    }
}
