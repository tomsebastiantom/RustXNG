//! Declarative MCP-over-HTTP engines.
//!
//! This engine handles the simple stateless `tools/call` shape used by Exa and
//! Parallel. The provider-specific difference is the text encoding inside the
//! MCP content block, selected with `result_format`.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::engine::auth::ApiKeyAuth;
use crate::engine::mcp::{call_result, content_text, text_blocks, tool_call_request};
use crate::engine::template::render_json_template;
use crate::engine::util::*;
use crate::engine::{
    Engine, EngineDefaults, EngineError, EngineItem, EngineMeta, EngineRequest, EngineResponse,
};
use crate::query::Query;
use crate::settings::EngineConfig;

const DEFAULTS: EngineDefaults = EngineDefaults {
    categories: &["general", "web"],
    shortcut: "",
    paging: false,
    time_range_support: false,
    safesearch: false,
    language_support: false,
    weight: 1.0,
    timeout: 20.0,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultFormat {
    /// Exa MCP text blocks: `Title:`, `URL:`, `Published:`, `Highlights:`.
    ExaText,
    /// Parallel MCP: one text block containing JSON with a `results` array.
    ParallelJson,
}

/// A declaratively configured MCP tool-call engine.
pub struct McpHttp {
    meta: EngineMeta,
    endpoint: String,
    tool: String,
    arguments: Value,
    result_format: ResultFormat,
    headers: Vec<(String, String)>,
    cookies: Vec<(String, String)>,
    auth: ApiKeyAuth,
    session_id: String,
}

impl McpHttp {
    pub fn from_config(config: &EngineConfig) -> Result<Arc<Self>, String> {
        let endpoint = config
            .search_url
            .clone()
            .or_else(|| config.opt_str("search_url").map(str::to_string))
            .or_else(|| config.base_url.clone())
            .ok_or_else(|| format!("mcp_http {:?} needs search_url", config.name))?;
        let tool = config
            .opt_str("tool")
            .or_else(|| config.opt_str("tool_name"))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .ok_or_else(|| format!("mcp_http {:?} needs tool", config.name))?;
        let arguments = match config.extra.get("arguments") {
            Some(value) => {
                let json = serde_json::to_value(value).map_err(|error| {
                    format!(
                        "mcp_http {:?} arguments is not valid JSON data: {error}",
                        config.name
                    )
                })?;
                if !json.is_object() {
                    return Err(format!(
                        "mcp_http {:?} arguments must be a table",
                        config.name
                    ));
                }
                json
            }
            None => json!({}),
        };
        let result_format = match config
            .opt_str("result_format")
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "exa_text" => ResultFormat::ExaText,
            "parallel_json" => ResultFormat::ParallelJson,
            "" => {
                return Err(format!(
                    "mcp_http {:?} needs result_format (exa_text or parallel_json)",
                    config.name
                ));
            }
            other => {
                return Err(format!(
                    "mcp_http {:?} has unknown result_format {other:?}",
                    config.name
                ));
            }
        };
        let session_id = config
            .opt_str("session_id")
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(random_session_id);
        Ok(Arc::new(Self {
            meta: EngineMeta::from_config(config, DEFAULTS),
            endpoint,
            tool,
            arguments,
            result_format,
            headers: string_pairs(config.extra.get("headers")),
            cookies: string_pairs(config.extra.get("cookies")),
            auth: ApiKeyAuth::from_config(config)?,
            session_id,
        }))
    }

    fn arguments(&self, query: &Query) -> Value {
        render_json_template(
            &self.arguments,
            &[
                ("query", query.query_text()),
                ("session_id", self.session_id.clone()),
            ],
        )
    }
}

impl Engine for McpHttp {
    fn meta(&self) -> &EngineMeta {
        &self.meta
    }

    fn build_request(&self, query: &Query, _pageno: u32) -> Result<EngineRequest, EngineError> {
        let mut request = tool_call_request(&self.endpoint, &self.tool, self.arguments(query));
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        for (name, value) in &self.cookies {
            request = request.cookie(name, value);
        }
        request = self.auth.apply(request);
        Ok(request)
    }

