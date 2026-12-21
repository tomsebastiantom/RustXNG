//! End-to-end regression coverage for request-body, template and index hardening.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode, header};
use axum::routing::get;
use futures::stream::{self, StreamExt};
use http_body_util::BodyExt;
use tempfile::TempDir;
use tower::ServiceExt;

use rustxng::aggregator::Searcher;
use rustxng::settings::{EngineConfig, Settings};
use rustxng::web::{AppState, router_with_body_read_timeout};

const BIN: &str = env!("CARGO_BIN_EXE_rustxng-index");
const MWMBL_RESPONSE: &str = r#"[
  {
    "url": "https://example.com/rust",
    "title": [{"value": "The Rust Programming Language"}],
    "extract": [{"value": "A language empowering everyone."}]
  }
]"#;

async fn start_fake_engine() -> String {
    start_fake_engine_with_delay(Duration::ZERO).await
}

async fn start_fake_engine_with_delay(delay: Duration) -> String {
    let response = MWMBL_RESPONSE.to_string();
    let app = Router::new().route(
        "/api/v1/search/",
        get(move || {
            let response = response.clone();
            async move {
                tokio::time::sleep(delay).await;
                ([(header::CONTENT_TYPE, "application/json")], response)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address: SocketAddr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{address}/api/v1")
}

fn settings_for(base_url: &str) -> Settings {
    let mut settings = Settings::defaults();
    settings.search.wikipedia_index_path = String::new();
    settings.search.local_index_path = String::new();
    let mut engine = EngineConfig::new("mwmbl", "mwmbl", "mwm", &["general"]);
    engine.base_url = Some(base_url.to_string());
    engine.timeout = Some(1.0);
    settings.engines = vec![engine];
    settings.search.autocomplete = "none".to_string();
    settings.search.timeout_limit = 1.0;
    settings.server.secret_key = "test".to_string();
    settings
}

fn app(settings: Settings, body_timeout: Duration) -> Router {
    let searcher = Searcher::new(settings).expect("searcher");
    router_with_body_read_timeout(AppState::new(searcher), body_timeout)
}

async fn body_text(response: axum::response::Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8_lossy(&bytes).to_string()
}

async fn get_with_cookie(app: &Router, uri: &str, cookie: &str) -> (StatusCode, String) {
    let request = Request::builder()
        .uri(uri)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    (response.status(), body_text(response).await)
}

fn stalled_body(prefix: &'static [u8]) -> Body {
    let first = stream::once(async move { Ok::<Bytes, Infallible>(Bytes::from_static(prefix)) });
    let rest = stream::pending::<Result<Bytes, Infallible>>();
    Body::from_stream(first.chain(rest))
}

#[tokio::test]
async fn stalled_post_bodies_time_out_without_blocking_streaming_responses() {
    let base_url = start_fake_engine_with_delay(Duration::from_millis(120)).await;
    let mut settings = settings_for(&base_url);
    settings.mcp.http = true;
    let state = AppState::new(Searcher::new(settings).expect("searcher"));
    let metrics = state.searcher.metrics.clone();
    let app = router_with_body_read_timeout(state, Duration::from_millis(50));

    let started = Instant::now();
    let request = Request::builder()
        .method("POST")
        .uri("/search")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::ACCEPT, "application/json")
        .body(stalled_body(b"q=rust&format=json&"))
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(2), app.clone().oneshot(request))
        .await
        .expect("the stalled form body must not hang")
        .unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert_eq!(
        status,
        StatusCode::REQUEST_TIMEOUT,
        "unexpected slow-body status: {}",
        body_text(response).await
    );
    assert!(
        content_type.starts_with("application/json"),
        "a JSON caller must get a JSON timeout error, got {content_type:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the stalled body was not bounded"
    );

    let before = metrics.snapshot();
    assert_eq!((before.response_4xx, before.response_5xx), (1, 0));
    let mcp_started = Instant::now();
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("host", "127.0.0.1:29483")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .body(stalled_body(
            br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":"#,
        ))
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(2), app.clone().oneshot(request))
        .await
        .expect("the stalled MCP body must not hang")
        .unwrap();
    let status = response.status();
    let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
    let body = body_text(response).await;
    assert_eq!(status, StatusCode::REQUEST_TIMEOUT, "{body}");
    assert_eq!(content_type.expect("a media type"), "application/json");
    assert_eq!(
        json(&body),
        serde_json::json!({
            "error": "request body read timed out",
            "error_kind": "validation",
        })
    );
    let after = metrics.snapshot();
    assert_eq!(
        (after.response_4xx, after.response_5xx),
        (2, 0),
        "the 408 is counted once, and nothing else is"
    );
    assert!(
        mcp_started.elapsed() < Duration::from_secs(2),
        "the stalled MCP body was not bounded"
    );

    let streaming_started = Instant::now();
    let payload = serde_json::json!({
        "question": "rust",
        "queries": ["rust"],
        "max_queries": 1,
        "max_sources": 1,
        "depth": 1,
        "timeout_secs": 2,
        "max_requests": 1,
        "stream": true
    });
    let request = Request::builder()
        .method("POST")
        .uri("/research")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&payload).unwrap()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let collected = tokio::time::timeout(Duration::from_secs(3), response.into_body().collect())
        .await
        .expect("the event stream must finish")
        .expect("the event stream body must be valid")
        .to_bytes();
    let events = String::from_utf8_lossy(&collected);
    assert!(events.contains("event: query"), "{events}");
    assert!(events.contains("event: done"), "{events}");
    assert!(
        streaming_started.elapsed() >= Duration::from_millis(100),
        "the stream ended before exceeding the request-body deadline"
    );
}

