use rustgres::{
    import::{
        Broken, Csv, Format, MAX_COLUMNS, MAX_EMPTY, MAX_ROW, Reader, Row, Value,
        csv::guess_delimiter,
        detect::{Detector, Kind},
    },
    pg::{
        event::{ColumnInfo, Styles},
        export::{Choices, Encoder, Format as Export},
    },
};
use serde_json::json;

type Outcome = (Vec<String>, Vec<Row>, Option<Broken>);

/// Reads the text whole, one byte at a time, and split in two at every byte.
fn read(format: &Format, text: &[u8]) -> Outcome {
    let whole = read_parts(format, [text]);
    assert_eq!(read_parts(format, text.chunks(1)), whole, "one byte at a time");
    for at in 0..=text.len() {
        let (start, end) = text.split_at(at);
        assert_eq!(read_parts(format, [start, end]), whole, "split at byte {at}");
    }
    whole
}

fn read_parts<'a>(format: &Format, parts: impl IntoIterator<Item = &'a [u8]>) -> Outcome {
    let mut reader = Reader::new(format).unwrap();
    let mut rows = Vec::new();
    let mut broken = None;
    for part in parts {
        broken = reader.push(part, |_, row| rows.push(row)).err();
        if broken.is_some() {
            break;
        }
    }
    match reader.finish(|_, row| rows.push(row)) {
        Ok(()) => assert_eq!(broken, None, "a broken file ended well"),
        Err(error) => {
            assert!(broken.is_none_or(|earlier| earlier == error));
            assert_eq!(reader.push(b"1\n", no_rows), Err(error.clone()));
            assert_eq!(reader.finish(no_rows), Err(error.clone()));
            broken = Some(error);
        }
    }
    (reader.columns().to_vec(), rows, broken)
}

fn no_rows(_: &[String], row: Row) {
    panic!("an unexpected row: {row:?}");
}

/// Reads a text without mistakes.
fn read_all(format: &Format, text: &str) -> (Vec<String>, Vec<Row>) {
    let (columns, rows, broken) = read(format, text.as_bytes());
    assert_eq!(broken, None);
    (columns, rows)
}

fn csv() -> Format {
    Format::Csv(Csv::default())
}

fn without_header() -> Format {
    Format::Csv(Csv { header: false, ..Csv::default() })
}

fn text(text: &str) -> Value {
    Value::Text(text.into())
}

fn row(number: u64, line: u64, values: &[Value]) -> Row {
    Row { number, line, values: Ok(values.to_vec()) }
}

/// Why a row is invalid.
fn reason(row: &Row) -> &str {
    row.values.as_ref().unwrap_err()
}

#[test]
fn csv_values() {
    let (columns, rows) = read_all(&csv(), "a,b\r\n1,\"x, \"\"y\"\"\"\r\n,\"\"\r\n");
    assert_eq!(columns, ["a", "b"]);
    assert_eq!(
        rows,
        [row(1, 2, &[text("1"), text("x, \"y\"")]), row(2, 3, &[Value::Null, text("")])]
    );
}

#[test]
fn lines_end_in_three_ways() {
    let (columns, rows) = read_all(&csv(), "a\n1\r2\r\n3");
    assert_eq!(columns, ["a"]);
    assert_eq!(rows, [row(1, 2, &[text("1")]), row(2, 3, &[text("2")]), row(3, 4, &[text("3")])]);
}

#[test]
fn line_breaks_in_quotes_are_kept_and_counted() {
    let (_, rows) = read_all(&csv(), "a,b\n\"1\n2\r\n3\r4\n\r5\",x\r\ny,z\n");
    assert_eq!(
        rows,
        [row(1, 2, &[text("1\n2\r\n3\r4\n\r5"), text("x")]), row(2, 8, &[text("y"), text("z")])]
    );
}

#[test]
fn a_byte_order_mark_is_ignored() {
    let (columns, rows) = read_all(&csv(), "\u{feff}\"a\",b\n1,\u{feff}2\n");
    assert_eq!(columns, ["a", "b"]);
    assert_eq!(rows, [row(1, 2, &[text("1"), text("\u{feff}2")])]);

    // Half a mark is not a mark, and no text either.
    for half in [&b"\xef"[..], b"\xef\xbb", b"\xef\xbb,b\n"] {
        let (columns, rows, broken) = read(&csv(), half);
        assert_eq!((columns.len(), rows.len()), (0, 0));
        assert_eq!(broken.unwrap().line, 1);
    }
}

#[test]
fn an_empty_file_has_no_columns() {
    for empty in ["", "\u{feff}", "\r\n\n"] {
        assert_eq!(read_all(&csv(), empty), (vec![], vec![]));
    }
}

#[test]
fn quotes_inside_a_plain_field_are_ordinary() {
    let (_, rows) = read_all(&csv(), "a\n5\" pipe");
    assert_eq!(rows, [row(1, 2, &[text("5\" pipe")])]);
}

#[test]
fn text_after_a_closing_quote_stops() {
    let (columns, rows, broken) = read(&csv(), b"a,b\n1,2\n\"x\"y,3");
    assert_eq!(columns, ["a", "b"]);
    assert_eq!(rows, [row(1, 2, &[text("1"), text("2")])]);
    let broken = broken.unwrap();
    assert_eq!(broken.line, 3);
    assert!(broken.message.contains("closing quote"), "{}", broken.message);
}

