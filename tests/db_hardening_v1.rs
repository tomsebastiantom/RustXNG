#![cfg(feature = "db-engines")]

use std::io::Write;
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustxng::engine::{Engine, EngineRegistry};
use rustxng::engines::{
    mariadb_server::MariadbServer, mongodb::Mongodb, mysql_server::MysqlServer, sqlite::Sqlite,
};
use rustxng::query::Query;
use rustxng::settings::EngineConfig;

fn query() -> Query {
    Query::parse("example", &EngineRegistry::default(), &[])
}

fn with_string(config: &mut EngineConfig, key: &str, value: &str) {
    config
        .extra
        .insert(key.into(), toml::Value::String(value.into()));
}

#[test]
fn sqlite_accepts_year_long_timeout_and_never_creates_a_database() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("database.sqlite");
    let mut config = EngineConfig::new("sqlite", "sqlite", "", &["general"]);
    config.timeout = Some(31_536_000.0);
    with_string(&mut config, "database", database.to_str().unwrap());
    with_string(&mut config, "query_str", "SELECT :query AS title FROM docs");
    let engine = Sqlite::from_config(&config).unwrap();

    let error = engine.search_offline(&query(), 1).unwrap_err();
    assert!(error.to_string().contains("cannot open"), "{error}");
    assert!(!database.exists());

    rusqlite::Connection::open(&database)
        .unwrap()
        .execute_batch("CREATE TABLE docs(id INT); INSERT INTO docs VALUES (1);")
        .unwrap();
    assert_eq!(engine.search_offline(&query(), 1).unwrap().len(), 1);
}

#[test]
fn mysql_and_mariadb_limit_the_total_time_for_a_dripping_handshake() {
    for id in ["mysql_server", "mariadb_server"] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut config = EngineConfig::new(id, id, "", &["general"]);
        config.timeout = Some(0.2);
        config.extra.insert(
            "port".into(),
            toml::Value::Integer(i64::from(listener.local_addr().unwrap().port())),
        );
        with_string(&mut config, "query_str", "SELECT ?");
        let engine: Arc<dyn Engine> = if id == "mysql_server" {
            MysqlServer::from_config(&config).unwrap()
        } else {
            MariadbServer::from_config(&config).unwrap()
        };
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            for byte in [128, 0, 0, 0, 10, 0, 0, 0, 0, 0] {
                if stream.write_all(&[byte]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(90));
            }
        });
        let start = Instant::now();
        let error = engine.search_offline(&query(), 1).unwrap_err();
        assert!(error.to_string().contains("query timed out"), "{error}");
        assert!(start.elapsed() < Duration::from_millis(750));
        server.join().unwrap();
    }
}

#[tokio::test]
async fn mongodb_times_out_inside_an_existing_tokio_runtime() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut config = EngineConfig::new("mongodb", "mongodb", "", &["general"]);
    config.timeout = Some(0.2);
    config.extra.insert(
        "port".into(),
        toml::Value::Integer(i64::from(listener.local_addr().unwrap().port())),
    );
    for (option, value) in [
        ("database", "test"),
        ("collection", "docs"),
        ("key", "title"),
    ] {
        with_string(&mut config, option, value);
    }
    let engine = Mongodb::from_config(&config).unwrap();
    let started = Instant::now();
    let error = engine.search_offline(&query(), 1).unwrap_err();
    assert!(error.to_string().contains("timed out"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(2));
}
