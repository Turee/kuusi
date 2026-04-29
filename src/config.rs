use std::{
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

use serde_json::{Map, Value};
use url::Url;

use crate::{KuusiError, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub provider: ProviderConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderConfig {
    pub base_url: Url,
    pub api_key: String,
    pub model: String,
    pub parallelism: NonZeroUsize,
    pub max_tokens: NonZeroUsize,
    pub reasoning_effort: String,
}

pub fn default_config_path() -> PathBuf {
    let home = std::env::var_os("HOME").unwrap_or_default();
    PathBuf::from(home).join(".config/kuusi/config.json")
}

pub fn load_config_from_path(path: &Path) -> Result<Config> {
    let contents = fs::read_to_string(path).map_err(|source| match source.kind() {
        std::io::ErrorKind::NotFound => KuusiError::ConfigNotFound {
            path: path.to_path_buf(),
        },
        _ => KuusiError::ConfigRead {
            path: path.to_path_buf(),
            source,
        },
    })?;

    let raw: Value =
        serde_json::from_str(&contents).map_err(|source| KuusiError::ConfigInvalidJson {
            path: path.to_path_buf(),
            line: source.line(),
            column: source.column(),
            source,
        })?;

    validate_config(path, &raw)
}

fn validate_config(path: &Path, raw: &Value) -> Result<Config> {
    let root = raw
        .as_object()
        .ok_or_else(|| validation_error(path, "root", "must be an object"))?;
    let provider = root
        .get("provider")
        .ok_or_else(|| validation_error(path, "provider", "object is required"))?
        .as_object()
        .ok_or_else(|| validation_error(path, "provider", "must be an object"))?;

    let base_url = required_trimmed(provider, path, "provider.base_url", "base_url")?;
    let base_url = Url::parse(&base_url).map_err(|_| {
        validation_error(
            path,
            "provider.base_url",
            "must be a valid http:// or https:// URL",
        )
    })?;
    match base_url.scheme() {
        "http" | "https" => {}
        _ => {
            return Err(validation_error(
                path,
                "provider.base_url",
                "must use the http:// or https:// scheme",
            ));
        }
    }

    let api_key = required_trimmed(provider, path, "provider.api_key", "api_key")?;
    let model = required_trimmed(provider, path, "provider.model", "model")?;
    let parallelism = parallelism(provider, path)?;
    let max_tokens = max_tokens(provider, path)?;
    let reasoning_effort = reasoning_effort(provider, path)?;

    Ok(Config {
        provider: ProviderConfig {
            base_url,
            api_key,
            model,
            parallelism,
            max_tokens,
            reasoning_effort,
        },
    })
}

fn required_trimmed(
    provider: &Map<String, Value>,
    path: &Path,
    field: &'static str,
    key: &'static str,
) -> Result<String> {
    let value = provider
        .get(key)
        .ok_or_else(|| validation_error(path, field, "field is required"))?;
    let value = value
        .as_str()
        .ok_or_else(|| validation_error(path, field, "must be a string"))?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(validation_error(path, field, "must not be empty"));
    }

    Ok(trimmed.to_owned())
}

fn parallelism(provider: &Map<String, Value>, path: &Path) -> Result<NonZeroUsize> {
    let Some(value) = provider.get("parallelism") else {
        return Ok(NonZeroUsize::new(4).expect("default parallelism is non-zero"));
    };

    let Some(value) = value.as_u64() else {
        return Err(validation_error(
            path,
            "provider.parallelism",
            "must be a positive integer",
        ));
    };
    if value == 0 {
        return Err(validation_error(
            path,
            "provider.parallelism",
            "must be greater than zero",
        ));
    }
    let value = usize::try_from(value).map_err(|_| {
        validation_error(
            path,
            "provider.parallelism",
            "must fit in the current platform usize",
        )
    })?;

    Ok(NonZeroUsize::new(value).expect("value was checked to be non-zero"))
}

fn max_tokens(provider: &Map<String, Value>, path: &Path) -> Result<NonZeroUsize> {
    let (Some(value), field) = provider
        .get("max_tokens")
        .map(|value| (Some(value), "provider.max_tokens"))
        .unwrap_or_else(|| {
            provider
                .get("maxTokens")
                .map(|value| (Some(value), "provider.maxTokens"))
                .unwrap_or((None, "provider.max_tokens"))
        })
    else {
        return Ok(NonZeroUsize::new(120_000).expect("default max_tokens is non-zero"));
    };

    let Some(value) = value.as_u64() else {
        return Err(validation_error(path, field, "must be a positive integer"));
    };
    if value == 0 {
        return Err(validation_error(path, field, "must be greater than zero"));
    }
    let value = usize::try_from(value)
        .map_err(|_| validation_error(path, field, "must fit in the current platform usize"))?;

    Ok(NonZeroUsize::new(value).expect("value was checked to be non-zero"))
}

fn reasoning_effort(provider: &Map<String, Value>, path: &Path) -> Result<String> {
    let (Some(value), field) = provider
        .get("reasoning_effort")
        .map(|value| (Some(value), "provider.reasoning_effort"))
        .unwrap_or_else(|| {
            provider
                .get("reasoningEffort")
                .map(|value| (Some(value), "provider.reasoningEffort"))
                .unwrap_or((None, "provider.reasoning_effort"))
        })
    else {
        return Ok("medium".to_owned());
    };

    let Some(value) = value.as_str() else {
        return Err(validation_error(path, field, "must be a string"));
    };
    let trimmed = value.trim();
    match trimmed {
        "low" | "medium" | "high" => Ok(trimmed.to_owned()),
        _ => Err(validation_error(
            path,
            field,
            "must be one of low, medium, or high",
        )),
    }
}

fn validation_error(path: &Path, field: &'static str, reason: &'static str) -> KuusiError {
    KuusiError::ConfigValidation {
        path: path.to_path_buf(),
        field,
        reason,
    }
}
