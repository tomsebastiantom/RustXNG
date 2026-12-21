//! Deterministic offline probes for `bench/harness/run.py` (ROADMAP 8.2).
//!
//!   cargo run --example bench_harness_probe -- quality PROBE.json
//!   cargo run --example bench_harness_probe -- extract PROBE.json
//!   cargo run --example bench_harness_probe -- citation PROBE.json
//!   cargo run --example bench_harness_probe -- conflicts PROBE.json
//!   cargo run --example bench_harness_probe -- tokens PROBE.json
//!
//! `quality` ranks a fixed query set against a local index without any
//! network; `extract` runs the release content extractor over HTML strings;
//! `citation` and `conflicts` drive the evidence module over probe JSON read
//! from the named file. Every run is deterministic for a fixed index and
//! probe file.
use std::net::SocketAddr;
use std::path::Path;
use std::time::Instant;

use axum::body::{Body, to_bytes};
use axum::http::Request;
use rustxng::aggregator::Searcher;
use rustxng::budget::PayloadTokenizer;
use rustxng::content;
use rustxng::engine::EngineItem;
use rustxng::evidence::{
    SourceDocument, SourceTimestamps, compare_and_detect_conflicts, evaluate_independence,
    extract_paragraphs, verify_quote,
};
use rustxng::fetch::PageReader;
use rustxng::localindex::LocalIndex;
use rustxng::results::{ResultContainer, SearchResult, query_terms};
use rustxng::settings::{LimiterSettings, Settings};
use rustxng::web::{AppState, router};
use serde::Deserialize;
use tower::ServiceExt;

fn read_json(path: &str) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn run_quality(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let data = read_json(path)?;
    let index_path = data["index"]
        .as_str()
        .ok_or("expected an index path")?
        .to_string();
    let limit = data["limit"].as_u64().unwrap_or(10) as usize;
    let settings = Settings::defaults();
    let index = LocalIndex::open(Path::new(&index_path))?;
    let mut rows = Vec::new();
    for row in data["queries"]
        .as_array()
        .ok_or("expected a queries array")?
    {
        let query = row["query"].as_str().ok_or("expected a query string")?;
        let started = Instant::now();
        let items = index
            .search(query, 30)?
            .into_iter()
            .map(|hit| {
                EngineItem::Result(SearchResult::new(hit.url, hit.title).with_content(hit.snippet))
            })
            .collect();
        let mut results = ResultContainer::new();
        results.extend("local_index", 1.0, items);
        results.close(
            |_| 1.0,
            &query_terms(query),
            settings.search.relevance_weight,
            query,
            settings.search.authority_weight,
        );
        rows.push(serde_json::json!({
            "id": row["id"],
            "query": query,
            "millis": started.elapsed().as_secs_f64() * 1000.0,
            "urls": results
                .ordered()
                .iter()
                .map(|r| r.url.clone())
                .take(limit)
                .collect::<Vec<_>>(),
        }));
    }
    println!("{}", serde_json::json!({"index": index_path, "rows": rows}));
    Ok(())
}

fn status_name(status: &rustxng::evidence::VerificationStatus) -> &'static str {
    use rustxng::evidence::VerificationStatus::*;
    match status {
        ExactMatch => "ExactMatch",
        NormalizedMatch => "NormalizedMatch",
        PartialMatch => "PartialMatch",
        Mismatch => "Mismatch",
    }
}

/// Runs the release extractor over raw HTML (probe input carries the page
/// bytes; the loopback fetch stays with the Python harness).
fn run_extract(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let data = read_json(path)?;
    let mut pages = Vec::new();
    for case in data["cases"].as_array().ok_or("expected a cases array")? {
        let html = case["html"].as_str().ok_or("expected html")?;
        let document = scraper::Html::parse_document(html);
        let markdown = content::main_markdown(&document, None, usize::MAX);
        pages.push(serde_json::json!({
            "id": case["id"],
            "markdown": markdown,
        }));
    }
    println!("{}", serde_json::json!({"cases": pages}));
    Ok(())
}

fn run_citation(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let data = read_json(path)?;
    let mut results = Vec::new();
    for case in data["cases"].as_array().ok_or("expected a cases array")? {
        let quote = case["quote"].as_str().ok_or("expected a quote string")?;
        let source = match case.get("html").and_then(|html| html.as_str()) {
            Some(html) => {
                let document = scraper::Html::parse_document(html);
                content::main_markdown(&document, None, usize::MAX)
            }
            None => case["source_text"]
                .as_str()
                .ok_or("expected source_text or html")?
                .to_string(),
        };
        let verified = verify_quote(quote, &source);
        results.push(serde_json::json!({
            "id": case["id"],
            "status": status_name(&verified.status),
            "similarity": verified.similarity,
        }));
    }
    println!("{}", serde_json::json!({"cases": results}));
    Ok(())
}