#[test]
fn an_open_quote_names_its_line() {
    let (_, rows, broken) = read(&csv(), b"a,b\n1,2\n3,\"4\n5,6\n");
    assert_eq!(rows, [row(1, 2, &[text("1"), text("2")])]);
    let broken = broken.unwrap();
    assert_eq!(broken.line, 3);
    assert!(broken.message.contains("never closed"), "{}", broken.message);

    // The row starts on line 2, the quote on line 3.
    let (_, _, broken) = read(&csv(), b"a,b\n\"1\n2\",\"3\n");
    assert_eq!(broken.unwrap().line, 3);
}

#[test]
fn a_row_has_a_limit() {
    let mut reader = Reader::new(&csv()).unwrap();
    let mut rows = Vec::new();
    reader.push(b"a,b\n1,2\n3,\"", |_, row| rows.push(row)).unwrap();
    assert_eq!(rows, [row(1, 2, &[text("1"), text("2")])]);
    let part = "x\n".repeat(32 * 1024);
    let parts = 2 * MAX_ROW / part.len();
    let broken =
        (0..parts).map(|i| (i, reader.push(part.as_bytes(), no_rows))).find(|(_, r)| r.is_err());
    let (read, broken) = broken.unwrap();
    assert_eq!(read, MAX_ROW / part.len() - 1);
    let broken = broken.unwrap_err();
    assert_eq!(broken.line, 3);
    assert!(broken.message.contains("16 MB"), "{}", broken.message);
    assert_eq!(reader.finish(no_rows), Err(broken));
}

#[test]
fn the_limit_of_a_row_is_exact_and_covers_unkept_values() {
    let read = |text: &str| {
        let whole = read_parts(&csv(), [text.as_bytes()]);
        assert!(whole == read_parts(&csv(), text.as_bytes().chunks(64 * 1024 - 1)));
        whole
    };
    let (_, rows, broken) = read(&format!("a\n{}\r\n1", "x".repeat(MAX_ROW)));
    assert_eq!((rows.len(), broken), (2, None));
    let (_, rows, broken) = read(&format!("a\n1\n{}\r\n1", "x".repeat(MAX_ROW + 1)));
    assert_eq!((rows.len(), broken.unwrap().line), (1, 3));
    let (_, rows, broken) = read(&format!("a\n1\n1,\"{}", "x".repeat(MAX_ROW)));
    assert_eq!((rows.len(), broken.unwrap().line), (1, 3));
}

#[test]
fn a_backslash_can_escape() {
    let format = Format::Csv(Csv { escape: Some('\\'), ..Csv::default() });
    let (_, rows) = read_all(&format, "a\n\"a\\\"b\\\\c\\d\"\n\\\"\n");
    // Outside quotes it is ordinary.
    assert_eq!(rows, [row(1, 2, &[text("a\"b\\c\\d")]), row(2, 3, &[text("\\\"")])]);

    let (_, _, broken) = read(&format, b"a\n\"b\\\"");
    assert_eq!(broken.unwrap().line, 2);
    let (_, _, broken) = read(&format, b"a\n\"b\"\"c\"");
    assert!(broken.unwrap().message.contains("closing quote"));

    let doubled = Format::Csv(Csv { escape: Some('"'), ..Csv::default() });
    assert_eq!(read_all(&doubled, "a\n\"b\"\"c\"").1, [row(1, 2, &[text("b\"c")])]);
}

#[test]
fn without_quotes_every_quote_is_ordinary() {
    let format = Format::Csv(Csv { quote: None, header: false, ..Csv::default() });
    let (_, rows) = read_all(&format, "\"a\",b");
    assert_eq!(rows, [row(1, 1, &[text("\"a\""), text("b")])]);
}

#[test]
fn null_has_a_text_of_its_own() {
    let format = Format::Csv(Csv { null_text: "NULL".into(), ..Csv::default() });
    let (columns, rows) = read_all(&format, "NULL,b,c\nNULL,\"NULL\",\n");
    assert_eq!(columns, ["NULL", "b", "c"]);
    assert_eq!(rows, [row(1, 2, &[Value::Null, text("NULL"), text("")])]);
}

#[test]
fn rows_of_the_wrong_length_are_invalid() {
    let (_, rows) = read_all(&csv(), "a,b\n1\n1,2,\"3\n\"\n1,2\n");
    assert_eq!(
        rows.iter().map(|r| (r.number, r.line)).collect::<Vec<_>>(),
        [(1, 2), (2, 3), (3, 5)]
    );
    assert_eq!(reason(&rows[0]), "The row has 1 value instead of 2.");
    assert_eq!(reason(&rows[1]), "The row has 3 values instead of 2.");
    assert_eq!(rows[2], row(3, 5, &[text("1"), text("2")]));
}

#[test]
fn empty_lines_are_rows_only_in_one_column() {
    let (_, rows) = read_all(&csv(), "a\n1\n\n2\n");
    assert_eq!(rows, [row(1, 2, &[text("1")]), row(2, 3, &[Value::Null]), row(3, 4, &[text("2")])]);
    let (columns, rows) = read_all(&csv(), "\r\n\na,b\n1,2\n\n3,4\n\n");
    assert_eq!(columns, ["a", "b"]);
    assert_eq!(rows, [row(1, 4, &[text("1"), text("2")]), row(2, 6, &[text("3"), text("4")])]);
}

