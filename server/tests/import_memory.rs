//! How much memory an import takes. This is a program of its own, because the highest value
//! belongs to the whole process.

mod common;

use common::{TestDb, both};
use rustgres::pg::import::{Import, Outcome, Request};
use serde_json::json;
use tokio::sync::Mutex;

const MB: usize = 1024 * 1024;
const PART: usize = 8 * MB;
/// Enough to see whether each row takes some.
const ROWS: u64 = 200_000;

/// Both versions run in this process, so they take turns.
static TURN: Mutex<()> = Mutex::const_new(());

/// A value of the kernel about this process, in bytes.
fn memory(name: &str) -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|line| line.strip_prefix(name)).unwrap();
    line.trim_start_matches(':').trim().trim_end_matches(" kB").parse::<usize>().unwrap() * 1024
}

/// Imports a file, and tells how many bytes that took.
async fn taken(db: &TestDb, request: serde_json::Value, file: &str) -> (usize, Outcome) {
    let request: Request = serde_json::from_value(request).unwrap();
    let import = Import::begin(&db.config, request).await.unwrap();
    // Starts the highest value again.
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = memory("VmRSS");
    let mut parts = 0;
    for part in file.as_bytes().chunks(PART) {
        import.part(parts, part).await.unwrap();
        parts += 1;
    }
    let outcome = import.finish(parts).await.unwrap();
    let taken = memory("VmHWM").saturating_sub(before);
    (taken, outcome)
}

#[tokio::test]
async fn an_import_takes_little_memory() {
    both(|db| async move {
        let _turn = TURN.lock().await;
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(a text, docs jsonb[]);
                 create table k(id int primary key, a text);
                 insert into k select n, 'old' from generate_series(1, 100000) n",
            )
            .await
            .unwrap();
        // The first takes many times more space on the way than in the file.
        let short = "{\"a\":1}\n".repeat(PART / 8 * 2);
        let long = format!("{{\"a\":\"{}\"}}\n", "x".repeat(15 * MB));
        let lines = format!("{{\"a\":\"{}\"}}\n", "\\n".repeat(7 * MB));
        // A text that has to be escaped three times.
        let texts = format!("{{\"docs\":[{}1]}}\n", "\"\\n\\n\\n\\n\",".repeat(15 * MB / 11));
        // A row is held twice while its values are taken out of it, and a list a third time while
        // it becomes an array.
        for (name, file, rows, limit) in [
            ("short rows", short, PART / 8 * 2, 4 * MB),
            ("a long row", long, 1, 38 * MB),
            ("a long row of line breaks", lines, 1, 38 * MB),
            ("a long list", texts, 1, 64 * MB),
        ] {
            let column = if name == "a long list" { "docs" } else { "a" };
            let request = json!({
                "schema": "public", "table": "t", "format": { "type": "jsonl" },
                "columns": [{ "from": column, "to": column }], "seen": [column],
            });
            let (taken, outcome) = taken(&db, request, &file).await;
            assert_eq!(outcome.inserted, rows as u64);
            assert!(taken < limit, "{name} took {} MB", taken / MB);
        }

        // Postgres does this work, however many rows there are. The second time it has them all.
        let many: String = (1..=ROWS).map(|n| format!("{{\"id\":{n},\"a\":\"x\"}}\n")).collect();
        for existing in [
            json!({ "rows": "replace" }),
            json!({ "rows": "match", "key": ["id"], "update": true }),
            // A new table.
            json!({ "rows": "keep" }),
        ] {
            let mut request = json!({
                "schema": "public", "table": "k", "format": { "type": "jsonl" },
                "columns": [{ "from": "id", "to": "id" }, { "from": "a", "to": "a" }],
                "seen": ["id", "a"], "existing": existing,
            });
            if existing["rows"] == "keep" {
                request["table"] = json!("created");
                request["create"] = json!(true);
                request["columns"][0]["kind"] = json!("bigint");
                request["columns"][1]["kind"] = json!("text");
            }
            let (taken, outcome) = taken(&db, request, &many).await;
            assert_eq!(outcome.inserted + outcome.updated, ROWS);
            assert!(taken < 4 * MB, "{existing} took {} MB", taken / MB);
        }
    })
    .await;
}
