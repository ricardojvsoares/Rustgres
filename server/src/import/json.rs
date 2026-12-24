//! Reads the objects of a JSON list, or of the lines of a JSONL file.

use super::{Broken, MAX_COLUMNS, MAX_NAMES, MAX_ROW, Table, Value, append, clear, shorten};
use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use std::{borrow::Cow, collections::HashMap, fmt};

/// Reads a file with one object on each line.
pub(super) struct Lines {
    objects: Objects,
    /// The line so far, when it began in an earlier part.
    rest: Vec<u8>,
    line: u64,
    /// The byte before the next one. Tells whether an LF belongs to a CR.
    last: u8,
}

impl Lines {
    pub fn new() -> Lines {
        Lines { objects: Objects::default(), rest: Vec::new(), line: 1, last: 0 }
    }

    pub fn push(&mut self, mut part: &[u8], table: &mut Table) -> Result<(), Broken> {
        while let Some(end) = part.iter().position(|&byte| byte == b'\r' || byte == b'\n') {
            let (text, rest) = part.split_at(end);
            let (line_break, rest) = rest.split_at(1);
            let before = text.last().copied().unwrap_or(self.last);
            if before != b'\r' || line_break != b"\n" {
                self.end_line(text, table)?;
                self.line += 1;
            }
            self.last = line_break.last().copied().unwrap_or_default();
            part = rest;
        }
        self.last = part.last().copied().unwrap_or(self.last);
        keep(&mut self.rest, part, self.line)
    }

    pub fn finish(&mut self, table: &mut Table) -> Result<(), Broken> {
        self.end_line(b"", table)
    }

    fn end_line(&mut self, end: &[u8], table: &mut Table) -> Result<(), Broken> {
        let line = join(&mut self.rest, end, self.line)?;
        if line.iter().any(|byte| !matches!(byte, b' ' | b'\t')) {
            let text = str::from_utf8(line).map_err(|_| Broken::not_utf8(self.line))?;
            match self.objects.read(text, self.line, table) {
                Err(Mistake::Json(_)) => {
                    let message = match serde_json::from_str::<IgnoredAny>(text).is_ok() {
                        true => "The line holds JSON, but not an object.",
                        false => "The line is not valid JSON.",
                    };
                    table.add(self.line, Err(message.into()));
                }
                Err(Mistake::Names(broken)) => return Err(broken),
                Ok(()) => {}
            }
        }
        clear(&mut self.rest);
        Ok(())
    }
}

/// Where in a list the next byte is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    BeforeList,
    /// After `[`.
    First,
    Object,
    AfterObject,
    AfterComma,
    AfterList,
}

/// Where in an object the next byte is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Inside {
    Brackets,
    Text,
    /// After a backslash in a text.
    Escape,
}

/// Reads a file with a list of objects.
pub(super) struct List {
    objects: Objects,
    place: Place,
    inside: Inside,
    /// How many brackets of the object are open.
    depth: usize,
    /// The object so far, when it began in an earlier part.
    rest: Vec<u8>,
    /// The line of the next byte, or of the start of the object.
    line: u64,
    /// The byte before the next one. Tells whether an LF belongs to a CR.
    last: u8,
}

impl List {
    pub fn new() -> List {
        List {
            objects: Objects::default(),
            place: Place::BeforeList,
            inside: Inside::Brackets,
            depth: 0,
            rest: Vec::new(),
            line: 1,
            last: 0,
        }
    }

    pub fn push(&mut self, mut part: &[u8], table: &mut Table) -> Result<(), Broken> {
        while let Some((&byte, after)) = part.split_first() {
            if self.place != Place::Object {
                self.between(byte)?;
                // The object is read from its bracket on.
                if self.place != Place::Object {
                    self.last = byte;
                    part = after;
                }
                continue;
            }
            let Some(length) = self.object_end(part) else {
                return keep(&mut self.rest, part, self.line);
            };
            let (end, after) = part.split_at(length);
            self.end_object(end, table)?;
            self.last = b'}';
            part = after;
        }
        Ok(())
    }

    pub fn finish(&mut self, _: &mut Table) -> Result<(), Broken> {
        let line = self.line + line_breaks(&self.rest);
        match self.place {
            Place::AfterList => Ok(()),
            Place::BeforeList => Err(Broken::new(line, "The file is empty.")),
            Place::Object => Err(Broken::new(line, "The file ends inside an object.")),
            _ => Err(Broken::new(line, "The file ends before its list does.")),
        }
    }