#[test]
fn names_are_unique() {
    let (columns, _) = read_all(&csv(), " id ,,id,id_2,id\n");
    assert_eq!(columns, ["id", "column_2", "id_3", "id_2", "id_4"]);
    // A name in the file is worth more than one made up here.
    let (columns, _) = read_all(&csv(), ",column_1,column_1_2\n");
    assert_eq!(columns, ["column_1_3", "column_1", "column_1_2"]);
}

#[test]
fn without_a_header_columns_are_numbered() {
    let (columns, rows) = read_all(&without_header(), "a,b\n1,2\n");
    assert_eq!(columns, ["column_1", "column_2"]);
    assert_eq!(rows, [row(1, 1, &[text("a"), text("b")]), row(2, 2, &[text("1"), text("2")])]);
}

#[test]
fn columns_have_a_limit() {
    for format in [csv(), without_header()] {
        let (columns, rows, broken) = read(&format, "1,".repeat(MAX_COLUMNS).as_bytes());
        assert_eq!((columns.len(), rows.len()), (0, 0));
        let broken = broken.unwrap();
        assert_eq!(broken.line, 1);
        assert!(broken.message.contains("1600 columns"), "{}", broken.message);
        let most = format!("{}1\n", "1,".repeat(MAX_COLUMNS - 1));
        assert_eq!(read_parts(&format, [most.as_bytes()]).0.len(), MAX_COLUMNS);
    }
}

#[test]
fn a_zero_byte_makes_a_row_invalid() {
    let (_, rows) = read_all(&csv(), "a,b\n1,x\0y\n1,2\n");
    assert!(reason(&rows[0]).contains("Postgres cannot store"), "{}", reason(&rows[0]));
    assert!(reason(&rows[0]).contains("\"b\""), "{}", reason(&rows[0]));
    assert_eq!(rows[1], row(2, 3, &[text("1"), text("2")]));

    let (columns, _, broken) = read(&csv(), b"a\0,b\n1,2\n");
    assert_eq!((columns.len(), broken.unwrap().line), (0, 1));
}

#[test]
fn text_must_be_utf8() {
    let (_, rows, broken) = read(&csv(), b"a,b\n1,2\n3,\xff\n5,6\n");
    assert_eq!(rows, [row(1, 2, &[text("1"), text("2")])]);
    let broken = broken.unwrap();
    assert_eq!(broken.line, 3);
    assert!(broken.message.contains("UTF-8"), "{}", broken.message);
    // Two halves of an é in two fields are not an é.
    assert_eq!(read(&csv(), b"a,b\n\xc3,\xa9\n").2.unwrap().line, 2);
    assert_eq!(read_all(&csv(), "a\né🦀\n").1, [row(1, 2, &[text("é🦀")])]);
}

#[test]
fn options_must_not_contradict() {
    let error = |change: fn(&mut Csv)| {
        let mut options = Csv::default();
        change(&mut options);
        Reader::new(&Format::Csv(options)).err().unwrap()
    };
    assert_eq!(error(|o| o.delimiter = '"'), "The delimiter and the quote must differ.");
    assert_eq!(error(|o| o.delimiter = '\n'), "The delimiter cannot be a line break.");
    assert_eq!(error(|o| o.delimiter = 'é'), "The delimiter must be an ASCII character.");
    assert_eq!(error(|o| o.quote = Some('\r')), "The quote cannot be a line break.");
    assert_eq!(error(|o| o.escape = Some('é')), "The escape must be an ASCII character.");
    assert_eq!(error(|o| o.escape = Some(',')), "The delimiter and the escape must differ.");
    assert_eq!(
        error(|o| (o.quote, o.escape) = (None, Some('\\'))),
        "An escape works only inside quotes, so it needs a quote."
    );
    let null = "The NULL text can never match: it holds the delimiter or a line break, or starts with the quote.";
    assert_eq!(error(|o| o.null_text = "a,b".into()), null);
    assert_eq!(error(|o| o.null_text = "\n".into()), null);
    assert_eq!(error(|o| o.null_text = "\"\"".into()), null);
}

#[test]
fn options_have_defaults() {
    let format = |json| serde_json::from_value::<Format>(json).unwrap();
    let defaults =
        Csv { delimiter: ',', quote: Some('"'), escape: None, header: true, null_text: "".into() };
    assert_eq!(format(json!({"type": "csv"})), Format::Csv(defaults.clone()));
    assert_eq!(
        format(json!({"type": "csv", "quote": null, "nullText": "-"})),
        Format::Csv(Csv { quote: None, null_text: "-".into(), ..defaults })
    );
    assert_eq!(format(json!({"type": "json"})), Format::Json);
    assert_eq!(format(json!({"type": "jsonl"})), Format::Jsonl);
}

