//! How much memory an export takes. This is a program of its own, because the highest value
//! belongs to the whole process.

mod common;

use common::{app::connected, both};
use http_body_util::BodyExt;
use serde_json::json;
use tokio::sync::Mutex;

const MB: usize = 1024 * 1024;
/// Enough to see whether each row takes some.
const ROWS: u64 = 100_000;

/// Both versions run in this process, so they take turns.
static TURN: Mutex<()> = Mutex::const_new(());

/// A value of the kernel about this process, in bytes.
fn memory(name: &str) -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|line| line.strip_prefix(name)).unwrap();
    line.trim_start_matches(':').trim().trim_end_matches(" kB").parse::<usize>().unwrap() * 1024
}

#[tokio::test]
async fn an_export_takes_little_memory() {
    both(|db| async move {
        let _turn = TURN.lock().await;
        let (app, id) = connected(&db).await;
        let script = format!(
            "select g as id, repeat('x', 80) || g as t, now() as at, null as n
             from generate_series(1, {ROWS}) g"
        );
        let body = json!({ "connectionId": id, "script": script });
        let read = app.post("/api/tabs/t/run", body).await.ok().lines().ok();
        let result = &read.one("columns")["resultId"];
        for format in ["csv", "tsv", "json", "jsonl", "markdown", "insert", "copy"] {
            let table = json!({ "schema": "public", "name": "t" });
            let body = json!({ "format": format, "name": "x", "table": table });
            let path = format!("/api/tabs/t/results/{result}/exports");
            let key = app.post(&path, body).await.ok().json()["key"].as_str().unwrap().to_owned();
            // Starts the highest value again.
            std::fs::write("/proc/self/clear_refs", "5").unwrap();
            let before = memory("VmRSS");
            let path = format!("/api/tabs/t/exports/{key}/file");
            let mut file = app.start("GET", &path, None, &[]).await.into_body();
            let mut size = 0;
            while let Some(part) = file.frame().await {
                size += part.unwrap().into_data().unwrap().len();
            }
            let taken = memory("VmHWM").saturating_sub(before);
            assert!(size > 10 * MB, "{format} has only {size} bytes");
            assert!(taken < 4 * MB, "{format} took {} MB", taken / MB);
        }
    })
    .await;
}

#[tokio::test]
async fn wide_rows_do_not_pile_up_before_a_paused_browser() {
    both(|db| async move {
        let _turn = TURN.lock().await;
        let (app, id) = connected(&db).await;
        // `COPY` writes each of these characters as four.
        let script = "select case when g > 500 then repeat(';', 3000000) end as t
                      from generate_series(1, 520) g";
        let body = json!({ "connectionId": id, "script": script });
        let read = app.post("/api/tabs/t/run", body).await.ok().lines().ok();
        let result = &read.one("columns")["resultId"];
        let table = json!({ "schema": "public", "name": "t" });
        let body = json!({ "format": "copy", "name": "x", "table": table });
        let path = format!("/api/tabs/t/results/{result}/exports");
        let key = app.post(&path, body).await.ok().json()["key"].as_str().unwrap().to_owned();
        std::fs::write("/proc/self/clear_refs", "5").unwrap();
        let before = memory("VmRSS");
        let _paused = app.start("GET", &format!("/api/tabs/t/exports/{key}/file"), None, &[]).await;
        // Long enough to write what may wait.
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        let taken = memory("VmHWM").saturating_sub(before);
        println!("Postgres {}: {} MB", db.version, taken / MB);
        assert!(taken < 75 * MB, "{} MB wait", taken / MB);
    })
    .await;
}
