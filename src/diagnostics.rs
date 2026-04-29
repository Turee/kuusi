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
}

pub type Result<T> = std::result::Result<T, KuusiError>;
