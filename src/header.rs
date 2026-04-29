use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{
    config::ProviderConfig,
    discovery::{SourceFile, SourceFileType},
};

const FRONT_MATTER_DELIMITER: &str = "---";
const KUUSI_VERSION: &str = env!("CARGO_PKG_VERSION");
const FILE_HEADER_KIND: &str = "file";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileHeaderMetadata {
    pub kuusi_version: String,
    pub kind: String,
    pub source_path: String,
    pub source_type: String,
    pub source_hash: String,
    pub prompt_hash: String,
    pub provider_identity_hash: String,
    pub model: String,
    pub generated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFileHeader {
    pub metadata: FileHeaderMetadata,
    pub body: String,
}

pub fn leaf_header_path(source_path: impl AsRef<Path>) -> PathBuf {
    let source_path = source_path.as_ref();
    let mut header_path = source_path.to_path_buf();
    let Some(file_name) = source_path.file_name() else {
        return header_path;
    };

    let mut header_file_name = file_name.to_os_string();
    header_file_name.push(".h.md");
    header_path.set_file_name(header_file_name);
    header_path
}

pub fn prompt_hash(prompt: &str) -> String {
    blake3::hash(prompt.as_bytes()).to_string()
}

pub fn provider_identity_hash(provider: &ProviderConfig) -> String {
    blake3::hash(provider.base_url.as_str().as_bytes()).to_string()
}

pub fn current_file_header_metadata(
    source: &SourceFile,
    provider: &ProviderConfig,
    prompt: &str,
) -> FileHeaderMetadata {
    FileHeaderMetadata {
        kuusi_version: KUUSI_VERSION.to_owned(),
        kind: FILE_HEADER_KIND.to_owned(),
        source_path: source.relative_path.display().to_string(),
        source_type: source_type_name(source.file_type).to_owned(),
        source_hash: source.blake3.clone(),
        prompt_hash: prompt_hash(prompt),
        provider_identity_hash: provider_identity_hash(provider),
        model: provider.model.clone(),
        generated_at: unix_timestamp_string(),
    }
}

pub fn render_file_header(metadata: &FileHeaderMetadata, provider_markdown_body: &str) -> String {
    let yaml =
        serde_yaml::to_string(metadata).expect("file header metadata should serialize to YAML");
    format!("{FRONT_MATTER_DELIMITER}\n{yaml}{FRONT_MATTER_DELIMITER}\n{provider_markdown_body}")
}

pub fn parse_file_header(markdown: &str) -> Option<ParsedFileHeader> {
    let rest = markdown.strip_prefix("---\n")?;
    let front_matter_end = rest.find("\n---\n")?;
    let front_matter = &rest[..front_matter_end];
    let body = &rest[front_matter_end + "\n---\n".len()..];
    let metadata = serde_yaml::from_str::<FileHeaderMetadata>(front_matter).ok()?;

    Some(ParsedFileHeader {
        metadata,
        body: body.to_owned(),
    })
}

pub fn is_current_file_header(
    markdown: &str,
    source: &SourceFile,
    provider: &ProviderConfig,
    prompt: &str,
) -> bool {
    let Some(parsed) = parse_file_header(markdown) else {
        return false;
    };
    is_current_file_header_metadata(&parsed.metadata, source, provider, prompt)
}

pub fn is_current_file_header_metadata(
    metadata: &FileHeaderMetadata,
    source: &SourceFile,
    provider: &ProviderConfig,
    prompt: &str,
) -> bool {
    metadata.kuusi_version == KUUSI_VERSION
        && metadata.kind == FILE_HEADER_KIND
        && metadata.source_path == source.relative_path.display().to_string()
        && metadata.source_type == source_type_name(source.file_type)
        && metadata.source_hash == source.blake3
        && metadata.prompt_hash == prompt_hash(prompt)
        && metadata.provider_identity_hash == provider_identity_hash(provider)
        && metadata.model == provider.model
        && !metadata.generated_at.trim().is_empty()
}

fn source_type_name(source_type: SourceFileType) -> &'static str {
    match source_type {
        SourceFileType::Source => "source",
        SourceFileType::Text => "text",
    }
}

fn unix_timestamp_string() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string()
}