    fn parse(
        &self,
        response: &EngineResponse,
        _query: &Query,
    ) -> Result<Vec<EngineItem>, EngineError> {
        let result = call_result(response)?;
        match self.result_format {
            ResultFormat::ExaText => parse_exa_text(&result),
            ResultFormat::ParallelJson => parse_parallel_json(&result),
        }
    }
}

fn parse_exa_text(result: &Value) -> Result<Vec<EngineItem>, EngineError> {
    let text = content_text(result);
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    for line in text.lines() {
        if line.starts_with("Title:") {
            blocks.push(vec![line]);
        } else if let Some(block) = blocks.last_mut() {
            block.push(line);
        }
    }
    let mut results = Vec::new();
    for block in blocks {
        let mut title = "";
        let mut url = "";
        let mut published = "";
        let mut highlights = Vec::new();
        let mut in_highlights = false;
        for line in block {
            if let Some(value) = line.strip_prefix("Title:") {
                title = value.trim();
                in_highlights = false;
            } else if let Some(value) = line.strip_prefix("URL:") {
                url = value.trim();
                in_highlights = false;
            } else if let Some(value) = line.strip_prefix("Published:") {
                published = value.trim();
                in_highlights = false;
            } else if line.trim() == "Highlights:" {
                in_highlights = true;
            } else if in_highlights {
                let value = line.trim();
                if !value.is_empty() && !value.starts_with("...") {
                    highlights.push(value);
                }
            }
        }
        if title.is_empty() || !is_http_url(url) {
            continue;
        }
        let snippet = highlights.into_iter().take(3).collect::<Vec<_>>().join(" ");
        let mut builder = ResultBuilder::new(url, title);
        if !snippet.is_empty() {
            builder = builder.content(snippet);
        }
        if is_date(published) {
            builder = builder.published_date(published);
        }
        results.push(builder.build());
    }
    Ok(results)
}

fn parse_parallel_json(result: &Value) -> Result<Vec<EngineItem>, EngineError> {
    let payload = text_blocks(result).into_iter().find_map(|block| {
        serde_json::from_str::<Value>(block)
            .ok()
            .filter(|value| value.get("results").is_some())
    });
    let Some(payload) = payload else {
        return Ok(Vec::new());
    };
    let Some(items) = payload.get("results").and_then(Value::as_array) else {
        return Err(EngineError::Parse(
            "Parallel MCP result has no results array".into(),
        ));
    };
    let mut results = Vec::new();
    for item in items {
        let url = json_str(item, "url");
        let title = json_str(item, "title");
        if title.is_empty() || !is_http_url(&url) {
            continue;
        }
        let excerpt = item
            .get("excerpts")
            .and_then(Value::as_array)
            .and_then(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .find(|value| !value.trim().is_empty())
            })
            .unwrap_or_default();
        let mut builder = ResultBuilder::new(url, title);
        if !excerpt.is_empty() {
            builder = builder.content(excerpt);
        }
        let published = json_str(item, "publish_date");
        if is_date(&published) {
            builder = builder.published_date(published);
        }
        results.push(builder.build());
    }
    Ok(results)
}

fn is_http_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn is_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 10
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
}

fn random_session_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        return format!("{:016x}", std::process::id());
    }
    let mut value = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        value.push_str(&format!("{byte:02x}"));
    }
    value
}

