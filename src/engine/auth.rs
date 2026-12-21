//! Optional API-key authentication for declarative engines.
//!
//! A provider can use an explicit `api_key`, an environment variable named by
//! `api_key_env`, or fall back to keyless mode with `keyless_headers`.

use crate::engine::EngineRequest;
use crate::settings::EngineConfig;

pub struct ApiKeyAuth {
    key: Option<String>,
    header: Option<String>,
    prefix: String,
    keyless_headers: Vec<(String, String)>,
}

impl ApiKeyAuth {
    pub fn from_config(config: &EngineConfig) -> Result<Self, String> {
        let literal = config
            .api_key
            .as_deref()
            .or_else(|| config.opt_str("api_key"))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let env_name = config
            .opt_str("api_key_env")
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let header = config
            .opt_str("api_key_header")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if (literal.is_some() || env_name.is_some()) && header.is_none() {
            return Err(format!(
                "engine {:?} sets api_key/api_key_env but has no api_key_header",
                config.name
            ));
        }
        let key = literal.or_else(|| {
            env_name.and_then(|name| {
                std::env::var(name)
                    .ok()
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
            })
        });
        Ok(Self {
            key,
            header,
            prefix: config
                .opt_str("api_key_prefix")
                .unwrap_or_default()
                .to_string(),
            keyless_headers: string_pairs(config.extra.get("keyless_headers")),
        })
    }

    pub fn apply(&self, mut request: EngineRequest) -> EngineRequest {
        if let (Some(key), Some(header)) = (&self.key, &self.header) {
            request.set_header(header, &format!("{}{}", self.prefix, key));
        } else {
            for (name, value) in &self.keyless_headers {
                request.set_header(name, value);
            }
        }
        request
    }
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
    use crate::settings::EngineConfig;

    fn config() -> EngineConfig {
        EngineConfig::new("test", "json_engine", "test", &["general"])
    }

    #[test]
    fn adds_the_keyed_header() {
        let mut config = config();
        config.api_key = Some("secret".into());
        config.extra.insert(
            "api_key_header".into(),
            toml::Value::String("Authorization".into()),
        );
        config.extra.insert(
            "api_key_prefix".into(),
            toml::Value::String("Bearer ".into()),
        );
        let auth = ApiKeyAuth::from_config(&config).unwrap();
        let request = auth.apply(EngineRequest::get("https://example.test/"));
        assert_eq!(
            request
                .headers
                .get("authorization")
                .and_then(|value| value.to_str().ok()),
            Some("Bearer secret")
        );
    }

    #[test]
    fn uses_keyless_headers_without_a_key() {
        let mut config = config();
        config.extra.insert(
            "keyless_headers".into(),
            toml::Value::Table(toml::Table::from_iter([(
                "x-tavily-access-mode".into(),
                toml::Value::String("keyless".into()),
            )])),
        );
        let auth = ApiKeyAuth::from_config(&config).unwrap();
        let request = auth.apply(EngineRequest::get("https://example.test/"));
        assert_eq!(
            request
                .headers
                .get("x-tavily-access-mode")
                .and_then(|value| value.to_str().ok()),
            Some("keyless")
        );
    }

    #[test]
    fn requires_a_header_when_a_key_source_is_configured() {
        let mut config = config();
        config.extra.insert(
            "api_key_env".into(),
            toml::Value::String("MISSING_KEY".into()),
        );
        assert!(ApiKeyAuth::from_config(&config).is_err());
    }
}
