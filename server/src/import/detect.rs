//! Suggests a type for each column.

use super::Value;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, MapAccess, SeqAccess, Visitor},
};
use std::{collections::HashSet, fmt, ops::RangeInclusive};

/// How many decimals of a second Postgres keeps.
const DECIMALS: usize = 6;
/// How many of them a value may have when the others are zeros.
const MAX_DECIMALS: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Boolean,
    Bigint,
    Numeric,
    Date,
    Timestamp,
    Timestamptz,
    Uuid,
    Jsonb,
    Text,
}

impl Kind {
    /// Says why a value must not go into a new column of this type, and what helps.
    ///
    /// The type was suggested for the first rows, so a later value has to be written in a way that
    /// leads to the same suggestion. How Postgres would read another one depends on its settings
    /// and version, or a part gets lost. Spaces around the value, years before Christ and a few
    /// words are fine too, because they mean the same everywhere.
    pub fn refuses(self, text: &str) -> Option<&'static str> {
        let text = text.trim_ascii();
        let found = match self {
            Kind::Boolean | Kind::Uuid | Kind::Jsonb | Kind::Text => return None,
            Kind::Bigint | Kind::Numeric => number(text),
            Kind::Date | Kind::Timestamp | Kind::Timestamptz => moment(text).or_else(|| {
                let (date, era) = text.split_at_checked(text.len().checked_sub(3)?)?;
                if era.eq_ignore_ascii_case(" bc") { moment_in(date, true) } else { None }
            }),
        };
        if found.is_some_and(|found| wider(self, found) == self) || self.has_word(text) {
            return None;
        }
        Some(match (self, found) {
            (Kind::Bigint, Some(_)) => {
                "Whole numbers must be written like 1234 here and fit into 64 bits, or import the \
                 column as numeric."
            }
            (Kind::Bigint, None) => {
                "Whole numbers must be written like 1234 here, without zeros or a plus sign at the \
                 start, or import the column as text."
            }
            (Kind::Date, Some(Kind::Timestamp)) => {
                "This value has a time, so import the column as timestamp or text."
            }
            (Kind::Date, Some(_)) => {
                "This value has a time and a time zone, so import the column as timestamptz or \
                 text."
            }
            (Kind::Date, None) => {
                "Dates must be written like 2024-01-31 here, or import the column as text."
            }
            (Kind::Timestamp, Some(_)) => {
                "This value has a time zone, so import the column as timestamptz or text."
            }
            (Kind::Timestamp, None) => {
                "Times must be written like 2024-01-31 10:30:00 here, with at most six decimals, \
                 or import the column as text."
            }
            (Kind::Timestamptz, Some(_)) => {
                "This value has no time zone, so import the column as timestamp or text."
            }
            (Kind::Timestamptz, None) => {
                "Times must be written like 2024-01-31 10:30:00+02 here, with at most six \
                 decimals, or import the column as text."
            }
            _ => {
                "Numbers must be written like 1234.5 here, without zeros or a plus sign at the \
                 start, or import the column as text."
            }
        })
    }

    /// Whether the text is a word that every Postgres reads as the same value of this type. It is
    /// no reason to suggest the type, because more than one has it.
    fn has_word(self, text: &str) -> bool {
        let is = |word: &str| text.eq_ignore_ascii_case(word);
        let infinite = is("infinity") || is("-infinity");
        (infinite && self != Kind::Bigint) || (is("nan") && self == Kind::Numeric)
    }
}

/// Finds the type that fits every value of one column and changes none.
pub struct Detector {
    typed: bool,
    /// `None` while there was no value but NULL.
    kind: Option<Kind>,
}

impl Detector {
    /// `typed` when the file tells text from numbers, as JSON does.
    pub fn new(typed: bool) -> Detector {
        Detector { typed, kind: None }
    }

    pub fn add(&mut self, value: &Value) {
        // Nothing is wider than text.
        if self.kind == Some(Kind::Text) {
            return;
        }
        let found = match value {
            Value::Null | Value::Missing => return,
            Value::Bool(_) => Some(Kind::Boolean),
            Value::Number(text) => number(text),
            Value::Json(text) => json(text),
            Value::Text(text) => {
                let other = || boolean(text).or_else(|| number(text)).or_else(|| json(text));
                moment(text)
                    .or_else(|| uuid(text))
                    .or_else(|| if self.typed { None } else { other() })
            }
        };
        let found = found.unwrap_or(Kind::Text);
        self.kind = Some(self.kind.map_or(found, |kind| wider(kind, found)));
    }