#[test]
fn a_delimiter_is_guessed() {
    let guess = |text: &str| guess_delimiter(text.as_bytes(), Some('"'));
    assert_eq!(guess("a;b;c"), ';');
    assert_eq!(guess("a\tb\n1,2,3\t4\n"), '\t');
    assert_eq!(guess("\"a,b\";c"), ';');
    assert_eq!(guess("one"), ',');
    assert_eq!(guess(""), ',');
    assert_eq!(guess("a|b"), '|');
    assert_eq!(guess("\"a\"\",,,\";c"), ';');
    assert_eq!(guess("5\" pipe;b"), ';');
    assert_eq!(guess("\u{feff}\r\n\"a,b\";c"), ';');
    assert_eq!(guess_delimiter(b"\"a,b\";c,d", None), ',');
}

fn number(text: &str) -> Value {
    Value::Number(text.into())
}

/// Reads a text that is broken from some line on.
fn broken(format: &Format, text: &str) -> Broken {
    read(format, text.as_bytes()).2.unwrap_or_else(|| panic!("{text} is not broken"))
}

#[test]
fn json_values() {
    let (columns, rows) = read_all(
        &Format::Json,
        "\u{feff}[\n {\"t\": \"a\\n\\u00e9 \\ud83e\\udd80 🦀\\\"\", \"n\": 1, \"b\": true, \"f\":false,\
         \"z\": null, \"o\": {\"k\" : [1, \"}\\n\"]}, \"l\": [ 1.0,2 ] }\r\n]\n",
    );
    assert_eq!(columns, ["t", "n", "b", "f", "z", "o", "l"]);
    let values = [
        text("a\né 🦀 🦀\""),
        number("1"),
        Value::Bool(true),
        Value::Bool(false),
        Value::Null,
        Value::Json("{\"k\" : [1, \"}\\n\"]}".into()),
        Value::Json("[ 1.0,2 ]".into()),
    ];
    assert_eq!(rows, [row(1, 2, &values)]);
}

#[test]
fn numbers_keep_every_digit() {
    let object = "{\"a\":12345678901234567890.123456789,\"b\":1e400,\"c\":-0.10}";
    let values = [number("12345678901234567890.123456789"), number("1e400"), number("-0.10")];
    assert_eq!(read_all(&Format::Json, &format!("[{object}]")).1, [row(1, 1, &values)]);
    assert_eq!(read_all(&Format::Jsonl, object).1, [row(1, 1, &values)]);
}

#[test]
fn columns_come_in_order_of_appearance() {
    for (format, file) in [
        (Format::Json, "[{\"b\":1},\n{\"a\":2,\"b\":3},\n{}]"),
        (Format::Jsonl, "{\"b\":1}\n{\"a\":2,\"b\":3}\n{}"),
    ] {
        let (columns, rows) = read_all(&format, file);
        assert_eq!(columns, ["b", "a"]);
        assert_eq!(
            rows,
            [
                row(1, 1, &[number("1")]),
                row(2, 2, &[number("3"), number("2")]),
                row(3, 3, &[Value::Missing, Value::Missing]),
            ]
        );
    }
}

#[test]
fn brackets_in_text_do_not_count() {
    let (columns, rows) = read_all(
        &Format::Json,
        r#"[{"a":"}"},{"a":"]"},{"a":"{["},{"a":"\"}"},{"a":"\\"},{"}\"":"\\\"]"}]"#,
    );
    assert_eq!(columns, ["a", "}\""]);
    assert_eq!(
        rows,
        [
            row(1, 1, &[text("}")]),
            row(2, 1, &[text("]")]),
            row(3, 1, &[text("{[")]),
            row(4, 1, &[text("\"}")]),
            row(5, 1, &[text("\\")]),
            row(6, 1, &[Value::Missing, text("\\\"]")]),
        ]
    );
}

#[test]
fn json_lines() {
    let (columns, rows) =
        read_all(&Format::Jsonl, "\r\n{\"a\":1}\r\n\r\n \t\n {\"a\": 2} \r{\"a\":3}");
    assert_eq!(columns, ["a"]);
    assert_eq!(
        rows,
        [row(1, 2, &[number("1")]), row(2, 5, &[number("2")]), row(3, 6, &[number("3")])]
    );
    assert_eq!(read_all(&Format::Jsonl, ""), (vec![], vec![]));
}

#[test]
fn a_bad_line_is_one_invalid_row() {
    let (columns, rows) = read_all(
        &Format::Jsonl,
        "{\"a\":1}\n{\"b\":\n5\n[1]\n{\"c\":1}{}\n{\"d\":1,}\n{\"a\":2}\n",
    );
    assert_eq!(columns, ["a"]);
    assert_eq!(rows.len(), 7);
    assert_eq!(rows[0], row(1, 1, &[number("1")]));
    let reasons: Vec<_> =
        rows[1..6].iter().map(|row| (row.number, row.line, reason(row))).collect();
    assert_eq!(
        reasons,
        [
            (2, 2, "The line is not valid JSON."),
            (3, 3, "The line holds JSON, but not an object."),
            (4, 4, "The line holds JSON, but not an object."),
            (5, 5, "The line is not valid JSON."),
            (6, 6, "The line is not valid JSON."),
        ]
    );
    assert_eq!(rows[6], row(7, 7, &[number("2")]));
}

