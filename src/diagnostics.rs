use std::path::PathBuf;

use thiserror::Error;

pub const REDACTED_SECRET: &str = "[REDACTED]";

pub struct Redactor {
    secrets: Vec<String>,
}

impl Redactor {
    pub fn new<I, S>(secrets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut secrets = secrets
            .into_iter()
            .filter_map(|secret| {
                let secret = secret.as_ref();
                if secret.is_empty() {
                    None
                } else {
                    Some(secret.to_owned())
                }
            })
            .collect::<Vec<_>>();
        secrets.sort_by(|left, right| right.len().cmp(&left.len()).then_with(|| left.cmp(right)));
        secrets.dedup();

        Self { secrets }
    }

    pub fn redact(&self, message: &str) -> String {
        self.secrets
            .iter()
            .fold(message.to_owned(), |redacted, secret| {
                redacted.replace(secret, REDACTED_SECRET)
            })
    }
}

pub fn redact_message<I, S>(message: &str, secrets: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    Redactor::new(secrets).redact(message)
}

#[derive(Debug, Error)]
pub enum KuusiError {
    #[error("failed to resolve current directory after configuration loaded: {source}")]
    ProjectRootUnavailable {
        #[source]
        source: std::io::Error,
    },
    #[error("configuration file not found at {path}")]
    ConfigNotFound { path: PathBuf },
    #[error("failed to read configuration file at {path}: {source}")]
    ConfigRead {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("configuration file at {path} is not valid JSON at line {line}, column {column}")]
    ConfigInvalidJson {
        path: PathBuf,
        line: usize,
        column: usize,
        #[source]
        source: serde_json::Error,
    },
    #[error("configuration file at {path} has invalid field `{field}`: {reason}")]
    ConfigValidation {
        path: PathBuf,
        field: &'static str,
        reason: &'static str,
    },
    #[error("failed to {operation} at {path}: {source}")]
    DiscoveryIo {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to {operation} at {path}: {source}")]
    DiscoveryWalk {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: ignore::Error,
    },
    #[error("failed to {operation}: {source}")]
    RuntimeInitialization {
        operation: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to {operation} at {path}: {source}")]
    SourceRead {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to {operation} at {path}: {source}")]
    GeneratedHeaderRead {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to {operation} at {path}: {source}")]
    GeneratedHeaderWrite {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("provider transport failure during {operation} at {endpoint}: {message}")]
    ProviderTransport {
        operation: &'static str,
        endpoint: String,
        message: String,
    },
    #[error(
        "provider returned non-success status {status} during {operation} at {endpoint}: {body}"
    )]
    ProviderStatus {
        operation: &'static str,
        endpoint: String,
        status: u16,
        body: String,
    },
    #[error("provider returned invalid response during {operation} at {endpoint}: {reason}; body: {body}")]
    ProviderInvalidResponse {
        operation: &'static str,
        endpoint: String,
        reason: String,
        body: String,
    },
    #[error("provider response was missing assistant content during {operation} at {endpoint}: {reason}")]
    ProviderMissingContent {
        operation: &'static str,
        endpoint: String,
        reason: &'static str,
    },
}

pub fn redacted_provider_snippet(message: &str, secrets: &[&str]) -> String {
    const MAX_SNIPPET_CHARS: usize = 512;

    let redacted = redact_message(message, secrets.iter().copied());
    let mut snippet = redacted.chars().take(MAX_SNIPPET_CHARS).collect::<String>();
    if redacted.chars().count() > MAX_SNIPPET_CHARS {
        snippet.push_str("…");
    }

    snippet
}

pub type Result<T> = std::result::Result<T, KuusiError>;
