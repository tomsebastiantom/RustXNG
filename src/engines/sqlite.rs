//! SQLite engine, ported from searx/engines/sqlite.py.
//!
//! An offline engine: it runs the configured SELECT statement against a local
//! SQLite database file and returns the rows as key/value results.

use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use tokio::sync::Semaphore;

use crate::engine::util::ResultBuilder;
use crate::engine::{
    Engine, EngineDefaults, EngineError, EngineItem, EngineMeta, EngineRequest, EngineResponse,
};
use crate::query::Query;
use crate::results::Template;
use crate::settings::EngineConfig;

// engine-id: sqlite

const DEFAULTS: EngineDefaults = EngineDefaults {
    categories: &["general"],
    shortcut: "",
    paging: true,
    time_range_support: false,
    safesearch: false,
    language_support: false,
    weight: 1.0,
    timeout: 5.0,
};

/// A SQLite database file.
pub struct Sqlite {
    meta: EngineMeta,
    permits: Semaphore,
    database: String,
    query_str: String,
    limit: i64,
}

impl Sqlite {
    pub fn from_config(config: &EngineConfig) -> Result<Arc<Self>, String> {
        let meta = EngineMeta::from_config(config, DEFAULTS);
        let database = meta.opt_str("database").unwrap_or("").trim().to_string();
        if database.is_empty() {
            return Err("sqlite requires the database option".into());
        }
        let query_str = meta.opt_str("query_str").unwrap_or("").trim().to_string();
        if query_str.is_empty() {
            return Err("sqlite requires the query_str option".into());
        }
        if !query_str.to_lowercase().starts_with("select ") {
            return Err("sqlite only supports SELECT statements".into());
        }
        let limit = meta.opt_i64("limit").unwrap_or(10).max(1);
        Ok(Arc::new(Self {
            meta,
            permits: Semaphore::new(4),
            database,
            query_str,
            limit,
        }))
    }

    fn open_database(&self) -> Result<rusqlite::Connection, EngineError> {
        let flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        rusqlite::Connection::open_with_flags(&self.database, flags).map_err(|error| {
            EngineError::Message(format!("sqlite: cannot open {}: {error}", self.database))
        })
    }
}

/// Interrupts a SQLite query when its watchdog is not stopped in time.
struct InterruptWatchdog {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl InterruptWatchdog {
    fn start(handle: rusqlite::InterruptHandle, timeout: Duration) -> Self {
        let (stop, wait) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut interval = timeout;
            while let Err(mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(interval) {
                handle.interrupt();
                interval = Duration::from_millis(25);
            }
        });
        Self {
            stop: Some(stop),
            thread: Some(thread),
        }
    }
}

impl Drop for InterruptWatchdog {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Engine for Sqlite {
    fn meta(&self) -> &EngineMeta {
        &self.meta
    }

    fn build_request(&self, _query: &Query, _pageno: u32) -> Result<EngineRequest, EngineError> {
        Err(EngineError::Message("sqlite is an offline engine".into()))
    }

    fn parse(
        &self,
        _response: &EngineResponse,
        _query: &Query,
    ) -> Result<Vec<EngineItem>, EngineError> {
        Ok(Vec::new())
    }

    fn is_offline(&self) -> bool {
        true
    }

