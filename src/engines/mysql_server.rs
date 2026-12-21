//! MySQL engine, ported from searx/engines/mysql_server.py.
//!
//! An offline engine: it runs the configured SELECT statement against a MySQL
//! server and returns the rows as key/value results.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, mpsc};
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;

use crate::engine::util::ResultBuilder;
use crate::engine::{
    Engine, EngineDefaults, EngineError, EngineItem, EngineMeta, EngineRequest, EngineResponse,
};
use crate::query::Query;
use crate::results::Template;
use crate::settings::EngineConfig;

// engine-id: mysql_server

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SqlFlavor {
    Mysql,
    Mariadb,
}

/// Connection settings shared by the MySQL and MariaDB engines.
pub(crate) struct SqlConnection {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) database: String,
    pub(crate) username: String,
    pub(crate) password: String,
    pub(crate) query_str: String,
    pub(crate) limit: i64,
    timeout: Duration,
    flavor: SqlFlavor,
    permits: Arc<Semaphore>,
}

impl SqlConnection {
    pub(crate) fn from_meta(meta: &EngineMeta, engine: &str) -> Result<Self, String> {
        let query_str = meta.opt_str("query_str").unwrap_or("").trim().to_string();
        if query_str.is_empty() {
            return Err(format!("{engine} requires the query_str option"));
        }
        if !query_str.to_lowercase().starts_with("select ") {
            return Err(format!("{engine} only supports SELECT statements"));
        }
        Ok(Self {
            host: meta.opt_str("host").unwrap_or("127.0.0.1").to_string(),
            port: meta
                .opt_i64("port")
                .and_then(|value| u16::try_from(value).ok())
                .unwrap_or(3306),
            database: meta.opt_str("database").unwrap_or("").to_string(),
            username: meta.opt_str("username").unwrap_or("").to_string(),
            password: meta.opt_str("password").unwrap_or("").to_string(),
            query_str,
            limit: meta.opt_i64("limit").unwrap_or(10).max(1),
            timeout: meta.timeout.max(Duration::from_millis(100)),
            flavor: if engine == "mariadb_server" {
                SqlFlavor::Mariadb
            } else {
                SqlFlavor::Mysql
            },
            permits: Arc::new(Semaphore::new(4)),
        })
    }

    /// Run the configured query and return the rows.
    pub(crate) fn rows(
        &self,
        query: &str,
        pageno: u32,
    ) -> Result<Vec<BTreeMap<String, String>>, String> {
        let permit = self
            .permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| "mysql: too many concurrent queries".to_string())?;
        let deadline = Instant::now() + self.timeout;
        let options = mysql::OptsBuilder::new()
            .ip_or_hostname(Some(self.host.clone()))
            .tcp_port(self.port)
            .db_name(Some(self.database.clone()))
            .user(Some(self.username.clone()))
            .pass(Some(self.password.clone()))
            .prefer_socket(false);
        let query = query.to_owned();
        let query_str = self.query_str.clone();
        let flavor = self.flavor;
        let limit = self.limit;
        let offset = i64::from(pageno.saturating_sub(1)).saturating_mul(limit);
        let (send, receive) = mpsc::sync_channel(1);
        // Socket timeouts only bound individual reads, and DNS can block before the
        // socket opens. Retain the permit until the worker exits.
        std::thread::Builder::new()
            .name("mysql-query".into())
            .spawn(move || {
                let rows = query_rows(options, flavor, &query_str, &query, limit, offset, deadline);
                drop(permit);
                let _ = send.send(rows);
            })
            .map_err(|error| format!("mysql: cannot start query worker: {error}"))?;
        receive
            .recv_timeout(remaining_time(deadline)?)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => "mysql: query timed out".to_owned(),
                mpsc::RecvTimeoutError::Disconnected => "mysql: query worker stopped".to_owned(),
            })?
    }
}

fn remaining_time(deadline: Instant) -> Result<Duration, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("mysql: query timed out".into());
    }
    Ok(remaining)
}