    /// `Text` when there was no value but NULL.
    pub fn kind(&self) -> Kind {
        self.kind.unwrap_or(Kind::Text)
    }
}

/// The type that holds the values of both.
fn wider(a: Kind, b: Kind) -> Kind {
    match (a, b) {
        _ if a == b => a,
        (Kind::Bigint, Kind::Numeric) | (Kind::Numeric, Kind::Bigint) => Kind::Numeric,
        (Kind::Date, Kind::Timestamp) | (Kind::Timestamp, Kind::Date) => Kind::Timestamp,
        _ => Kind::Text,
    }
}

/// Leaves out `yes`, `on` and `1`, which Postgres also takes, because they may mean more.
fn boolean(text: &str) -> Option<Kind> {
    let words = ["t", "f", "true", "false"];
    words.iter().any(|word| text.eq_ignore_ascii_case(word)).then_some(Kind::Boolean)
}

/// Takes only numbers as JSON writes them. Leading zeros and a plus sign would be lost.
fn number(text: &str) -> Option<Kind> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (digits, exponent) = match digits.split_once(['e', 'E']) {
        Some((digits, exponent)) => (digits, Some(exponent)),
        None => (digits, None),
    };
    let (whole, fraction) = match digits.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (digits, None),
    };
    if !is_digits(whole)
        || (whole.len() > 1 && whole.starts_with('0'))
        || fraction.is_some_and(|fraction| !is_digits(fraction))
    {
        return None;
    }
    if fraction.is_none() && exponent.is_none() && text.parse::<i64>().is_ok() {
        return Some(Kind::Bigint);
    }
    let exponent = match exponent {
        Some(exponent) => {
            let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
            is_digits(digits).then(|| exponent.parse::<i32>().ok())??
        }
        None => 0,
    };
    // The most digits that a `numeric` can have before and after its point.
    let exponent = i64::from(exponent);
    let before = i64::try_from(whole.len()).ok()? + exponent;
    let after = i64::try_from(fraction.map_or(0, str::len)).ok()? - exponent;
    (before <= 131_072 && after <= 16_383).then_some(Kind::Numeric)
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Whether the text is a number with exactly two digits, in this range.
fn is_two_digits(text: &str, range: RangeInclusive<u32>) -> bool {
    text.len() == 2 && is_digits(text) && text.parse().is_ok_and(|n| range.contains(&n))
}

/// Finds a date, or a date with a time and perhaps a time zone, as ISO 8601 writes them.
fn moment(text: &str) -> Option<Kind> {
    moment_in(text, false)
}

/// The same, for a year before or after Christ.
fn moment_in(text: &str, before: bool) -> Option<Kind> {
    let (date, rest) = text.split_at_checked(10)?;
    if !is_date(date, before) {
        return None;
    }
    if rest.is_empty() {
        return Some(Kind::Date);
    }
    let rest = rest.strip_prefix(['T', ' '])?;
    let (time, zone) = rest.split_at(rest.find(['Z', '+', '-']).unwrap_or(rest.len()));
    match zone {
        _ if !is_time(time) => None,
        "" => Some(Kind::Timestamp),
        _ => is_zone(zone).then_some(Kind::Timestamptz),
    }
}