    fn between(&mut self, byte: u8) -> Result<(), Broken> {
        self.place = match (self.place, byte) {
            (place, b' ' | b'\t') => place,
            (place, b'\n') if self.last == b'\r' => place,
            (place, b'\r' | b'\n') => {
                self.line += 1;
                place
            }
            (Place::BeforeList, b'[') => Place::First,
            (Place::First | Place::AfterComma, b'{') => Place::Object,
            (Place::AfterObject, b',') => Place::AfterComma,
            (Place::First | Place::AfterObject, b']') => Place::AfterList,
            (place, _) => {
                let message = match place {
                    Place::BeforeList => {
                        "A JSON file must hold a list of objects. If each line holds one object, \
                         choose JSONL."
                    }
                    Place::First => "The list may hold only objects.",
                    Place::AfterComma => "An object must follow the comma.",
                    Place::AfterList => "There is more text after the end of the list.",
                    Place::Object | Place::AfterObject => {
                        "A comma or the end of the list must follow an object."
                    }
                };
                return Err(Broken::new(self.line, message));
            }
        };
        Ok(())
    }

    /// Looks for the bracket that closes the object, and returns the length up to it.
    fn object_end(&mut self, part: &[u8]) -> Option<usize> {
        let mut at = 0;
        loop {
            let rest = part.get(at..)?;
            at += 1 + match self.inside {
                Inside::Brackets => {
                    let means = |b: &u8| matches!(b, b'"' | b'{' | b'[' | b'}' | b']');
                    rest.iter().position(means)?
                }
                Inside::Text => rest.iter().position(|b| matches!(b, b'"' | b'\\'))?,
                Inside::Escape => 0,
            };
            // Nothing is there when an escape is cut off by the end of the part.
            let byte = part.get(at - 1)?;
            match (self.inside, byte) {
                (Inside::Escape, _) => self.inside = Inside::Text,
                (Inside::Text, b'\\') => self.inside = Inside::Escape,
                (Inside::Text, _) => self.inside = Inside::Brackets,
                (_, b'"') => self.inside = Inside::Text,
                (_, b'{' | b'[') => self.depth += 1,
                _ => {
                    self.depth -= 1;
                    if self.depth == 0 {
                        return Some(at);
                    }
                }
            }
        }
    }

    fn end_object(&mut self, end: &[u8], table: &mut Table) -> Result<(), Broken> {
        let object = join(&mut self.rest, end, self.line)?;
        let text = str::from_utf8(object).map_err(|_| Broken::not_utf8(self.line))?;
        self.objects.read(text, self.line, table).map_err(|mistake| match mistake {
            Mistake::Json(error) => {
                let line = self.line + line_breaks(before_mistake(text, &error));
                Broken::new(line, "The JSON is not valid here.")
            }
            Mistake::Names(broken) => broken,
        })?;
        self.line += line_breaks(object);
        clear(&mut self.rest);
        self.place = Place::AfterObject;
        Ok(())
    }
}

/// Adds to an unfinished row.
fn keep(rest: &mut Vec<u8>, more: &[u8], line: u64) -> Result<(), Broken> {
    if rest.len() + more.len() > MAX_ROW {
        return Err(Broken::too_large(line));
    }
    append(rest, more);
    Ok(())
}

/// The whole row. It is copied only when it began in an earlier part.
fn join<'a>(rest: &'a mut Vec<u8>, end: &'a [u8], line: u64) -> Result<&'a [u8], Broken> {
    if rest.is_empty() && end.len() <= MAX_ROW {
        return Ok(end);
    }
    keep(rest, end, line)?;
    Ok(rest)
}

/// Counts LF, CR and CRLF.
fn line_breaks(text: &[u8]) -> u64 {
    let mut last = 0;
    let mut count = 0;
    for &byte in text {
        count += u64::from(byte == b'\r' || (byte == b'\n' && last != b'\r'));
        last = byte;
    }
    count
}

/// The text before the byte at which `serde_json` stopped. It counts only LF as a line break.
fn before_mistake<'a>(text: &'a str, error: &serde_json::Error) -> &'a [u8] {
    let lines = text.split_inclusive('\n').take(error.line().saturating_sub(1));
    let length = lines.map(str::len).sum::<usize>() + error.column();
    text.as_bytes().get(..length.saturating_sub(1)).unwrap_or(text.as_bytes())
}

/// Why no row could be added.
enum Mistake {
    Json(serde_json::Error),
    /// There are too many names, or they are too long.
    Names(Broken),
}

/// Turns objects into rows, and remembers which column each name has.
#[derive(Default)]
struct Objects {
    places: HashMap<String, usize>,
    /// How many bytes all names take.
    size: usize,
}