fn query_rows(
    options: mysql::OptsBuilder,
    flavor: SqlFlavor,
    query_str: &str,
    query: &str,
    limit: i64,
    offset: i64,
    deadline: Instant,
) -> Result<Vec<BTreeMap<String, String>>, String> {
    use mysql::prelude::Queryable;

    let remaining = remaining_time(deadline)?;
    let mut connection = mysql::Conn::new(
        options
            .tcp_connect_timeout(Some(remaining))
            .read_timeout(Some(remaining))
            .write_timeout(Some(remaining)),
    )
    .map_err(|error| format!("mysql: cannot connect: {error}"))?;
    let remaining = remaining_time(deadline)?;
    let select = match flavor {
        SqlFlavor::Mysql => mysql_select_statement(query_str, remaining),
        SqlFlavor::Mariadb => {
            let seconds = remaining.as_millis().max(1) as f64 / 1000.0;
            connection
                .query_drop(format!("SET SESSION max_statement_time = {seconds:.3}"))
                .map_err(|error| format!("mariadb: cannot set the statement timeout: {error}"))?;
            query_str.to_owned()
        }
    };
    remaining_time(deadline)?;
    let statement = format!("{select} LIMIT {limit} OFFSET {offset}");
    let rows = connection
        .exec_iter(statement.as_str(), (query,))
        .map_err(|error| format!("mysql: query failed: {error}"))?;
    let mut collected = Vec::new();
    for row in rows {
        remaining_time(deadline)?;
        let row = row.map_err(|error| format!("mysql: row failed: {error}"))?;
        let mut map = BTreeMap::new();
        for (index, column) in row.columns_ref().iter().enumerate() {
            let value = row
                .as_ref(index)
                .and_then(|value| mysql::from_value_opt::<String>(value.clone()).ok())
                .unwrap_or_default();
            map.insert(column.name_str().to_string(), value);
        }
        collected.push(map);
    }
    remaining_time(deadline)?;
    Ok(collected)
}

fn mysql_select_statement(query: &str, timeout: Duration) -> String {
    static TIME_HINT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r#"(?i)\bMAX_EXECUTION_TIME\s*\(\s*([0-9]+)\s*\)|`(?:``|[^`])*`|'(?:''|\\.|[^'\\])*'|"(?:""|\\.|[^"\\])*""#,
        )
        .expect("valid hint pattern")
    });
    let mut millis = timeout.as_millis().max(1);
    let (head, rest) = query.split_at(6);
    let body = rest.trim_start();
    if let Some((hints, select)) = body
        .strip_prefix("/*+")
        .and_then(|hints| hints.split_once("*/"))
    {
        let other_hints = TIME_HINT.replace_all(hints, |matched: &regex::Captures<'_>| {
            let Some(value) = matched.get(1) else {
                return matched[0].to_owned();
            };
            if let Ok(existing) = value.as_str().parse::<u128>()
                && existing > 0
            {
                millis = millis.min(existing);
            }
            String::new()
        });
        let other_hints = other_hints.trim();
        let separator = if other_hints.is_empty() { "" } else { " " };
        return format!(
            "{head} /*+ MAX_EXECUTION_TIME({millis}){separator}{other_hints} */{select}"
        );
    }
    format!("{head} /*+ MAX_EXECUTION_TIME({millis}) */ {body}")
}

/// A MySQL backed engine.
pub struct MysqlServer {
    meta: EngineMeta,
    connection: SqlConnection,
}

impl MysqlServer {
    pub fn from_config(config: &EngineConfig) -> Result<Arc<Self>, String> {
        let meta = EngineMeta::from_config(config, DEFAULTS);
        let connection = SqlConnection::from_meta(&meta, "mysql_server")?;
        Ok(Arc::new(Self { meta, connection }))
    }
}

impl Engine for MysqlServer {
    fn meta(&self) -> &EngineMeta {
        &self.meta
    }

    fn build_request(&self, _query: &Query, _pageno: u32) -> Result<EngineRequest, EngineError> {
        Err(EngineError::Message(
            "mysql_server is an offline engine".into(),
        ))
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
        let rows = self
            .connection
            .rows(&query.query_text(), pageno)
            .map_err(EngineError::Message)?;
        Ok(rows
            .into_iter()
            .enumerate()
            .map(|(index, row)| row_to_item(index, row))
            .collect())
    }
}