fn is_date(text: &str, before: bool) -> bool {
    let mut parts = text.splitn(3, '-');
    let (Some(year), Some(month), Some(day)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if year.len() != 4 || !is_digits(year) {
        return false;
    }
    let year = year.parse::<u32>().unwrap_or(0);
    // The year before the year 1 is 1 BC, so that one is a leap year.
    let counted = if before { year.saturating_sub(1) } else { year };
    let leap =
        counted.is_multiple_of(4) && (!counted.is_multiple_of(100) || counted.is_multiple_of(400));
    let days = match month {
        "02" if leap => 29,
        "02" => 28,
        "04" | "06" | "09" | "11" => 30,
        _ => 31,
    };
    // There is no year 0.
    year > 0 && is_two_digits(month, 1..=12) && is_two_digits(day, 1..=days)
}

/// Postgres would turn 24:00 and a second 60 into another time, and round what comes after the
/// sixth decimal. Zeros there mean nothing. It reads no value of more than about a hundred bytes.
fn is_time(text: &str) -> bool {
    let mut parts = text.splitn(3, ':');
    let hour = parts.next().is_some_and(|hour| is_two_digits(hour, 0..=23));
    let minute = parts.next().is_some_and(|minute| is_two_digits(minute, 0..=59));
    let second = parts.next().is_none_or(|second| match second.split_once('.') {
        Some((second, fraction)) => {
            let kept = fraction.trim_end_matches('0').len();
            is_two_digits(second, 0..=59)
                && is_digits(fraction)
                && kept <= DECIMALS
                && fraction.len() <= MAX_DECIMALS
        }
        None => is_two_digits(second, 0..=59),
    });
    hour && minute && second
}

/// `Z`, or hours and perhaps minutes. Postgres knows zones up to 15 hours away.
fn is_zone(text: &str) -> bool {
    if text == "Z" {
        return true;
    }
    let offset = text.strip_prefix(['+', '-']).and_then(|text| text.split_at_checked(2));
    offset.is_some_and(|(hours, minutes)| {
        let digits = minutes.strip_prefix(':').unwrap_or(minutes);
        is_two_digits(hours, 0..=15) && (minutes.is_empty() || is_two_digits(digits, 0..=59))
    })
}

fn uuid(text: &str) -> Option<Kind> {
    let is_hex = |part: &str| part.bytes().all(|byte| byte.is_ascii_hexdigit());
    let right = text.split('-').map(str::len).eq([8, 4, 4, 4, 12]) && text.split('-').all(is_hex);
    right.then_some(Kind::Uuid)
}

/// Takes only objects and lists. A text such as `null` may mean just that.
fn json(text: &str) -> Option<Kind> {
    let right = text.starts_with(['{', '['])
        && text.ends_with(['}', ']'])
        && serde_json::from_str::<Storable>(text).is_ok()
        && numbers_fit(text);
    right.then_some(Kind::Jsonb)
}

/// Whether `jsonb` can hold every number in valid JSON. It keeps them as `numeric`.
fn numbers_fit(json: &str) -> bool {
    let mut rest = json;
    while let Some(start) = rest.find(|c: char| matches!(c, '"' | '-' | '0'..='9')) {
        let (_, found) = rest.split_at(start);
        rest = match found.strip_prefix('"') {
            Some(text) => after_text(text),
            None => {
                let is_part = |c: char| matches!(c, '0'..='9' | '-' | '+' | '.' | 'e' | 'E');
                let end = found.find(|c| !is_part(c)).unwrap_or(found.len());
                let (digits, after) = found.split_at(end);
                if number(digits).is_none() {
                    return false;
                }
                after
            }
        };
    }
    true
}

/// What follows the closing quote of a JSON text.
fn after_text(text: &str) -> &str {
    let mut escaped = false;
    let end = text.find(|c| {
        let closes = c == '"' && !escaped;
        escaped = c == '\\' && !escaped;
        closes
    });
    end.and_then(|end| text.get(end + 1..)).unwrap_or_default()
}

/// JSON of which `jsonb` keeps everything: no name twice in one object, and no zero character.
struct Storable;

impl<'de> Deserialize<'de> for Storable {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Storable, D::Error> {
        deserializer.deserialize_any(Storable)
    }
}

impl<'de> Visitor<'de> for Storable {
    type Value = Storable;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("JSON that jsonb can store")
    }

    fn visit_unit<E>(self) -> Result<Storable, E> {
        Ok(Storable)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Storable, E> {
        Ok(Storable)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Storable, E> {
        Ok(Storable)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Storable, E> {
        Ok(Storable)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Storable, E> {
        Ok(Storable)
    }

    fn visit_str<E: Error>(self, text: &str) -> Result<Storable, E> {
        match text.contains('\0') {
            true => Err(E::custom("a zero character")),
            false => Ok(Storable),
        }
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Storable, A::Error> {
        while list.next_element::<Storable>()?.is_some() {}
        Ok(Storable)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Storable, A::Error> {
        let mut names = HashSet::new();
        while let Some((name, _)) = map.next_entry::<String, Storable>()? {
            if name.contains('\0') || !names.insert(name) {
                return Err(A::Error::custom("a name that cannot be kept"));
            }
        }
        Ok(Storable)
    }
}
