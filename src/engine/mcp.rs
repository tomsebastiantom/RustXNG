//! MCP-over-HTTP helpers shared by declarative search engines.
//!
//! Exa and Parallel expose their keyless search tools as JSON-RPC
//! `tools/call` endpoints. The endpoints accept a stateless call and may answer
//! with either a plain JSON envelope or an SSE stream. These helpers build the
//! request, parse both response forms, and unwrap the provider's text blocks.

use serde_json::{Value, json};

use crate::engine::{EngineError, EngineRequest, EngineResponse};

/// Accept header for streamable HTTP MCP endpoints.
pub const ACCEPT: &str = "application/json, text/event-stream";

/// Build one stateless JSON-RPC `tools/call` request.
pub fn tool_call_request(endpoint: &str, tool: &str, arguments: Value) -> EngineRequest {
    EngineRequest::post(endpoint)
        .header("Content-Type", "application/json")
        .header("Accept", ACCEPT)
        .json_body(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": tool,
                "arguments": arguments
            }
        }))
}

/// Parse a successful HTTP response and return the JSON-RPC `result` object.
pub fn call_result(response: &EngineResponse) -> Result<Value, EngineError> {
    let envelope = parse_envelope(&response.text())?;
    if let Some(error) = envelope.get("error").filter(|value| !value.is_null()) {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown MCP error");
        let code = error.get("code").and_then(Value::as_i64);
        return Err(classify_message(match code {
            Some(code) => format!("MCP error {code}: {message}"),
            None => format!("MCP error: {message}"),
        }));
    }
    let result = envelope
        .get("result")
        .cloned()
        .ok_or_else(|| EngineError::Parse("MCP response has no result".into()))?;
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        let text = content_text(&result);
        return Err(classify_message(if text.is_empty() {
            "MCP tool returned an error".into()
        } else {
            format!("MCP tool error: {text}")
        }));
    }
    Ok(result)
}

/// A provider can report quota or access problems inside a successful HTTP
/// response. Map those tool messages onto the framework's engine outcomes so
/// the normal cooldown/circuit behavior applies.
fn classify_message(message: String) -> EngineError {
    let lower = message.to_lowercase();
    if lower.contains("rate limit")
        || lower.contains("too many requests")
        || lower.contains("quota")
        || lower.contains("usage limit")
    {
        return EngineError::TooManyRequests;
    }
    if lower.contains("captcha") {
        return EngineError::Captcha;
    }
    if lower.contains("access denied")
        || lower.contains("unauthorized")
        || lower.contains("forbidden")
        || lower.contains("invalid api key")
        || lower.contains("api key is required")
    {
        return EngineError::AccessDenied;
    }
    EngineError::Message(message)
}

/// Join every text content block in a `CallToolResult`.
pub fn content_text(result: &Value) -> String {
    text_blocks(result).join("\n")
}

/// Text content blocks, in response order.
pub fn text_blocks(result: &Value) -> Vec<&str> {
    result
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| {
                    (block.get("type").and_then(Value::as_str) == Some("text"))
                        .then(|| block.get("text").and_then(Value::as_str))
                        .flatten()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Parse a JSON-RPC envelope from a plain JSON response or an SSE response.
pub fn parse_envelope(text: &str) -> Result<Value, EngineError> {
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
            if is_envelope(&value) {
                return Ok(value);
            }
        }
    }
    for payload in sse_payloads(text) {
        if let Ok(value) = serde_json::from_str::<Value>(&payload) {
            if is_envelope(&value) {
                return Ok(value);
            }
        }
    }
    Err(EngineError::Parse(
        "MCP response is not a JSON-RPC result".into(),
    ))
}

fn is_envelope(value: &Value) -> bool {
    value.get("result").is_some() || value.get("error").is_some()
}

fn sse_payloads(text: &str) -> Vec<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut payloads: Vec<String> = normalized
        .split("\n\n")
        .filter_map(|event| {
            let data: Vec<&str> = event
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(|value| value.strip_prefix(' ').unwrap_or(value))
                .collect();
            (!data.is_empty()).then(|| data.join("\n"))
        })
        .collect();
    if payloads.is_empty() {
        for line in normalized.lines() {
            if let Some(rest) = line.strip_prefix("data:") {
                payloads.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
            }
        }
    }
    payloads
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tool_call_has_the_expected_json_rpc_shape() {
        let request = tool_call_request(
            "https://example.test/mcp",
            "web_search",
            json!({"query": "rust"}),
        );
        assert_eq!(request.url, "https://example.test/mcp");
        let body = request.json.expect("JSON body");
        assert_eq!(body["method"], "tools/call");
        assert_eq!(body["params"]["name"], "web_search");
        assert_eq!(body["params"]["arguments"]["query"], "rust");
    }

    #[test]
    fn parses_json_and_sse_envelopes() {
        let json_body =
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"hello"}]}}"#;
        let json_response = EngineResponse::new(
            200,
            "https://example.test/mcp",
            json_body.as_bytes().to_vec(),
        );
        let result = call_result(&json_response).expect("JSON envelope");
        assert_eq!(content_text(&result), "hello");

        let sse_body = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\n\
data: \"result\":{\"content\":[{\"type\":\"text\",\"text\":\"one\"},{\"type\":\"text\",\"text\":\"two\"}]}}\n\n";
        let sse_response = EngineResponse::new(
            200,
            "https://example.test/mcp",
            sse_body.as_bytes().to_vec(),
        );
        let result = call_result(&sse_response).expect("SSE envelope");
        assert_eq!(content_text(&result), "one\ntwo");
    }

    #[test]
    fn reports_json_rpc_and_tool_errors() {
        let envelope =
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"upstream refused"}}"#;
        let response = EngineResponse::new(
            200,
            "https://example.test/mcp",
            envelope.as_bytes().to_vec(),
        );
        let error = call_result(&response).expect_err("JSON-RPC error");
        assert!(
            matches!(error, EngineError::Message(message) if message.contains("upstream refused"))
        );

        let tool_error = r#"{"jsonrpc":"2.0","id":1,"result":{"isError":true,"content":[{"type":"text","text":"bad query"}]}}"#;
        let response = EngineResponse::new(
            200,
            "https://example.test/mcp",
            tool_error.as_bytes().to_vec(),
        );
        let error = call_result(&response).expect_err("tool error");
        assert!(matches!(error, EngineError::Message(message) if message.contains("bad query")));
    }

    #[test]
    fn classifies_rate_limit_tool_errors() {
        let tool_error = r#"{"jsonrpc":"2.0","id":1,"result":{"isError":true,"content":[{"type":"text","text":"You have hit the free rate limit"}]}}"#;
        let response = EngineResponse::new(
            200,
            "https://example.test/mcp",
            tool_error.as_bytes().to_vec(),
        );
        let error = call_result(&response).expect_err("rate limit");
        assert!(matches!(error, EngineError::TooManyRequests));
    }
}