fn run_conflicts(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let data = read_json(path)?;
    let mut results = Vec::new();
    for case in data["cases"].as_array().ok_or("expected a cases array")? {
        let mut docs: Vec<SourceDocument> = Vec::new();
        for source in case["sources"].as_array().ok_or("expected sources")? {
            docs.push(SourceDocument {
                id: source["id"].as_str().unwrap_or_default().to_string(),
                url: source["url"].as_str().unwrap_or_default().to_string(),
                canonical_url: None,
                title: source["title"].as_str().unwrap_or_default().to_string(),
                text: source["text"].as_str().unwrap_or_default().to_string(),
                timestamps: SourceTimestamps {
                    published_at: None,
                    modified_at: None,
                    fetched_at: String::new(),
                },
                merged_sources: Vec::new(),
            });
        }
        let mut paragraphs = Vec::new();
        for doc in &docs {
            paragraphs.extend(extract_paragraphs(doc));
        }
        let independence = evaluate_independence(&docs);
        let (_, conflicts) = compare_and_detect_conflicts(&docs, &paragraphs, &independence);
        let pairs: Vec<Vec<String>> = conflicts
            .iter()
            .map(|conflict| {
                vec![
                    conflict.claim_a.source_id.clone(),
                    conflict.claim_b.source_id.clone(),
                ]
            })
            .collect();
        results.push(serde_json::json!({"id": case["id"], "conflict_pairs": pairs}));
    }
    println!("{}", serde_json::json!({"cases": results}));
    Ok(())
}

#[derive(Deserialize)]
struct TokenProbe {
    search_payloads: Vec<String>,
    scrape: Option<ScrapeFixtures>,
}

#[derive(Deserialize)]
struct ScrapeFixtures {
    replay: SocketAddr,
    files: Vec<String>,
}

async fn scrape_tokens(fixtures: ScrapeFixtures) -> Result<Vec<usize>, Box<dyn std::error::Error>> {
    if !fixtures.replay.ip().is_loopback() {
        return Err("scrape fixtures require a loopback replay server".into());
    }

    let mut settings = Settings::defaults();
    settings.engines.clear();
    settings.search.local_index_path.clear();
    settings.search.wikipedia_index_path.clear();
    settings.server.limiter = LimiterSettings::Enabled(false);
    let mut searcher = Searcher::new(settings)?;
    let host = "bench-fixtures.invalid";
    searcher.page_reader = PageReader::new(
        &searcher.settings.outgoing,
        &[(host.to_owned(), fixtures.replay)],
    )?;
    let app = router(AppState::new(searcher));
    let base = url::Url::parse(&format!("http://{host}:{}/pages/", fixtures.replay.port()))?;
    let mut counts = Vec::with_capacity(fixtures.files.len());
    for file in fixtures.files {
        let mut url = base.clone();
        url.path_segments_mut()
            .map_err(|_| "invalid replay URL")?
            .pop_if_empty()
            .push(&file);
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("url", url.as_str())
            .finish();
        let request = Request::builder()
            .uri(format!("/scrape?{query}"))
            .body(Body::empty())?;
        let response = app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await?;
        let body = std::str::from_utf8(&bytes)?;
        if !status.is_success() {
            return Err(format!("/scrape fixture {file} returned {status}: {body}").into());
        }
        counts.push(PayloadTokenizer::Cl100kBase.count(body));
    }
    Ok(counts)
}

fn run_tokens(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let probe: TokenProbe = serde_json::from_reader(std::fs::File::open(path)?)?;
    let tokenizer = PayloadTokenizer::Cl100kBase;
    let search_counts: Vec<_> = probe
        .search_payloads
        .iter()
        .map(|payload| tokenizer.count(payload))
        .collect();
    let scrape_counts = if let Some(fixtures) = probe.scrape {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(scrape_tokens(fixtures))
            .map_err(|error| error.to_string())
    } else {
        Ok(Vec::new())
    };
    let (scrape_counts, scrape_error) = match scrape_counts {
        Ok(counts) => (counts, None),
        Err(error) => (Vec::new(), Some(error)),
    };
    println!(
        "{}",
        serde_json::json!({
            "search": search_counts,
            "scrape": scrape_counts,
            "scrape_error": scrape_error
        })
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        return Err(
            "usage: bench_harness_probe <quality|extract|citation|conflicts|tokens> PROBE.json"
                .into(),
        );
    }
    match args[1].as_str() {
        "quality" => run_quality(&args[2]),
        "extract" => run_extract(&args[2]),
        "citation" => run_citation(&args[2]),
        "conflicts" => run_conflicts(&args[2]),
        "tokens" => run_tokens(&args[2]),
        other => Err(format!("unknown probe: {other}").into()),
    }
}