#[test]
fn a_repeated_name_makes_a_row_invalid() {
    for (format, file) in [
        (Format::Json, "[{\"a\":1,\"a\":2},{\"b\":1,\"\\u0062\":null},{\"c\":3}]"),
        (Format::Jsonl, "{\"a\":1,\"a\":2}\n{\"b\":1,\"\\u0062\":null}\n{\"c\":3}"),
    ] {
        let (columns, rows) = read_all(&format, file);
        // An invalid row adds no columns.
        assert_eq!(columns, ["c"]);
        assert_eq!(reason(&rows[0]), "The name \"a\" appears twice in the row.");
        assert_eq!(reason(&rows[1]), "The name \"b\" appears twice in the row.");
        assert_eq!(rows[2].values, Ok(vec![number("3")]));
    }
}

#[test]
fn json_must_be_a_list_of_objects() {
    let line = |text| broken(&Format::Json, text).line;
    let first = broken(&Format::Json, "\n{\"a\":1}");
    assert_eq!(first.line, 2);
    assert!(first.message.contains("JSONL"), "{}", first.message);
    assert_eq!(line("[1]"), 1);
    assert_eq!(line("[\n{}\n{}]"), 3);
    assert_eq!(line("[{},\r\n]"), 2);
    assert_eq!(line("[{}]\r\rx"), 3);
    assert_eq!(line("[{}\n"), 2);
    assert_eq!(line("[{\"a\":\n\n"), 3);
    assert_eq!(line("["), 1);
    assert_eq!(line("[{},"), 1);
    assert_eq!(line(""), 1);
    assert_eq!(line("[,{}]"), 1);
}

#[test]
fn a_mistake_in_a_json_list_names_its_line() {
    let (columns, rows, broken) =
        read(&Format::Json, b"[{\"a\":1},\r\n{\"a\":\r\n2,\r\"b\"\n:\n x}]");
    assert_eq!(columns, ["a"]);
    assert_eq!(rows, [row(1, 1, &[number("1")])]);
    assert_eq!(broken.unwrap().line, 6);
    let line = |text| self::broken(&Format::Json, text).line;
    assert_eq!(line("[{\n\"a\":[1}]\n]"), 2);
    assert_eq!(line("[{\"a\":\"\n\"}]"), 1);
    assert_eq!(line("[{\"a\":-\n}]"), 1);
}

#[test]
fn an_empty_list_has_no_rows() {
    for list in ["[]", "[ ]", "\n[\n]\n"] {
        assert_eq!(read_all(&Format::Json, list), (vec![], vec![]));
    }
}

#[test]
fn an_empty_object_is_a_row() {
    let (columns, rows) = read_all(&Format::Json, "[{}, {\"a\":1}]");
    assert_eq!(columns, ["a"]);
    assert_eq!(rows, [row(1, 1, &[]), row(2, 1, &[number("1")])]);
}

#[test]
fn json_rows_have_limits() {
    let part = "x".repeat(64 * 1024);
    for (format, start) in [(Format::Json, "[{},\n{\"a\":\""), (Format::Jsonl, "{}\n{\"a\":\"")] {
        let mut reader = Reader::new(&format).unwrap();
        let mut rows = Vec::new();
        reader.push(start.as_bytes(), |_, row| rows.push(row)).unwrap();
        assert_eq!(rows, [row(1, 1, &[])]);
        let parts = 2 * MAX_ROW / part.len();
        let error =
            (0..parts).find_map(|i| Some((i, reader.push(part.as_bytes(), no_rows).err()?)));
        let (read, error) = error.unwrap();
        assert_eq!((read, error.line), (MAX_ROW / part.len() - 1, 2));
        assert!(error.message.contains("16 MB"), "{}", error.message);
        assert_eq!(reader.finish(no_rows), Err(error));
    }

    // Four rows with 400 names each are allowed, and one more name is not.
    let objects: Vec<String> = (0..4)
        .map(|row| {
            let names: Vec<_> = (0..400).map(|i| format!("\"{}\":0", row * 400 + i)).collect();
            format!("{{{}}}", names.join(","))
        })
        .chain(["{\"1\":1}".into(), "{\"1\":2,\"more\":3}".into()])
        .collect();
    let list = format!("[{}]", objects.join(",\n"));
    for (format, file) in [(Format::Json, list), (Format::Jsonl, objects.join("\n"))] {
        for size in [1, 1000, file.len()] {
            let (columns, rows, broken) = read_parts(&format, file.as_bytes().chunks(size));
            assert_eq!((columns.len(), rows.len()), (MAX_COLUMNS, 5));
            let broken = broken.unwrap();
            assert_eq!(broken.line, 6);
            assert!(broken.message.contains("1600 columns"), "{}", broken.message);
        }
    }
}

#[test]
fn the_limit_of_a_json_row_is_exact() {
    let object = |size: usize| format!("{{\"a\":\"{}\"}}", "x".repeat(size - 8));
    for (size, fits) in [(MAX_ROW, true), (MAX_ROW + 1, false)] {
        let list = format!("[{}]", object(size));
        for (format, file) in [(Format::Json, list), (Format::Jsonl, object(size) + "\n")] {
            for part in [file.len(), 64 * 1024 - 1] {
                let (_, rows, broken) = read_parts(&format, file.as_bytes().chunks(part));
                assert_eq!((rows.len() == 1, broken.is_none()), (fits, fits));
            }
        }
    }
}