impl Objects {
    /// Adds one row, and columns for its new names when it is valid.
    fn read(&mut self, text: &str, line: u64, table: &mut Table) -> Result<(), Mistake> {
        let mut values: Vec<Option<Value>> = vec![None; self.places.len()];
        let mut added: HashMap<Cow<str>, usize> = HashMap::new();
        let mut invalid = None;
        let mut too_many = false;
        each_pair(text, |name, raw| {
            // The rest is still read, because a mistake in it matters more.
            if invalid.is_some() || too_many {
                return;
            }
            let known = self.places.get(name.as_ref()).or_else(|| added.get(&name)).copied();
            let place = known.unwrap_or(values.len());
            match value(&name, raw) {
                Err(reason) => invalid = Some(reason),
                Ok(value) => match values.get_mut(place) {
                    Some(Some(_)) => {
                        let name = shorten(&name);
                        invalid = Some(format!("The name \"{name}\" appears twice in the row."));
                    }
                    Some(empty) => *empty = Some(value),
                    None if place == MAX_COLUMNS => too_many = true,
                    None => {
                        values.push(Some(value));
                        added.insert(name, place);
                    }
                },
            }
        })
        .map_err(Mistake::Json)?;
        if too_many {
            return Err(Mistake::Names(Broken::too_many_columns(line)));
        }
        if let Some(reason) = invalid {
            table.add(line, Err(reason));
            return Ok(());
        }
        self.size += added.keys().map(|name| name.len()).sum::<usize>();
        if self.size > MAX_NAMES {
            return Err(Mistake::Names(Broken::names_too_large(line)));
        }
        let mut added: Vec<_> = added.into_iter().collect();
        added.sort_unstable_by_key(|(_, place)| *place);
        for (name, place) in added {
            table.columns.push(name.clone().into_owned());
            self.places.insert(name.into_owned(), place);
        }
        let values = values.into_iter().map(|value| value.unwrap_or(Value::Missing)).collect();
        table.add(line, Ok(values));
        Ok(())
    }
}

/// Reads one value, or says why Postgres cannot store it.
fn value(name: &str, raw: &str) -> Result<Value, String> {
    if name.contains('\0') {
        return Err("A name holds a zero character, which Postgres cannot store.".into());
    }
    Ok(match raw.as_bytes().first() {
        Some(b'"') => {
            let cannot = |what| {
                let name = shorten(name);
                format!("The value of \"{name}\" holds {what}, which Postgres cannot store.")
            };
            // Escapes such as `\ud83e` stand for one half of a pair.
            let text: String =
                serde_json::from_str(raw).map_err(|_| cannot("half of a character"))?;
            if text.contains('\0') {
                return Err(cannot("a zero character"));
            }
            Value::Text(text)
        }
        Some(b'{' | b'[') => Value::Json(raw.into()),
        Some(b't') => Value::Bool(true),
        Some(b'f') => Value::Bool(false),
        Some(b'n') => Value::Null,
        _ => Value::Number(raw.into()),
    })
}

/// Calls `each` with every name and value of an object, in order and as they were written.
fn each_pair<'a>(
    text: &'a str,
    each: impl FnMut(Cow<'a, str>, &'a str),
) -> Result<(), serde_json::Error> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    deserializer.deserialize_map(Pairs(each))?;
    deserializer.end()
}

struct Pairs<F>(F);

/// Copied only when it has escapes.
#[derive(Deserialize)]
struct Name<'a>(#[serde(borrow)] Cow<'a, str>);

impl<'de, F: FnMut(Cow<'de, str>, &'de str)> Visitor<'de> for Pairs<F> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<(), A::Error> {
        while let Some((Name(name), raw)) = map.next_entry::<Name, &RawValue>()? {
            (self.0)(name, raw.get());
        }
        Ok(())
    }
}

/// Calls `each` with every value of a JSON list, in order. `name` is the column it belongs to.
/// Fails when Postgres cannot store one of them.
pub fn each_item(
    name: &str,
    list: &str,
    each: impl FnMut(Value) -> Result<(), String>,
) -> Result<(), String> {
    let mut result = Ok(());
    let items = Items { name, each, result: &mut result };
    let read = serde_json::Deserializer::from_str(list).deserialize_seq(items);
    read.map_err(|_| format!("The value of \"{}\" is not a valid list.", shorten(name)))?;
    result
}

/// Hands items over one by one, because all of them together can take far more memory than their
/// text.
struct Items<'a, F> {
    name: &'a str,
    each: F,
    result: &'a mut Result<(), String>,
}

impl<'de, F: FnMut(Value) -> Result<(), String>> Visitor<'de> for Items<'_, F> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list")
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut items: A) -> Result<(), A::Error> {
        while let Some(raw) = items.next_element::<&RawValue>()? {
            if self.result.is_ok() {
                *self.result = value(self.name, raw.get()).and_then(&mut self.each);
            }
        }
        Ok(())
    }
}
