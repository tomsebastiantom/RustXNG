use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use rustxng::aggregator::Searcher;
use rustxng::engine::EngineRegistry;
use rustxng::query::Query;
use rustxng::settings::Settings;
use rustxng::web::{AppState, preferences::Preferences};
use tower::ServiceExt;

#[test]
fn enabled_engines_keep_their_request_hosts_for_invalid_locales() {
    let settings = Settings::defaults();
    let registry = EngineRegistry::from_settings(&settings).unwrap();
    let mut query = Query::parse("rust repair", &registry, &[]);
    let mut checked = 0;
    for engine in registry.iter() {
        query.locale.clear();
        let regular = engine.build_request(&query, 1).ok();
        for invalid in ["127.0.0.1:443/", "attacker.example/x?"] {
            query.locale = invalid.into();
            assert_eq!(query.engine_language(), "en");
            if let Ok(request) = engine.build_request(&query, 1) {
                let regular = regular
                    .as_ref()
                    .expect("invalid locales cannot enable requests");
                let expected = reqwest::Url::parse(&regular.url).unwrap();
                let actual = reqwest::Url::parse(&request.url).unwrap();
                assert_eq!(actual.origin(), expected.origin(), "{}", engine.name());
                checked += 1;
            }
        }
    }
    assert!(checked > 0);
}

#[test]
fn invalid_locale_cookies_keep_the_configured_locale() {
    let mut settings = Settings::defaults();
    settings.ui.default_locale = "ja-JP".into();
    let preferences = Preferences::from_cookies(Some("locale=attacker.example%2Fx%3F"), &settings);
    assert_eq!(preferences.locale, "ja-JP");
}

#[tokio::test]
async fn invalid_search_locale_returns_a_json_bad_request() {
    let mut settings = Settings::defaults();
    settings.engines.clear();
    settings.search.formats = vec!["json".into()];
    settings.search.wikipedia_index_path.clear();
    settings.search.local_index_path.clear();
    settings.server.secret_key = "security-test".into();
    let app = rustxng::web::router(AppState::new(Searcher::new(settings).unwrap()));
    let response = app
        .oneshot(
            Request::builder()
                .uri("/search?q=rust&format=json&locale=attacker.example%2Fx%3F")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["error"], "invalid locale");
}

#[test]
fn config_check_reports_the_schema_version_and_redacts_parse_errors() {
    let check_config = |path: &std::path::Path| {
        std::process::Command::new(env!("CARGO_BIN_EXE_rustxng"))
            .args(["--profile", "clean", "--check-config", "--config"])
            .arg(path)
            .output()
            .unwrap()
    };
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.toml");
    std::fs::write(&path, "settings_schema_version = 1").unwrap();
    let valid = check_config(&path);
    assert!(valid.status.success());
    let report: serde_json::Value = serde_json::from_slice(&valid.stdout).unwrap();
    assert_eq!(report["settings_schema_version"], 1);

    std::fs::write(&path, "settings_schema_version = 2").unwrap();
    let unsupported = check_config(&path);
    assert!(!unsupported.status.success());
    assert!(String::from_utf8_lossy(&unsupported.stderr).contains("settings_schema_version"));

    std::fs::write(&path, "[mcp]\nauth_token = \"private-fixture-secret").unwrap();
    let invalid = check_config(&path);
    assert!(!invalid.status.success());
    let error = String::from_utf8_lossy(&invalid.stderr);
    assert!(error.contains("invalid settings file"));
    assert!(!error.contains("private-fixture-secret"));
}