#[test]
fn a_zero_character_in_json_is_invalid() {
    let objects =
        [r#"{"a":"x\u0000"}"#, r#"{"b\u0000":1}"#, r#"{"a":"\ud83e"}"#, r#"{"a":"\\u0000"}"#];
    for (format, file) in
        [(Format::Json, format!("[{}]", objects.join(","))), (Format::Jsonl, objects.join("\n"))]
    {
        let (columns, rows) = read_all(&format, &file);
        assert_eq!(columns, ["a"]);
        assert_eq!(
            reason(&rows[0]),
            "The value of \"a\" holds a zero character, which Postgres cannot store."
        );
        assert_eq!(reason(&rows[1]), "A name holds a zero character, which Postgres cannot store.");
        assert_eq!(
            reason(&rows[2]),
            "The value of \"a\" holds half of a character, which Postgres cannot store."
        );
        assert_eq!(rows[3].values, Ok(vec![text("\\u0000")]));
    }
}

#[test]
fn json_must_be_utf8() {
    let (_, rows, broken) = read(&Format::Json, b"[{\"a\":1},\n{\"a\":\"\xff\"}]");
    assert_eq!((rows.len(), broken.unwrap().line), (1, 2));
    // The encoding of the whole file is wrong, not only this line.
    let (_, rows, broken) = read(&Format::Jsonl, b"{\"a\":1}\n{\"a\":\"\xff\"}\n{\"a\":2}");
    assert_eq!((rows.len(), broken.unwrap().line), (1, 2));
}

fn kind(typed: bool, values: &[Value]) -> Kind {
    let mut detector = Detector::new(typed);
    values.iter().for_each(|value| detector.add(value));
    detector.kind()
}

/// The type of a CSV column. `NULL` stands for a NULL.
fn kind_of(values: &[&str]) -> Kind {
    let value = |v: &&str| if *v == "NULL" { Value::Null } else { text(v) };
    kind(false, &values.iter().map(value).collect::<Vec<_>>())
}

#[test]
fn types_from_text() {
    let cases: &[(&[&str], Kind)] = &[
        (&["t", "FALSE"], Kind::Boolean),
        (&["true", "f"], Kind::Boolean),
        (&["1", "-20", "NULL"], Kind::Bigint),
        (&["0", "9223372036854775807", "-9223372036854775808"], Kind::Bigint),
        (&["1", "2.50", "1e5"], Kind::Numeric),
        (&["2.50", "1"], Kind::Numeric),
        (&["9223372036854775808"], Kind::Numeric),
        (&["0.05", "-1.5E-3", "1e400"], Kind::Numeric),
        (&["-0", "5"], Kind::Bigint),
        (&["12.50", "-0.00"], Kind::Numeric),
        (&["2024-02-29"], Kind::Date),
        (&["2000-02-29", "NULL", "9999-12-31"], Kind::Date),
        (&["2024-02-29", "2024-01-01T10:00", "2024-01-01 10:00:59.123456"], Kind::Timestamp),
        (&["2024-01-01T10:00", "2024-02-29"], Kind::Timestamp),
        // Nothing is rounded when the decimals that Postgres does not keep are zeros.
        (&["2024-01-01 10:00:00.1234560", "2024-01-01 10:00:00.000000000"], Kind::Timestamp),
        (
            &["2024-01-01T10:00:00Z", "2024-01-01 10:00:00+05:30", "2024-01-01 10:00:00-03"],
            Kind::Timestamptz,
        ),
        (&["2024-01-01 10:00:00.5+0530"], Kind::Timestamptz),
        (
            &["a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", "A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11"],
            Kind::Uuid,
        ),
        (&["{\"a\":1}", "[1]"], Kind::Jsonb),
        (&["{\"a\":{\"b\":[1.5,-2,\"x\",null,true]},\"b\":{}}"], Kind::Jsonb),
    ];
    for (values, expected) in cases {
        assert_eq!(kind_of(values), *expected, "{values:?}");
        // An import that uses the type keeps these values.
        let mut values = values.iter().filter(|text| **text != "NULL");
        assert_eq!(values.find(|text| expected.refuses(text).is_some()), None);
    }
}

#[test]
fn values_that_would_change_are_text() {
    let cases: &[&[&str]] = &[
        &["01234"],
        &["-01"],
        &["+5"],
        &["0", "yes"],
        &["yes"],
        &["1", "t"],
        &["2023-02-29"],
        &["1900-02-29"],
        &["2024-13-01"],
        &["2024-00-01"],
        &["2024-01-00"],
        &["2024-04-31"],
        &["0000-01-01"],
        &["2024-1-01"],
        &["2024-01-01T25:00"],
        &["2024-01-01T24:00"],
        &["2024-01-01T10:60"],
        &["2024-01-01T10:00:60"],
        &["2024-01-01T10"],
        &["2024-01-01T"],
        &["2024-01-01T10:00:00."],
        &["2024-01-01 10:00:00.1234567"],
        &["2024-01-01 10:00:00.0000001Z"],
        // Several types have this value.
        &["infinity"],
        &["2024-01-01 10:00:00+16"],
        &["2024-01-01 10:00:00+05:"],
        &["2024-01-01 10:00:00+05:60"],
        &["2024-01-01 10:00:00Zx"],
        &["2024-01-01Z"],
        &["{1,2}"],
        &["2024-01-01 10:00:00Z", "2024-01-01 10:00:00"],
        &["2024-01-01 10:00:00Z", "2024-01-01"],
        &[""],
        &["1", ""],
        &[" 1"],
        &["1 "],
        &["1."],
        &[".5"],
        &["1e"],
        &["1e+"],
        &["-"],
        &["NaN"],
        // More digits than a `numeric` can have.
        &["1e131072"],
        &["1e-16384"],
        &["1e99999999999999999999"],
        &["a0eebc999c0b4ef8bb6d6bb9bd380a11"],
        &["g0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"],
        &["\"a\""],
        &[" [1]"],
        &["[1"],
        // `jsonb` keeps only the last of them.
        &["{\"a\":1,\"a\":2}"],
        &["[{\"b\":{\"a\":1,\"\\u0061\":2}}]"],
        // `jsonb` cannot store it.
        &["[\"\\u0000\"]"],
        &["{\"\\u0000\":1}"],
        &["é"],
        &["2024-01-0é"],
    ];
    for values in cases {
        assert_eq!(kind_of(values), Kind::Text, "{values:?}");
    }
    // Postgres refuses a time that is much longer, even when these are zeros.
    let long = format!("2024-01-01 10:00:00.{}", "0".repeat(200));
    assert_eq!(kind_of(&[&long]), Kind::Text);
    assert_eq!(kind_of(&["1e131071", "1e-16383"]), Kind::Numeric);
}

#[test]
fn no_values_are_text() {
    assert_eq!(kind_of(&[]), Kind::Text);
    assert_eq!(kind_of(&["NULL", "NULL"]), Kind::Text);
}

#[test]
fn json_says_what_is_text() {
    let json = |text: &str| Value::Json(text.into());
    let cases = [
        (vec![text("5")], Kind::Text),
        (vec![text("true")], Kind::Text),
        (vec![text("[1]")], Kind::Text),
        (vec![number("5")], Kind::Bigint),
        (vec![number("5"), number("5.0")], Kind::Numeric),
        (vec![Value::Bool(true), Value::Null], Kind::Boolean),
        (vec![json("{\"a\" : 1}"), json("[]")], Kind::Jsonb),
        (vec![json("{\"a\":1,\"a\":2}")], Kind::Text),
        (vec![text("2024-02-29")], Kind::Date),
        (vec![text("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11")], Kind::Uuid),
        (vec![number("5"), text("5")], Kind::Text),
        (vec![text("a"), number("5")], Kind::Text),
        (vec![number("1"), Value::Bool(true)], Kind::Text),
    ];
    for (values, expected) in cases {
        assert_eq!(kind(true, &values), expected, "{values:?}");
    }
}

#[test]
fn types_have_the_names_of_postgres() {
    assert_eq!(json!([Kind::Timestamptz, Kind::Bigint]), json!(["timestamptz", "bigint"]));
}

#[test]
fn an_export_is_read_back_unchanged() {
    let columns: Vec<ColumnInfo> = [("id", "int8"), ("a, \"b\"", "text"), ("note", "text")]
        .map(|(name, type_name)| ColumnInfo {
            name: name.into(),
            type_name: type_name.into(),
            fill: None,
            depends: None,
        })
        .into();
    let rows = [
        [Some("9223372036854775807"), Some(""), None],
        [Some("-1"), Some(" spaces "), Some("two\r\nlines\rand\n")],
        [None, Some("\"quoted\", \\ and ; \t é 🦀"), Some("NULL")],
    ];
    let export = |format, columns: &[ColumnInfo], rows: &[&[Option<&str>]]| {
        let choices = Choices { format, table: None, harmless_formulas: false };
        let mut encoder = Encoder::new(&choices, columns, &Styles::default()).unwrap();
        let mut file = encoder.head();
        rows.iter().for_each(|row| file.extend(encoder.row(row)));
        file.extend(encoder.tail());
        String::from_utf8(file).unwrap()
    };
    let slices: Vec<&[Option<&str>]> = rows.iter().map(|row| &row[..]).collect();
    let tsv = Format::Csv(Csv { delimiter: '\t', ..Csv::default() });
    for (from, to) in [
        (Export::Csv, csv()),
        (Export::Tsv, tsv),
        (Export::Json, Format::Json),
        (Export::Jsonl, Format::Jsonl),
    ] {
        let (names, read) = read_all(&to, &export(from, &columns, &slices));
        assert_eq!(names, ["id", "a, \"b\"", "note"]);
        let read: Vec<Vec<Option<String>>> = read
            .into_iter()
            .map(|row| {
                let plain = |value| match value {
                    Value::Null => None,
                    Value::Text(text) | Value::Number(text) => Some(text),
                    other => panic!("{other:?}"),
                };
                row.values.unwrap().into_iter().map(plain).collect()
            })
            .collect();
        let expected = rows.map(|row| row.map(|value| value.map(str::to_owned)).to_vec());
        assert_eq!(read, expected);
    }

    // One column of NULLs is a file of empty lines.
    let file = export(Export::Csv, &columns[..1], &[&[None], &[Some("1")], &[None]]);
    let (_, read) = read_all(&csv(), &file);
    let values: Vec<_> = read.into_iter().map(|row| row.values.unwrap()).collect();
    assert_eq!(values, [[Value::Null], [text("1")], [Value::Null]]);
}

#[test]
fn a_last_empty_value_needs_no_line_break() {
    let (_, rows) = read_all(&csv(), "a,b\n1,");
    assert_eq!(rows, [row(1, 2, &[text("1"), Value::Null])]);
}

#[test]
fn empty_lines_at_the_start_are_rows_in_one_column() {
    let (_, rows) = read_all(&without_header(), "\n\r\n1\n\n2\n");
    let expected = [Value::Null, Value::Null, text("1"), Value::Null, text("2")];
    let expected: Vec<Row> = (1..).zip(expected).map(|(n, value)| row(n, n, &[value])).collect();
    assert_eq!(rows, expected);

    // With more columns, or before names, they are nothing.
    let (_, rows) = read_all(&without_header(), "\n1,2\n");
    assert_eq!(rows, [row(1, 2, &[text("1"), text("2")])]);
    let (columns, rows) = read_all(&csv(), "\n\na\n1\n");
    assert_eq!((&columns[..], rows), (&["a".to_owned()][..], vec![row(1, 4, &[text("1")])]));
}

/// They would all become rows at once, which must not fill the memory.
#[test]
fn there_is_a_limit_to_empty_lines_at_the_start() {
    let lines = "\n".repeat(MAX_EMPTY as usize);
    let mut reader = Reader::new(&without_header()).unwrap();
    reader.push(lines.as_bytes(), no_rows).unwrap();
    let mut count = 0;
    reader.push(b"1\n", |_, _| count += 1).unwrap();
    assert_eq!(count, MAX_EMPTY + 1);
    let mut reader = Reader::new(&without_header()).unwrap();
    reader.push(lines.as_bytes(), no_rows).unwrap();
    let broken = reader.push(b"\n", no_rows).unwrap_err();
    assert_eq!(broken.message, "The file starts with more than 1000000 empty lines.");
    assert_eq!(broken.line, MAX_EMPTY + 1);
}

#[test]
fn lines_are_counted_in_objects_of_several_lines() {
    let file = "[\n  {\n    \"a\": 1\r\n  },\n  {\n    \"a\": 2\n  }\n]\n";
    let (_, rows) = read_all(&Format::Json, file);
    assert_eq!(rows, [row(1, 2, &[number("1")]), row(2, 5, &[number("2")])]);
    let broken = |file: &str| read(&Format::Json, file.as_bytes()).2.unwrap();
    let mistake = broken("[\n{\n\"a\": 1,\n\"b\": x,\n\"c\": 3\n}\n]");
    assert_eq!(mistake, Broken { line: 4, message: "The JSON is not valid here.".into() });
    assert_eq!(broken("[\n{\"a\":\n1").message, "The file ends inside an object.");
    assert_eq!(broken(" \n").message, "The file is empty.");
}

#[test]
fn a_line_says_what_is_wrong_with_it() {
    let (_, rows) = read_all(&Format::Jsonl, "[1\n5 x\n[1]\n\u{c}\n \t\n5");
    let reasons: Vec<_> = rows.iter().map(|row| (row.line, reason(row))).collect();
    let (invalid, other) =
        ("The line is not valid JSON.", "The line holds JSON, but not an object.");
    assert_eq!(reasons, [(1, invalid), (2, invalid), (3, other), (4, invalid), (6, other)]);
}

#[test]
fn an_open_quote_is_suspected_when_a_row_is_too_large() {
    let mut reader = Reader::new(&csv()).unwrap();
    reader.push(b"a,b\n1,\"", no_rows).unwrap();
    let broken = reader.push("x".repeat(MAX_ROW).as_bytes(), no_rows).unwrap_err();
    assert!(broken.message.contains("the quote opened on line 2"), "{}", broken.message);
}

#[test]
fn json_names_have_a_limit_together() {
    let mut reader = Reader::new(&Format::Jsonl).unwrap();
    let line = |i: usize| format!("{{\"{i}{}\":1}}\n", "n".repeat(300_000));
    for i in 0..3 {
        reader.push(line(i).as_bytes(), |_, row| assert!(row.values.is_ok())).unwrap();
    }
    // Names that are known already take nothing more.
    reader.push(line(0).as_bytes(), |_, row| assert!(row.values.is_ok())).unwrap();
    let broken = reader.push(line(3).as_bytes(), no_rows).unwrap_err();
    assert_eq!(broken.line, 5);
    assert!(broken.message.contains("1 MB"), "{}", broken.message);
}

#[test]
fn numbers_inside_json_must_fit_too() {
    let small = format!("[0.{}1]", "0".repeat(16_383));
    for json in ["[1e-20000]", "{\"a\":[2e-16384]}", "[0e-99999]", &small] {
        assert_eq!(kind_of(&[json]), Kind::Text, "{:.40}", json);
        assert_eq!(kind(true, &[Value::Json(json.into())]), Kind::Text, "{:.40}", json);
    }
    let fits = r#"{"a":[-1.5e-3,0,true,null],"1e-20000":"\" 1e-20000 \\"}"#;
    assert_eq!(kind_of(&[fits]), Kind::Jsonb);
}
