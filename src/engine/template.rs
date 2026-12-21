//! Small JSON template renderer for declarative engine request bodies.
//!
//! Strings in a JSON value may contain `{name}` placeholders. Substitution
//! happens in one pass, so a query that itself contains `{language}` is not
//! expanded a second time. The result stays a JSON tree, which lets the caller
//! serialize it without hand-built escaping.

use serde_json::Value;

pub fn render_json_template(value: &Value, variables: &[(&str, String)]) -> Value {
    match value {
        Value::String(text) => Value::String(render_placeholders(text, variables)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| render_json_template(item, variables))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), render_json_template(value, variables)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn render_placeholders(template: &str, variables: &[(&str, String)]) -> String {
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        output.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            output.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let name = &after[..close];
        if let Some((_, value)) = variables.iter().find(|(key, _)| *key == name) {
            output.push_str(value);
        } else {
            output.push_str(&rest[open..open + name.len() + 2]);
        }
        rest = &after[close + 1..];
    }
    output.push_str(rest);
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn substitutes_nested_strings_without_reprocessing_values() {
        let template = json!({
            "query": "{query}",
            "options": {"locale": "{language}"},
            "items": ["{query}", 7]
        });
        let rendered = render_json_template(
            &template,
            &[
                ("query", "rust {language}".to_string()),
                ("language", "en".to_string()),
            ],
        );
        assert_eq!(
            rendered,
            json!({
                "query": "rust {language}",
                "options": {"locale": "en"},
                "items": ["rust {language}", 7]
            })
        );
    }

    #[test]
    fn leaves_unknown_placeholders_intact() {
        let rendered = render_json_template(
            &json!("{known} {unknown}"),
            &[("known", "value".to_string())],
        );
        assert_eq!(rendered, json!("value {unknown}"));
    }
}