    fn search_offline(&self, query: &Query, pageno: u32) -> Result<Vec<EngineItem>, EngineError> {
        // Fail fast rather than queueing another blocking thread behind a stuck database.
        let _permit = self
            .permits
            .try_acquire()
            .map_err(|_| EngineError::Message("sqlite: too many concurrent queries".into()))?;
        let timeout = self.meta.timeout.max(Duration::from_millis(100));
        let connection = self.open_database()?;
        connection
            .busy_timeout(timeout.min(Duration::from_millis(i32::MAX as u64)))
            .map_err(|error| EngineError::Message(format!("sqlite: cannot configure: {error}")))?;
        let _watchdog = InterruptWatchdog::start(connection.get_interrupt_handle(), timeout);
        let offset = i64::from(pageno.saturating_sub(1)) * self.limit;
        let statement = format!(
            "{} LIMIT :limit OFFSET :offset",
            self.query_str.trim_end_matches(';')
        );
        let mut prepared = connection.prepare(&statement).map_err(|error| {
            EngineError::Message(format!("sqlite: cannot prepare the query: {error}"))
        })?;
        let columns: Vec<String> = prepared.column_names().map(str::to_string).collect();
        let mut rows = prepared
            .query(rusqlite::named_params! {
                ":query": query.query_text(),
                ":limit": self.limit,
                ":offset": offset,
            })
            .map_err(|error| EngineError::Message(format!("sqlite: query failed: {error}")))?;
        let mut results = Vec::new();
        let mut index = 0;
        while let Some(row) = rows
            .next()
            .map_err(|error| EngineError::Message(format!("sqlite: row error: {error}")))?
        {
            let mut map = BTreeMap::new();
            for (column_index, name) in columns.iter().enumerate() {
                let value = match row.get::<usize, rusqlite::types::Value>(column_index) {
                    Ok(rusqlite::types::Value::Null) | Err(_) => String::new(),
                    Ok(rusqlite::types::Value::Integer(number)) => number.to_string(),
                    Ok(rusqlite::types::Value::Real(number)) => number.to_string(),
                    Ok(rusqlite::types::Value::Text(text)) => text,
                    Ok(rusqlite::types::Value::Blob(blob)) => {
                        format!("<{} bytes>", blob.len())
                    }
                };
                if !value.is_empty() {
                    map.insert(name.clone(), value);
                }
            }
            results.push(row_to_item(index, map));
            index += 1;
        }
        Ok(results)
    }
}

fn row_to_item(index: usize, row: BTreeMap<String, String>) -> EngineItem {
    let title = ["title", "name", "label", "valkey_key"]
        .iter()
        .find_map(|key| row.get(*key).filter(|value| !value.is_empty()).cloned())
        .or_else(|| row.values().find(|value| !value.is_empty()).cloned())
        .unwrap_or_else(|| format!("row {}", index + 1));
    let mut builder =
        ResultBuilder::new(format!("keyvalue:{index}"), title).template(Template::KeyValue);
    for (key, value) in &row {
        builder = builder.metadata(key, value);
    }
    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(database: &str) -> Arc<Sqlite> {
        let mut config = EngineConfig::new("sqlite", "sqlite", "", &["general"]);
        config
            .extra
            .insert("database".into(), toml::Value::String(database.into()));
        config.extra.insert(
            "query_str".into(),
            toml::Value::String(
                "SELECT title, body FROM docs WHERE body LIKE '%' || :query || '%'".into(),
            ),
        );
        Sqlite::from_config(&config).expect("engine")
    }

    #[test]
    fn requires_a_database_and_a_select_statement() {
        let bare = EngineConfig::new("sqlite", "sqlite", "", &["general"]);
        assert!(Sqlite::from_config(&bare).is_err());
    }

    #[test]
    fn excess_queries_fail_fast_instead_of_queueing() {
        let engine = engine(":memory:");
        let permits = (0..4)
            .map(|_| engine.permits.try_acquire().expect("permit"))
            .collect::<Vec<_>>();
        let query = Query::parse("rust", &crate::engine::EngineRegistry::default(), &[]);
        let error = engine.search_offline(&query, 1).expect_err("busy engine");
        match error {
            EngineError::Message(message) => {
                assert!(message.contains("too many concurrent queries"), "{message}")
            }
            other => panic!("unexpected error: {other:?}"),
        }
        drop(permits);
    }

    #[test]
    fn existing_databases_are_opened_read_only() {
        let file = tempfile::NamedTempFile::new().unwrap();
        rusqlite::Connection::open(file.path()).unwrap();
        let engine = engine(file.path().to_str().unwrap());
        assert!(engine.open_database().unwrap().is_readonly("main").unwrap());
    }

    #[test]
    fn watchdog_interrupts_a_statement_started_after_the_deadline() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        let watchdog = InterruptWatchdog::start(connection.get_interrupt_handle(), Duration::ZERO);
        std::thread::sleep(Duration::from_millis(75));
        let result: rusqlite::Result<i64> = connection.query_row(
            "WITH RECURSIVE cnt(x) AS (
                 SELECT 1 UNION ALL SELECT x + 1 FROM cnt WHERE x < 10000000
             ) SELECT max(x) FROM cnt",
            [],
            |row| row.get(0),
        );
        assert!(matches!(
            result.unwrap_err().sqlite_error_code(),
            Some(rusqlite::ErrorCode::OperationInterrupted)
        ));
        drop(watchdog);
    }

    #[test]
    fn long_queries_are_interrupted_at_the_engine_timeout() {
        let mut config = EngineConfig::new("sqlite", "sqlite", "", &["general"]);
        config.timeout = Some(0.1);
        config
            .extra
            .insert("database".into(), toml::Value::String(":memory:".into()));
        config.extra.insert(
            "query_str".into(),
            toml::Value::String(
                "SELECT max(x) AS title FROM (
                     WITH RECURSIVE cnt(x) AS (
                         SELECT 1 UNION ALL SELECT x + 1 FROM cnt WHERE x < 10000000
                     )
                     SELECT x FROM cnt
                 ) WHERE length(:query) >= 0"
                    .into(),
            ),
        );
        let engine = Sqlite::from_config(&config).expect("engine");
        let query = Query::parse("rust", &crate::engine::EngineRegistry::default(), &[]);
        let started = std::time::Instant::now();
        let error = engine
            .search_offline(&query, 1)
            .expect_err("interrupted query");
        assert!(started.elapsed() < Duration::from_secs(2));
        match error {
            EngineError::Message(message) => assert!(message.contains("interrupt"), "{message}"),
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn rows_become_keyvalue_results() {
        let directory = std::env::temp_dir().join(format!("rustxng-sqlite-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("dir");
        let path = directory.join("test.db");
        let path_text = path.to_string_lossy().to_string();
        {
            let connection = rusqlite::Connection::open(&path).expect("open");
            connection
                .execute_batch(
                    "CREATE TABLE docs (title TEXT, body TEXT);
                     INSERT INTO docs VALUES ('Doc one', 'hello rust');
                     INSERT INTO docs VALUES ('Doc two', 'other');",
                )
                .expect("schema");
        }
        let engine = engine(&path_text);
        let query = Query::parse("rust", &crate::engine::EngineRegistry::default(), &[]);
        let items = engine.search_offline(&query, 1).expect("search");
        assert_eq!(items.len(), 1);
        match &items[0] {
            EngineItem::Result(result) => {
                assert_eq!(result.title, "Doc one");
                assert_eq!(result.template, Template::KeyValue);
                assert!(result.metadata.contains_key("body"));
            }
            _ => panic!("expected a result"),
        }
        let _ = std::fs::remove_dir_all(&directory);
    }
}