#[tokio::test]
async fn template_fields_render_request_overrides_without_cookie_injection() {
    let base_url = start_fake_engine().await;
    let app = app(settings_for(&base_url), Duration::from_secs(1));

    let (status, body) = get_with_cookie(
        &app,
        "/search?q=rust&theme=dark&autocomplete=mwmbl",
        "theme=black; autocomplete=duckduckgo",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<html lang=\"en\" data-theme=\"dark\">"));
    let pinned = body.find("dataset.theme = \"dark\"").expect("pinned theme");
    assert!(body.find("dataset.theme = preference").unwrap() < pinned);
    assert!(body.contains("var remoteEnabled = true"));
    assert!(body.contains("'&backend=none' : '&backend=mwmbl'"));

    let hostile = "autocomplete=duckduckgo\";alert(1);//";
    let (status, body) = get_with_cookie(&app, "/search?q=rust", hostile).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("alert(1)"), "the backend reached JavaScript");

    let (status, body) = get_with_cookie(
        &app,
        "/search?q=rust&autocomplete=none",
        "autocomplete=duckduckgo",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("var remoteEnabled = false"));
}

/// A `rustxng` process that is killed when the test ends.
struct Server {
    process: std::process::Child,
    address: SocketAddr,
    _directory: TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Server {
    fn start(idle_timeout: u64) -> Self {
        use std::io::{BufRead as _, BufReader};

        let directory = tempfile::tempdir().unwrap();
        let settings = directory.path().join("settings.toml");
        std::fs::write(
            &settings,
            "use_default_settings = false\n\
             [server]\nbind_address = \"127.0.0.1\"\nsecret_key = \"hardening-test\"\n\
             [search]\nlocal_index_path = \"\"\n\
             [mcp]\nhttp = true\n",
        )
        .unwrap();
        let mut process = Command::new(env!("CARGO_BIN_EXE_rustxng"))
            .args(["--port", "0", "--config"])
            .arg(&settings)
            .env("RUST_LOG", "info")
            .env("RUSTXNG_IDLE_TIMEOUT", idle_timeout.to_string())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(process.stderr.take().unwrap()).lines();
        let address = lines
            .by_ref()
            .map_while(Result::ok)
            .find_map(|line| {
                Some(
                    line.split_once("listening on http://")?
                        .1
                        .trim()
                        .to_string(),
                )
            })
            .expect("the server announces its address");
        // Keep draining, or the server blocks on a full pipe.
        std::thread::spawn(move || lines.for_each(drop));
        Self {
            process,
            address: address.parse().unwrap(),
            _directory: directory,
        }
    }

    fn connect(&self) -> std::net::TcpStream {
        let stream = std::net::TcpStream::connect(self.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream
    }

    /// Sends a request to `/mcp` and returns the stream with its header block.
    fn mcp(&self, method: &str, extra: &str, body: &str) -> (std::net::TcpStream, String) {
        use std::io::{Read as _, Write as _};

        let mut stream = self.connect();
        write!(
            stream,
            "{method} /mcp HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\n\
             Accept: application/json, text/event-stream\r\n{extra}Content-Length: {}\r\n\r\n{body}",
            self.address,
            body.len()
        )
        .unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        (stream, String::from_utf8(head).unwrap())
    }
}

#[test]
fn an_open_event_stream_holds_off_the_idle_shutdown() {
    use std::io::{ErrorKind, Read as _};

    let mut server = Server::start(1);
    let initialize = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;
    let (_, head) = server.mcp("POST", "", initialize);
    let session = head
        .lines()
        .find(|line| line.to_ascii_lowercase().starts_with("mcp-session-id:"))
        .unwrap_or_else(|| panic!("no session: {head}"));
    let (mut events, head) = server.mcp("GET", &format!("{session}\r\n"), "");
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");

    // The idle check runs every five seconds, so one passes while this waits.
    let until = Instant::now() + Duration::from_secs(7);
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        events
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .unwrap();
        match events.read(&mut [0; 1024]) {
            Ok(0) => panic!("the server closed an open event stream"),
            Ok(_) => {}
            Err(error) => assert!(
                matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
                "{error}"
            ),
        }
    }
    assert!(server.process.try_wait().unwrap().is_none());

    drop(events);
    let deadline = Instant::now() + Duration::from_secs(20);
    while server.process.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the idle server must exit");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn loopback_clients_are_exempt_from_the_connection_cap() {
    use std::io::{Read as _, Write as _};

    let server = Server::start(0);
    // A local reverse proxy holds more connections than one client may.
    let mut streams: Vec<_> = (0..140).map(|_| server.connect()).collect();
    for stream in &mut streams {
        stream
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
    }
    for stream in &mut streams {
        let mut status = [0; 12];
        stream.read_exact(&mut status).unwrap();
        assert_eq!(&status, b"HTTP/1.1 200");
    }
}

fn rust_index() -> TempDir {
    let directory = tempfile::tempdir().unwrap();
    let index = rustxng::localindex::LocalIndex::open_for_write(directory.path()).unwrap();
    index
        .add(&rustxng::localindex::Page {
            url: "https://docs.example/rust",
            title: "Rust",
            body: "Notes on rust.",
            lang: "en",
            snippet: "",
        })
        .unwrap();
    index.commit().unwrap();
    directory
}

#[tokio::test]
async fn local_only_pages_keep_remote_autocomplete_off() {
    let index = rust_index();
    let mut settings = settings_for("http://127.0.0.1:1");
    settings.engines.clear();
    settings.search.local_index_path = index.path().display().to_string();
    let app = app(settings, Duration::from_secs(1));

    let (status, body) = get_with_cookie(
        &app,
        "/search?q=rust&theme=dark&autocomplete=wikipedia",
        "autocomplete=duckduckgo",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("data-theme=\"dark\""));
    assert!(body.contains("var remoteEnabled = false"));
    assert!(!body.contains("&backend=wikipedia"));
}

fn run(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .output()
        .expect("rustxng-index must run")
}

fn ok(args: &[&str]) -> String {
    let output = run(args);
    assert!(
        output.status.success(),
        "args {args:?} failed with {:?}:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf-8 stdout")
}

fn json(text: &str) -> serde_json::Value {
    serde_json::from_str(text.trim()).expect("the command prints one JSON report")
}

fn search(index: &Path, query: &str) -> String {
    ok(&[
        "search",
        "--index",
        &index.to_string_lossy(),
        "--limit",
        "20",
        query,
    ])
}

#[test]
fn rustxng_index_lifecycle_survives_the_full_mutation_sequence() {
    let dir = TempDir::new().unwrap();
    let index = dir.path().join("index");
    let backup = dir.path().join("backup");
    let index_arg = index.to_string_lossy().to_string();
    let backup_arg = backup.to_string_lossy().to_string();
    let url = "https://example.com/lifecycle";

    let report = json(&ok(&[
        "upsert-url",
        url,
        "--index",
        &index_arg,
        "--title",
        "Lifecycle",
        "--body",
        "rust lifecycle hardening regression",
        "--lang",
        "en",
    ]));
    assert_eq!(report["documents"], 1, "{report}");

    let hits = search(&index, "lifecycle");
    assert!(hits.contains(url), "{hits}");

    let stats = ok(&["stats", "--index", &index_arg]);
    assert!(stats.contains("documents: 1"), "{stats}");

    let report = json(&ok(&["verify", "--index", &index_arg]));
    assert_eq!(report["ok"], true, "{report}");

    let report = json(&ok(&["compact", "--index", &index_arg]));
    assert!(report["segments_after"].as_u64().unwrap() >= 1, "{report}");

    let report = json(&ok(&["backup", "--index", &index_arg, &backup_arg]));
    assert_eq!(report["num_docs"], 1, "{report}");
    assert!(backup.join("backup-manifest.json").is_file());

    let report = json(&ok(&["restore", "--index", &index_arg, &backup_arg]));
    assert_eq!(report["num_docs"], 1, "{report}");
    let hits = search(&index, "hardening");
    assert!(hits.contains(url), "{hits}");

    let report = json(&ok(&["delete-url", url, "--index", &index_arg]));
    assert_eq!(report["deleted"], true, "{report}");
    let hits = search(&index, "lifecycle");
    assert!(!hits.contains(url), "{hits}");
}
