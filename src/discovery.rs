use std::{
    fs,
    path::{Path, PathBuf},
};

use ignore::WalkBuilder;

use crate::{KuusiError, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub absolute_path: PathBuf,
    pub relative_path: PathBuf,
    pub file_type: SourceFileType,
    pub byte_len: u64,
    pub blake3: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceFileType {
    Source,
    Text,
}

pub fn discover_sources(project_root: &Path) -> Result<Vec<SourceFile>> {
    let project_root =
        fs::canonicalize(project_root).map_err(|source| KuusiError::DiscoveryIo {
            operation: "canonicalize project root for discovery",
            path: project_root.to_path_buf(),
            source,
        })?;

    let mut files = Vec::new();
    let walker = WalkBuilder::new(&project_root).require_git(false).build();

    for entry in walker {
        let entry = entry.map_err(|source| KuusiError::DiscoveryWalk {
            operation: "walk project sources",
            path: project_root.clone(),
            source,
        })?;

        let file_type = match entry.file_type() {
            Some(file_type) if file_type.is_file() => file_type,
            _ => continue,
        };
        if !file_type.is_file() {
            continue;
        }

        let absolute_path = entry.path().to_path_buf();
        if is_generated_header_markdown(&absolute_path) {
            continue;
        }

        let Some(source_type) = classify_source_file(&absolute_path) else {
            continue;
        };

        let relative_path = absolute_path
            .strip_prefix(&project_root)
            .unwrap_or(&absolute_path)
            .to_path_buf();
        let bytes = fs::read(&absolute_path).map_err(|source| KuusiError::DiscoveryIo {
            operation: "read source file for BLAKE3 hashing",
            path: absolute_path.clone(),
            source,
        })?;
        let blake3 = blake3::hash(&bytes).to_string();
        let byte_len = bytes.len() as u64;

        files.push(SourceFile {
            absolute_path,
            relative_path,
            file_type: source_type,
            byte_len,
            blake3,
        });
    }

    files.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    Ok(files)
}

fn is_generated_header_markdown(path: &Path) -> bool {
    path.file_name()
        .and_then(|file_name| file_name.to_str())
        .is_some_and(|file_name| file_name == "index.h.md" || file_name.ends_with(".h.md"))
}

fn classify_source_file(path: &Path) -> Option<SourceFileType> {
    let file_name = path.file_name()?.to_str()?;
    if matches!(
        file_name,
        "Dockerfile" | "Makefile" | "Rakefile" | "Gemfile"
    ) {
        return Some(SourceFileType::Source);
    }

    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if SOURCE_EXTENSIONS.contains(&extension.as_str()) {
        Some(SourceFileType::Source)
    } else if TEXT_EXTENSIONS.contains(&extension.as_str()) {
        Some(SourceFileType::Text)
    } else {
        None
    }
}

const SOURCE_EXTENSIONS: &[&str] = &[
    "bash", "c", "cc", "cfg", "clj", "cljs", "cpp", "cs", "css", "dart", "ex", "exs", "fish", "go",
    "h", "hpp", "html", "java", "js", "json", "jsonc", "jsx", "kt", "kts", "lua", "mjs", "php",
    "proto", "py", "rb", "rs", "sass", "scala", "scss", "sh", "sql", "svelte", "swift", "toml",
    "ts", "tsx", "vue", "xml", "yaml", "yml", "zsh",
];

const TEXT_EXTENSIONS: &[&str] = &[
    "adoc", "asc", "csv", "markdown", "md", "org", "rst", "text", "txt",
];