/// One row as a key/value result (upstream KeyValue result type).
pub(crate) fn row_to_item(index: usize, row: BTreeMap<String, String>) -> EngineItem {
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

    fn config() -> EngineConfig {
        let mut config = EngineConfig::new("mysql", "mysql_server", "", &["general"]);
        config.extra.insert(
            "query_str".into(),
            toml::Value::String("SELECT * FROM docs WHERE body = ?".into()),
        );
        config
    }

    #[test]
    fn merges_time_hints_using_the_strictest_positive_limit() {
        let timeout = Duration::from_millis(2_000);
        assert_eq!(
            mysql_select_statement(
                "select /*+ max_execution_time ( 25 ) MAX_EXECUTION_TIME(80) NO_ICP(docs) */ * FROM docs",
                timeout,
            ),
            "select /*+ MAX_EXECUTION_TIME(25) NO_ICP(docs) */ * FROM docs"
        );
        assert_eq!(
            mysql_select_statement("SELECT /*+ MAX_EXECUTION_TIME(0) */ ?", timeout),
            "SELECT /*+ MAX_EXECUTION_TIME(2000) */ ?"
        );
        assert_eq!(
            mysql_select_statement("SELECT /*+ MAX_EXECUTION_TIME(9000) */ ?", timeout),
            "SELECT /*+ MAX_EXECUTION_TIME(2000) */ ?"
        );
        assert_eq!(
            mysql_select_statement("SELECT /*+ QB_NAME(`MAX_EXECUTION_TIME(5)`) */ ?", timeout),
            "SELECT /*+ MAX_EXECUTION_TIME(2000) QB_NAME(`MAX_EXECUTION_TIME(5)`) */ ?"
        );
    }

    #[test]
    fn requires_a_select_statement() {
        let bare = EngineConfig::new("mysql", "mysql_server", "", &["general"]);
        assert!(MysqlServer::from_config(&bare).is_err());
    }

    #[test]
    fn the_execution_bound_joins_an_existing_hint_block() {
        let mut settings = config();
        settings.extra.insert(
            "query_str".into(),
            toml::Value::String("SELECT /*+ NO_ICP(docs) */ * FROM docs".into()),
        );
        settings.timeout = Some(2.0);
        let engine = MysqlServer::from_config(&settings).expect("engine");
        assert_eq!(
            mysql_select_statement(&engine.connection.query_str, engine.connection.timeout),
            "SELECT /*+ MAX_EXECUTION_TIME(2000) NO_ICP(docs) */ * FROM docs"
        );
        settings.extra.insert(
            "query_str".into(),
            toml::Value::String("SELECT /*+NO_ICP(docs) */ * FROM docs".into()),
        );
        let tight = MysqlServer::from_config(&settings).expect("engine");
        assert_eq!(
            mysql_select_statement(&tight.connection.query_str, tight.connection.timeout),
            "SELECT /*+ MAX_EXECUTION_TIME(2000) NO_ICP(docs) */ * FROM docs"
        );
        let plain = MysqlServer::from_config(&config()).expect("engine");
        assert_eq!(
            mysql_select_statement(&plain.connection.query_str, plain.connection.timeout),
            "SELECT /*+ MAX_EXECUTION_TIME(5000) */ * FROM docs WHERE body = ?"
        );
    }

    #[test]
    fn reads_the_connection_settings() {
        let engine = MysqlServer::from_config(&config()).expect("engine");
        assert_eq!(engine.connection.host, "127.0.0.1");
        assert_eq!(engine.connection.port, 3306);
        assert_eq!(engine.connection.permits.available_permits(), 4);
        assert!(engine.is_offline());
    }

    #[test]
    fn rows_become_keyvalue_results() {
        let mut row = BTreeMap::new();
        row.insert("title".to_string(), "Doc".to_string());
        match row_to_item(0, row) {
            EngineItem::Result(result) => {
                assert_eq!(result.title, "Doc");
                assert_eq!(result.template, Template::KeyValue);
            }
            _ => panic!("expected a result"),
        }
    }
}
