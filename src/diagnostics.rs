use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum KuusiError {
    #[error("kuusi index startup is not implemented yet; configuration loading will be wired in a later task")]
    IndexStartupPending,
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
}

pub type Result<T> = std::result::Result<T, KuusiError>;
