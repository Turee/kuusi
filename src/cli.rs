use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use clap::{Parser, Subcommand};
use tokio::runtime::Builder;

use crate::{
    config::{default_config_path, load_config_from_path, ProviderConfig},
    diagnostics::Redactor,
    directory_index::{
        candidate_directory_order, current_directory_index_metadata, directory_child_input_hash,
        directory_index_path, is_current_directory_index, render_directory_index,
    },
    discovery::{discover_sources, SourceFile},
    generated_file::write_generated_file,
    header::{
        current_file_header_metadata, is_current_file_header, leaf_header_path, render_file_header,
        FileHeaderMetadata,
    },
    summarizer::{
        chat_completions_url, DirectoryIndexRequest, FileSummaryRequest,
        OpenAiCompatibleSummarizer, DEFAULT_DIRECTORY_INDEX_PROMPT, DEFAULT_FILE_SUMMARY_PROMPT,
    },
    KuusiError, Result,
};

#[derive(Debug, Parser)]
#[command(name = "kuusi")]
#[command(about = "Generate local project context indexes")]
#[command(version)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

impl Cli {
    pub fn parse_from_env() -> Self {
        Self::parse()
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Index the current project using the configured provider.
    Index,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOutput {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexWorkFailure {
    pub phase: String,
    pub path: PathBuf,
    pub message: String,
}

impl IndexWorkFailure {
    fn new(phase: impl Into<String>, path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self {
            phase: phase.into(),
            path: path.into(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexStartupStatus {
    pub project_root: PathBuf,
    pub config_path: PathBuf,
    pub source_files: Vec<SourceFile>,
    pub provider_summaries_requested: usize,
    pub provider_summaries_completed: usize,
    pub leaf_headers_generated: usize,
    pub leaf_headers_skipped_unchanged: usize,
    pub leaf_headers_skipped_too_large: usize,
    pub directory_provider_summaries_requested: usize,
    pub directory_provider_summaries_completed: usize,
    pub directory_indexes_generated: usize,
    pub directory_indexes_skipped_unchanged: usize,
    pub failures: Vec<IndexWorkFailure>,
}

impl IndexStartupStatus {
    pub fn discovered_source_count(&self) -> usize {
        self.source_files.len()
    }
}

pub fn run(cli: Cli) -> Result<CliOutput> {
    match cli.command {
        Command::Index => {
            let status = run_index()?;
            let success = status.failures.is_empty();
            Ok(CliOutput {
                stdout: format_index_status(&status),
                stderr: format_index_failures(&status.failures),
                success,
            })
        }
    }
}

pub fn run_index() -> Result<IndexStartupStatus> {
    let config_path = default_config_path();
    let config = load_config_from_path(&config_path)?;
    let project_root =
        std::env::current_dir().map_err(|source| KuusiError::ProjectRootUnavailable { source })?;
    let source_files = discover_sources(&project_root)?;
    let leaf_generation =
        generate_stale_leaf_headers(&project_root, &config.provider, &source_files)?;
    let directory_source_files = source_files
        .iter()
        .filter(|source| {
            !leaf_generation
                .skipped_too_large_sources
                .contains(&source.relative_path)
        })
        .cloned()
        .collect::<Vec<_>>();
    let directory_generation = generate_directory_indexes(
        &project_root,
        &config.provider,
        &directory_source_files,
        &leaf_generation.failed_leaf_sources,
    )?;

    let mut failures = leaf_generation.failures;
    failures.extend(directory_generation.failures);
    sort_failures(&mut failures);

    Ok(IndexStartupStatus {
        project_root,
        config_path,
        provider_summaries_requested: leaf_generation.provider_summaries_requested,
        provider_summaries_completed: leaf_generation.provider_summaries_completed,
        leaf_headers_generated: leaf_generation.leaf_headers_generated,
        leaf_headers_skipped_unchanged: leaf_generation.leaf_headers_skipped_unchanged,
        leaf_headers_skipped_too_large: leaf_generation.leaf_headers_skipped_too_large,
        directory_provider_summaries_requested: directory_generation.provider_summaries_requested,
        directory_provider_summaries_completed: directory_generation.provider_summaries_completed,
        directory_indexes_generated: directory_generation.directory_indexes_generated,
        directory_indexes_skipped_unchanged: directory_generation
            .directory_indexes_skipped_unchanged,
        failures,
        source_files,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingLeafHeader {
    source: SourceFile,
    metadata: FileHeaderMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LeafHeaderGenerationStatus {
    provider_summaries_requested: usize,
    provider_summaries_completed: usize,
    leaf_headers_generated: usize,
    leaf_headers_skipped_unchanged: usize,
    leaf_headers_skipped_too_large: usize,
    failures: Vec<IndexWorkFailure>,
    failed_leaf_sources: BTreeSet<PathBuf>,
    skipped_too_large_sources: BTreeSet<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DirectoryIndexGenerationStatus {
    provider_summaries_requested: usize,
    provider_summaries_completed: usize,
    directory_indexes_generated: usize,
    directory_indexes_skipped_unchanged: usize,
    failures: Vec<IndexWorkFailure>,
}

fn generate_stale_leaf_headers(
    project_root: &Path,
    provider: &ProviderConfig,
    source_files: &[SourceFile],
) -> Result<LeafHeaderGenerationStatus> {
    let mut pending = Vec::new();
    let mut skipped_unchanged = 0;
    let mut skipped_too_large = 0;
    let mut failures = Vec::new();
    let mut failed_leaf_sources = BTreeSet::new();
    let mut skipped_too_large_sources = BTreeSet::new();

    for source in source_files {
        if source_exceeds_max_tokens(source, provider) {
            skipped_too_large += 1;
            skipped_too_large_sources.insert(source.relative_path.clone());
            continue;
        }

        if existing_leaf_header_is_current(source, provider)? {
            skipped_unchanged += 1;
            continue;
        }

        pending.push(PendingLeafHeader {
            source: source.clone(),
            metadata: current_file_header_metadata(source, provider, DEFAULT_FILE_SUMMARY_PROMPT),
        });
    }

    if pending.is_empty() {
        return Ok(LeafHeaderGenerationStatus {
            provider_summaries_requested: 0,
            provider_summaries_completed: 0,
            leaf_headers_generated: 0,
            leaf_headers_skipped_unchanged: skipped_unchanged,
            leaf_headers_skipped_too_large: skipped_too_large,
            failures,
            failed_leaf_sources,
            skipped_too_large_sources,
        });
    }

    let mut pending_by_path = BTreeMap::new();
    let mut requests = Vec::new();
    for pending_leaf in pending {
        match file_summary_request(&pending_leaf.source) {
            Ok(request) => {
                pending_by_path.insert(pending_leaf.source.relative_path.clone(), pending_leaf);
                requests.push(request);
            }
            Err(error) => {
                failed_leaf_sources.insert(pending_leaf.source.relative_path.clone());
                failures.push(IndexWorkFailure::new(
                    "leaf-source-read",
                    pending_leaf.source.relative_path.clone(),
                    safe_error_message(project_root, provider, &error),
                ));
            }
        }
    }

    let provider_summaries_requested = requests.len();
    let summary_results = request_provider_summary_results(provider.clone(), requests)?;
    let redactor = provider_output_redactor(provider);
    let mut provider_summaries_completed = 0;
    let mut leaf_headers_generated = 0;

    for (path, summary_result) in summary_results {
        let Some(pending_leaf) = pending_by_path.remove(&path) else {
            failures.push(IndexWorkFailure::new(
                "leaf-provider",
                path.clone(),
                "provider returned a summary for an untracked source path",
            ));
            failed_leaf_sources.insert(path);
            continue;
        };

        match summary_result {
            Ok(summary) => {
                provider_summaries_completed += 1;
                let redacted_summary = redactor.redact(&summary);
                let output_path = leaf_header_path(&pending_leaf.source.absolute_path);
                let rendered = render_file_header(&pending_leaf.metadata, &redacted_summary);
                if let Err(error) =
                    write_generated_file(&output_path, rendered, "replace generated leaf header")
                {
                    failed_leaf_sources.insert(pending_leaf.source.relative_path.clone());
                    failures.push(IndexWorkFailure::new(
                        "leaf-write",
                        leaf_header_path(&pending_leaf.source.relative_path),
                        safe_error_message(project_root, provider, &error),
                    ));
                    continue;
                }

                leaf_headers_generated += 1;
            }
            Err(error) => {
                failed_leaf_sources.insert(pending_leaf.source.relative_path.clone());
                failures.push(IndexWorkFailure::new(
                    "leaf-provider",
                    pending_leaf.source.relative_path,
                    safe_error_message(project_root, provider, &error),
                ));
            }
        }
    }

    Ok(LeafHeaderGenerationStatus {
        provider_summaries_requested,
        provider_summaries_completed,
        leaf_headers_generated,
        leaf_headers_skipped_unchanged: skipped_unchanged,
        leaf_headers_skipped_too_large: skipped_too_large,
        failures,
        failed_leaf_sources,
        skipped_too_large_sources,
    })
}

fn generate_directory_indexes(
    project_root: &Path,
    provider: &ProviderConfig,
    source_files: &[SourceFile],
    failed_leaf_sources: &BTreeSet<PathBuf>,
) -> Result<DirectoryIndexGenerationStatus> {
    let directories = candidate_directory_order(source_files);
    if directories.is_empty() {
        return Ok(DirectoryIndexGenerationStatus {
            provider_summaries_requested: 0,
            provider_summaries_completed: 0,
            directory_indexes_generated: 0,
            directory_indexes_skipped_unchanged: 0,
            failures: Vec::new(),
        });
    }

    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|source| KuusiError::RuntimeInitialization {
            operation: "create async runtime for directory index provider summaries",
            source,
        })?;
    let summarizer = OpenAiCompatibleSummarizer::new(provider.clone());
    let redactor = provider_output_redactor(provider);
    let mut provider_summaries_requested = 0;
    let mut provider_summaries_completed = 0;
    let mut directory_indexes_generated = 0;
    let mut directory_indexes_skipped_unchanged = 0;
    let mut failures = Vec::new();
    let mut blocked_directories = BTreeSet::new();

    for directory in &directories {
        let output_path = project_root.join(directory_index_path(directory));
        let relative_output_path = directory_index_path(directory);

        if let Some(failed_child) = failed_child_leaf(source_files, directory, failed_leaf_sources)
        {
            blocked_directories.insert(directory.clone());
            failures.push(IndexWorkFailure::new(
                "directory-child-blocked",
                relative_output_path,
                format!(
                    "skipped directory index because child leaf header generation failed for {}",
                    failed_child.display()
                ),
            ));
            continue;
        }

        if let Some(blocked_child_directory) =
            blocked_child_directory(&directories, directory, &blocked_directories)
        {
            blocked_directories.insert(directory.clone());
            failures.push(IndexWorkFailure::new(
                "directory-child-blocked",
                relative_output_path,
                format!(
                    "skipped directory index because child directory index generation failed for {}",
                    directory_index_path(&blocked_child_directory).display()
                ),
            ));
            continue;
        }

        let child_inputs = match direct_child_directory_inputs(
            project_root,
            source_files,
            &directories,
            directory,
        ) {
            Ok(child_inputs) => child_inputs,
            Err(error) => {
                blocked_directories.insert(directory.clone());
                failures.push(IndexWorkFailure::new(
                    "generated-read",
                    relative_output_path,
                    safe_error_message(project_root, provider, &error),
                ));
                continue;
            }
        };
        let child_input_hash = directory_child_input_hash(
            child_inputs
                .iter()
                .map(|(path, markdown)| (path.as_path(), markdown.as_str())),
        );
        let is_current = match existing_directory_index_is_current(
            &output_path,
            directory,
            provider,
            &child_input_hash,
        ) {
            Ok(is_current) => is_current,
            Err(error) => {
                blocked_directories.insert(directory.clone());
                failures.push(IndexWorkFailure::new(
                    "generated-read",
                    relative_output_path,
                    safe_error_message(project_root, provider, &error),
                ));
                continue;
            }
        };
        if is_current {
            directory_indexes_skipped_unchanged += 1;
            continue;
        }

        let request = DirectoryIndexRequest::new(
            directory.clone(),
            child_inputs
                .iter()
                .map(|(path, markdown)| (path.clone(), markdown.clone())),
        );

        provider_summaries_requested += 1;
        let provider_markdown =
            match runtime.block_on(summarizer.summarize_directory_index(&request)) {
                Ok(markdown) => markdown,
                Err(error) => {
                    blocked_directories.insert(directory.clone());
                    failures.push(IndexWorkFailure::new(
                        "directory-provider",
                        relative_output_path,
                        safe_error_message(project_root, provider, &error),
                    ));
                    continue;
                }
            };
        provider_summaries_completed += 1;

        let metadata = current_directory_index_metadata(
            directory,
            provider,
            DEFAULT_DIRECTORY_INDEX_PROMPT,
            child_input_hash,
        );
        let redacted_markdown = redactor.redact(&provider_markdown);
        let rendered = render_directory_index(&metadata, &redacted_markdown);
        if let Err(error) = write_generated_file(
            &output_path,
            rendered,
            "atomically write generated directory index",
        ) {
            blocked_directories.insert(directory.clone());
            failures.push(IndexWorkFailure::new(
                "generated-write",
                relative_output_path,
                safe_error_message(project_root, provider, &error),
            ));
            continue;
        }
        directory_indexes_generated += 1;
    }

    Ok(DirectoryIndexGenerationStatus {
        provider_summaries_requested,
        provider_summaries_completed,
        directory_indexes_generated,
        directory_indexes_skipped_unchanged,
        failures,
    })
}

fn direct_child_directory_inputs(
    project_root: &Path,
    source_files: &[SourceFile],
    candidate_directories: &[PathBuf],
    directory: &Path,
) -> Result<Vec<(PathBuf, String)>> {
    let mut child_inputs = Vec::new();

    for source in source_files {
        if source_parent_directory(source) != directory {
            continue;
        }

        let child_path = leaf_header_path(&source.relative_path);
        let absolute_child_path = leaf_header_path(&source.absolute_path);
        let markdown = fs::read_to_string(&absolute_child_path).map_err(|source| {
            KuusiError::GeneratedHeaderRead {
                operation: "collect directory child input from leaf header",
                path: absolute_child_path.clone(),
                source,
            }
        })?;
        child_inputs.push((child_path, markdown));
    }

    for child_directory in candidate_directories {
        if child_directory == Path::new(".") || child_directory_parent(child_directory) != directory
        {
            continue;
        }

        let child_path = directory_index_path(child_directory);
        let absolute_child_path = project_root.join(&child_path);
        let markdown = fs::read_to_string(&absolute_child_path).map_err(|source| {
            KuusiError::GeneratedHeaderRead {
                operation: "collect directory child input from child directory index",
                path: absolute_child_path.clone(),
                source,
            }
        })?;
        child_inputs.push((child_path, markdown));
    }

    child_inputs.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(child_inputs)
}

fn source_parent_directory(source: &SourceFile) -> PathBuf {
    stable_directory_path(
        source
            .relative_path
            .parent()
            .unwrap_or_else(|| Path::new(".")),
    )
}

fn child_directory_parent(directory: &Path) -> PathBuf {
    stable_directory_path(directory.parent().unwrap_or_else(|| Path::new(".")))
}

fn stable_directory_path(path: &Path) -> PathBuf {
    if path == Path::new("") || path == Path::new(".") {
        PathBuf::from(".")
    } else {
        path.to_path_buf()
    }
}

fn failed_child_leaf(
    source_files: &[SourceFile],
    directory: &Path,
    failed_leaf_sources: &BTreeSet<PathBuf>,
) -> Option<PathBuf> {
    source_files
        .iter()
        .filter(|source| source_parent_directory(source) == directory)
        .map(|source| source.relative_path.clone())
        .find(|relative_path| failed_leaf_sources.contains(relative_path))
}

fn blocked_child_directory(
    candidate_directories: &[PathBuf],
    directory: &Path,
    blocked_directories: &BTreeSet<PathBuf>,
) -> Option<PathBuf> {
    candidate_directories
        .iter()
        .filter(|child_directory| {
            *child_directory != Path::new(".")
                && child_directory_parent(child_directory) == directory
        })
        .find(|child_directory| blocked_directories.contains(*child_directory))
        .cloned()
}

fn provider_output_redactor(provider: &ProviderConfig) -> Redactor {
    let endpoint = chat_completions_url(&provider.base_url);
    let provider_origin = provider.base_url.origin().ascii_serialization();
    Redactor::new([
        provider.api_key.as_str(),
        provider.base_url.as_str(),
        endpoint.as_str(),
        provider_origin.as_str(),
    ])
}

fn source_exceeds_max_tokens(source: &SourceFile, provider: &ProviderConfig) -> bool {
    source.byte_len > provider.max_tokens.get() as u64
}

fn existing_leaf_header_is_current(source: &SourceFile, provider: &ProviderConfig) -> Result<bool> {
    let header_path = leaf_header_path(&source.absolute_path);
    let markdown = match fs::read_to_string(&header_path) {
        Ok(markdown) => markdown,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(source) => {
            return Err(KuusiError::GeneratedHeaderRead {
                operation: "read existing leaf header for freshness check",
                path: header_path,
                source,
            });
        }
    };

    Ok(is_current_file_header(
        &markdown,
        source,
        provider,
        DEFAULT_FILE_SUMMARY_PROMPT,
    ))
}

fn existing_directory_index_is_current(
    output_path: &Path,
    directory: &Path,
    provider: &ProviderConfig,
    child_input_hash: &str,
) -> Result<bool> {
    let markdown = match fs::read_to_string(output_path) {
        Ok(markdown) => markdown,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(source) => {
            return Err(KuusiError::GeneratedHeaderRead {
                operation: "read existing directory index for freshness check",
                path: output_path.to_path_buf(),
                source,
            });
        }
    };

    Ok(is_current_directory_index(
        &markdown,
        directory,
        provider,
        DEFAULT_DIRECTORY_INDEX_PROMPT,
        child_input_hash,
    ))
}

fn request_provider_summary_results(
    provider: ProviderConfig,
    requests: Vec<FileSummaryRequest>,
) -> Result<Vec<(PathBuf, Result<String>)>> {
    if requests.is_empty() {
        return Ok(Vec::new());
    }

    let parallelism = provider.parallelism;
    let runtime = Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|source| KuusiError::RuntimeInitialization {
            operation: "create async runtime for provider summaries",
            source,
        })?;
    let summarizer = OpenAiCompatibleSummarizer::new(provider);

    Ok(runtime.block_on(async move {
        summarizer
            .summarize_file_results_bounded(requests, parallelism)
            .await
    }))
}

fn file_summary_request(source_file: &SourceFile) -> Result<FileSummaryRequest> {
    let content = fs::read_to_string(&source_file.absolute_path).map_err(|source| {
        KuusiError::SourceRead {
            operation: "read source content for provider summary",
            path: source_file.absolute_path.clone(),
            source,
        }
    })?;

    Ok(FileSummaryRequest::new(
        source_file.relative_path.clone(),
        content,
        DEFAULT_FILE_SUMMARY_PROMPT,
    ))
}

fn safe_error_message(
    project_root: &Path,
    provider: &ProviderConfig,
    error: &KuusiError,
) -> String {
    let mut message = provider_output_redactor(provider).redact(&error.to_string());
    let root = project_root.display().to_string();
    if !root.is_empty() {
        message = message.replace(&root, ".");
    }
    message
}

fn sort_failures(failures: &mut [IndexWorkFailure]) {
    failures.sort_by(|left, right| {
        left.phase
            .cmp(&right.phase)
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.message.cmp(&right.message))
    });
}

fn format_index_status(status: &IndexStartupStatus) -> String {
    format!(
        "kuusi index complete: configuration loaded from {}; project root is {}; source discovery completed; {} recognized source/text files discovered; provider summaries requested: {}; provider summaries completed: {}; leaf headers generated: {}; leaf headers skipped unchanged: {}; leaf headers skipped too large: {}; directory provider summaries requested: {}; directory provider summaries completed: {}; directory indexes generated: {}; directory indexes skipped unchanged: {}; failures: {}\n",
        status.config_path.display(),
        status.project_root.display(),
        status.discovered_source_count(),
        status.provider_summaries_requested,
        status.provider_summaries_completed,
        status.leaf_headers_generated,
        status.leaf_headers_skipped_unchanged,
        status.leaf_headers_skipped_too_large,
        status.directory_provider_summaries_requested,
        status.directory_provider_summaries_completed,
        status.directory_indexes_generated,
        status.directory_indexes_skipped_unchanged,
        status.failures.len()
    )
}

fn format_index_failures(failures: &[IndexWorkFailure]) -> String {
    if failures.is_empty() {
        return String::new();
    }

    let mut sorted = failures.to_vec();
    sort_failures(&mut sorted);
    let mut output = String::from("kuusi index failed work:\n");
    let mut current_phase: Option<&str> = None;
    for failure in &sorted {
        if current_phase != Some(failure.phase.as_str()) {
            current_phase = Some(failure.phase.as_str());
            output.push_str(&format!("phase: {}\n", failure.phase));
        }
        output.push_str(&format!(
            "  - {}: {}\n",
            failure.path.display(),
            failure.message
        ));
    }

    output
}
