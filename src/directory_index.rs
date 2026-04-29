use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{config::ProviderConfig, discovery::SourceFile};

pub use crate::header::{prompt_hash, provider_identity_hash};

const FRONT_MATTER_DELIMITER: &str = "---";
const KUUSI_VERSION: &str = env!("CARGO_PKG_VERSION");
const DIRECTORY_INDEX_KIND: &str = "directory";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryIndexMetadata {
    pub kuusi_version: String,
    pub kind: String,
    pub directory_path: String,
    pub child_input_hash: String,
    pub prompt_hash: String,
    pub provider_identity_hash: String,
    pub model: String,
    pub generated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDirectoryIndex {
    pub metadata: DirectoryIndexMetadata,
    pub body: String,
}

pub fn directory_index_path(directory_path: impl AsRef<Path>) -> PathBuf {
    let directory_path = stable_directory_path(directory_path.as_ref());
    if directory_path == Path::new(".") {
        return PathBuf::from("index.h.md");
    }

    directory_path.join("index.h.md")
}

pub fn current_directory_index_metadata(
    directory_path: impl AsRef<Path>,
    provider: &ProviderConfig,
    prompt: &str,
    child_input_hash: String,
) -> DirectoryIndexMetadata {
    DirectoryIndexMetadata {
        kuusi_version: KUUSI_VERSION.to_owned(),
        kind: DIRECTORY_INDEX_KIND.to_owned(),
        directory_path: stable_directory_path(directory_path.as_ref())
            .display()
            .to_string(),
        child_input_hash,
        prompt_hash: prompt_hash(prompt),
        provider_identity_hash: provider_identity_hash(provider),
        model: provider.model.clone(),
        generated_at: unix_timestamp_string(),
    }
}

pub fn render_directory_index(
    metadata: &DirectoryIndexMetadata,
    provider_markdown_body: &str,
) -> String {
    let yaml =
        serde_yaml::to_string(metadata).expect("directory index metadata should serialize to YAML");
    format!("{FRONT_MATTER_DELIMITER}\n{yaml}{FRONT_MATTER_DELIMITER}\n{provider_markdown_body}")
}

pub fn parse_directory_index(markdown: &str) -> Option<ParsedDirectoryIndex> {
    let rest = markdown.strip_prefix("---\n")?;
    let front_matter_end = rest.find("\n---\n")?;
    let front_matter = &rest[..front_matter_end];
    let body = &rest[front_matter_end + "\n---\n".len()..];
    let metadata = serde_yaml::from_str::<DirectoryIndexMetadata>(front_matter).ok()?;

    Some(ParsedDirectoryIndex {
        metadata,
        body: body.to_owned(),
    })
}

pub fn is_current_directory_index(
    markdown: &str,
    directory_path: impl AsRef<Path>,
    provider: &ProviderConfig,
    prompt: &str,
    child_input_hash: &str,
) -> bool {
    let Some(parsed) = parse_directory_index(markdown) else {
        return false;
    };
    is_current_directory_index_metadata(
        &parsed.metadata,
        directory_path,
        provider,
        prompt,
        child_input_hash,
    )
}

pub fn is_current_directory_index_metadata(
    metadata: &DirectoryIndexMetadata,
    directory_path: impl AsRef<Path>,
    provider: &ProviderConfig,
    prompt: &str,
    child_input_hash: &str,
) -> bool {
    metadata.kuusi_version == KUUSI_VERSION
        && metadata.kind == DIRECTORY_INDEX_KIND
        && metadata.directory_path
            == stable_directory_path(directory_path.as_ref())
                .display()
                .to_string()
        && metadata.child_input_hash == child_input_hash
        && metadata.prompt_hash == prompt_hash(prompt)
        && metadata.provider_identity_hash == provider_identity_hash(provider)
        && metadata.model == provider.model
        && !metadata.generated_at.trim().is_empty()
}

pub fn directory_child_input_hash<I, P, C>(children: I) -> String
where
    I: IntoIterator<Item = (P, C)>,
    P: AsRef<Path>,
    C: AsRef<str>,
{
    let mut child_inputs = children
        .into_iter()
        .map(|(path, contents)| {
            (
                path.as_ref().display().to_string(),
                contents.as_ref().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    child_inputs.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));

    let mut hasher = blake3::Hasher::new();
    for (path, contents) in child_inputs {
        hasher.update(path.as_bytes());
        hasher.update(b"\0");
        hasher.update(contents.as_bytes());
        hasher.update(b"\0");
    }

    hasher.finalize().to_string()
}

pub fn candidate_directory_order(sources: &[SourceFile]) -> Vec<PathBuf> {
    let mut directories = BTreeSet::new();

    for source in sources {
        let mut current = source
            .relative_path
            .parent()
            .unwrap_or_else(|| Path::new("."));
        loop {
            directories.insert(stable_directory_path(current));
            if current == Path::new("") || current == Path::new(".") {
                break;
            }
            current = current.parent().unwrap_or_else(|| Path::new("."));
        }
    }

    let mut ordered = directories.into_iter().collect::<Vec<_>>();
    ordered.sort_by(|left, right| {
        directory_depth(right)
            .cmp(&directory_depth(left))
            .then_with(|| left.cmp(right))
    });
    ordered
}

fn stable_directory_path(path: &Path) -> PathBuf {
    if path == Path::new("") || path == Path::new(".") {
        PathBuf::from(".")
    } else {
        path.to_path_buf()
    }
}

fn directory_depth(path: &Path) -> usize {
    if path == Path::new(".") {
        0
    } else {
        path.components().count()
    }
}

fn unix_timestamp_string() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string()
}
