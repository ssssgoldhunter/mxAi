use chrono::Utc;
use rusqlite::{params, Connection};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const USAGE_DB_PATH: &str = "/Users/limeng/workspaces/LocalAI/data/usage.db";

#[derive(Clone)]
pub struct UsageDb(Arc<Mutex<Connection>>);

pub struct UsageSource {
    pub scope: &'static str,
    pub provider_id: String,
}

struct Record {
    timestamp: i64,
    source: UsageSource,
    model: String,
    prompt_tokens: Option<i64>,
    completion_tokens: Option<i64>,
    total_tokens: Option<i64>,
    latency_ms: i64,
    status_code: u16,
    transport_error: bool,
}

pub struct UsageTrace {
    db: UsageDb,
    start: Instant,
    record: Option<Record>,
}

impl UsageDb {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(path)
                .map_err(|err| err.to_string())?;
        }
        let connection = Connection::open(path).map_err(|err| err.to_string())?;
        connection
            .busy_timeout(Duration::from_secs(2))
            .map_err(|err| err.to_string())?;
        connection
            .execute_batch(
                "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS usage_requests (
                 id INTEGER PRIMARY KEY,
                 timestamp INTEGER NOT NULL,
                 provider_id TEXT NOT NULL,
                 model TEXT NOT NULL,
                 prompt_tokens INTEGER,
                 completion_tokens INTEGER,
                 total_tokens INTEGER,
                 latency_ms INTEGER NOT NULL,
                 status_code INTEGER NOT NULL,
                 transport_error INTEGER NOT NULL DEFAULT 0,
                 source TEXT NOT NULL DEFAULT 'cloud'
             );
             CREATE INDEX IF NOT EXISTS usage_requests_time ON usage_requests(timestamp);",
            )
            .map_err(|err| err.to_string())?;
        let has_source: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('usage_requests') WHERE name = 'source')",
            [], |row| row.get(0),
        ).map_err(|err| err.to_string())?;
        if !has_source {
            // Entries from the previous schema recorded only cloud traffic.
            connection
                .execute_batch(
                    "ALTER TABLE usage_requests ADD COLUMN source TEXT NOT NULL DEFAULT 'cloud';",
                )
                .map_err(|err| err.to_string())?;
        }
        Ok(Self(Arc::new(Mutex::new(connection))))
    }

    pub fn trace(&self, source: UsageSource, model: String) -> UsageTrace {
        UsageTrace {
            db: self.clone(),
            start: Instant::now(),
            record: Some(Record {
                timestamp: Utc::now().timestamp_millis(),
                source,
                model,
                prompt_tokens: None,
                completion_tokens: None,
                total_tokens: None,
                latency_ms: 0,
                status_code: 499,
                transport_error: false,
            }),
        }
    }

    fn insert(&self, record: Record) {
        let result = self.0.lock().unwrap().execute(
            "INSERT INTO usage_requests (timestamp, source, provider_id, model, prompt_tokens,
                completion_tokens, total_tokens, latency_ms, status_code, transport_error)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                record.timestamp,
                record.source.scope,
                record.source.provider_id,
                record.model,
                record.prompt_tokens,
                record.completion_tokens,
                record.total_tokens,
                record.latency_ms,
                record.status_code,
                record.transport_error
            ],
        );
        if let Err(err) = result {
            eprintln!("Cannot save local gateway usage: {err}");
        }
    }
}

impl UsageTrace {
    pub fn status(&mut self, status: u16) {
        if let Some(record) = &mut self.record {
            record.status_code = status;
        }
    }

    pub fn failed(&mut self) {
        if let Some(record) = &mut self.record {
            record.transport_error = true;
        }
    }

    pub fn observe(&mut self, value: &Value) {
        let Some(record) = &mut self.record else {
            return;
        };
        if value.get("error").is_some_and(|error| !error.is_null()) {
            record.transport_error = true;
        }
        let usage = &value["usage"];
        fn count(value: &Value) -> Option<i64> {
            value.as_u64().and_then(|value| i64::try_from(value).ok())
        }
        record.prompt_tokens = count(&usage["prompt_tokens"]).or(record.prompt_tokens);
        record.completion_tokens = count(&usage["completion_tokens"]).or(record.completion_tokens);
        record.total_tokens = count(&usage["total_tokens"]).or(record.total_tokens);
    }

    fn take(&mut self) -> Option<Record> {
        let mut record = self.record.take()?;
        record.latency_ms = self.start.elapsed().as_millis().min(i64::MAX as u128) as i64;
        if record.total_tokens.is_none() {
            record.total_tokens = record
                .prompt_tokens
                .zip(record.completion_tokens)
                .and_then(|(input, output)| input.checked_add(output));
        }
        Some(record)
    }

    pub async fn finish(&mut self) {
        if let Some(record) = self.take() {
            let db = self.db.clone();
            let _ = tokio::task::spawn_blocking(move || db.insert(record)).await;
        }
    }
}

impl Drop for UsageTrace {
    fn drop(&mut self) {
        if let (Some(record), Ok(runtime)) = (self.take(), tokio::runtime::Handle::try_current()) {
            let db = self.db.clone();
            runtime.spawn_blocking(move || db.insert(record));
        }
    }
}