fn string_pairs(value: Option<&toml::Value>) -> Vec<(String, String)> {
    match value {
        Some(toml::Value::Table(table)) => table
            .iter()
            .filter_map(|(key, value)| value.as_str().map(|value| (key.clone(), value.to_string())))
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::EngineRegistry;

    fn config(name: &str, format: &str) -> EngineConfig {
        let mut config = EngineConfig::new(name, "mcp_http", name, &["general"]);
        config.search_url = Some("https://example.test/mcp".into());
        config
            .extra
            .insert("tool".into(), toml::Value::String("web_search".into()));
        let mut arguments = toml::Table::new();
        arguments.insert("query".into(), toml::Value::String("{query}".into()));
        arguments.insert(
            "session_id".into(),
            toml::Value::String("{session_id}".into()),
        );
        config
            .extra
            .insert("arguments".into(), toml::Value::Table(arguments));
        config
            .extra
            .insert("result_format".into(), toml::Value::String(format.into()));
        config
    }

    fn envelope(result: Value) -> EngineResponse {
        let body = json!({"jsonrpc": "2.0", "id": 1, "result": result});
        EngineResponse::new(
            200,
            "https://example.test/mcp",
            serde_json::to_vec(&body).unwrap(),
        )
    }

    #[test]
    fn builds_a_statable_tool_call_with_rendered_arguments() {
        let engine = McpHttp::from_config(&config("exa", "exa_text")).unwrap();
        let mut query = Query::parse("rust release", &EngineRegistry::default(), &[]);
        query.user_query_parts = vec!["rust \"release\"".into()];
        let request = engine.build_request(&query, 1).unwrap();
        let body = request.json.expect("JSON body");
        assert_eq!(body["method"], "tools/call");
        assert_eq!(body["params"]["name"], "web_search");
        assert_eq!(body["params"]["arguments"]["query"], "rust \"release\"");
        let session = body["params"]["arguments"]["session_id"]
            .as_str()
            .expect("session id");
        assert_eq!(session.len(), 32);
    }

    #[test]
    fn parses_exa_text_blocks() {
        let result = json!({
            "content": [{
                "type": "text",
                "text": "Title: React v19\nURL: https://react.dev/blog/react-19\nPublished: 2024-12-05\nHighlights:\nFirst highlight\nSecond highlight\n...\n\nTitle: No date\nURL: https://example.test/no-date\nPublished: N/A\nHighlights:\nThird"
            }]
        });
        let engine = McpHttp::from_config(&config("exa", "exa_text")).unwrap();
        let items = engine
            .parse(
                &envelope(result),
                &Query::parse("react", &EngineRegistry::default(), &[]),
            )
            .unwrap();
        assert_eq!(items.len(), 2);
        match &items[0] {
            EngineItem::Result(result) => {
                assert_eq!(result.title, "React v19");
                assert_eq!(result.url, "https://react.dev/blog/react-19");
                assert_eq!(result.content, "First highlight Second highlight");
                assert_eq!(result.published_date.as_deref(), Some("2024-12-05"));
            }
            _ => panic!("expected a result"),
        }
        match &items[1] {
            EngineItem::Result(result) => assert!(result.published_date.is_none()),
            _ => panic!("expected a result"),
        }
    }

    #[test]
    fn parses_parallel_json_content() {
        let result = json!({
            "content": [{
                "type": "text",
                "text": "{\"results\":[{\"url\":\"https://example.test/a\",\"title\":\"A\",\"excerpts\":[\"first excerpt\",\"second\"],\"publish_date\":\"2026-12-01\"}]}"
            }]
        });
        let engine = McpHttp::from_config(&config("parallel", "parallel_json")).unwrap();
        let items = engine
            .parse(
                &envelope(result),
                &Query::parse("rust", &EngineRegistry::default(), &[]),
            )
            .unwrap();
        assert_eq!(items.len(), 1);
        match &items[0] {
            EngineItem::Result(result) => {
                assert_eq!(result.title, "A");
                assert_eq!(result.content, "first excerpt");
                assert_eq!(result.published_date.as_deref(), Some("2026-12-01"));
            }
            _ => panic!("expected a result"),
        }
    }

    #[test]
    fn rejects_missing_and_unknown_configuration() {
        let mut missing = config("missing", "exa_text");
        missing.extra.remove("tool");
        assert!(McpHttp::from_config(&missing).is_err());

        let mut unknown = config("unknown", "other");
        unknown
            .extra
            .insert("result_format".into(), toml::Value::String("nope".into()));
        assert!(McpHttp::from_config(&unknown).is_err());
    }
}
