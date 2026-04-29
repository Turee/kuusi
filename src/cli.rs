use std::{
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
    pub directory_provider_summaries_requested: usize,
    pub directory_provider_summaries_completed: usize,
    pub directory_indexes_generated: usize,
    pub directory_indexes_skipped_unchanged: usize,
    pub failures: usize,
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
            Ok(CliOutput {
                stdout: format_index_status(&status),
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
    let leaf_generation = generate_stale_leaf_headers(&config.provider, &source_files)?;
    let directory_generation =
        generate_directory_indexes(&project_root, &config.provider, &source_files)?;

    Ok(IndexStartupStatus {
        project_root,
        config_path,
        provider_summaries_requested: leaf_generation.provider_summaries_requested,
        provider_summaries_completed: leaf_generation.provider_summaries_completed,
        leaf_headers_generated: leaf_generation.leaf_headers_generated,
        leaf_headers_skipped_unchanged: leaf_generation.leaf_headers_skipped_unchanged,
        directory_provider_summaries_requested: directory_generation.provider_summaries_requested,
        directory_provider_summaries_completed: directory_generation.provider_summaries_completed,
        directory_indexes_generated: directory_generation.directory_indexes_generated,
        directory_indexes_skipped_unchanged: directory_generation
            .directory_indexes_skipped_unchanged,
        failures: 0,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DirectoryIndexGenerationStatus {
    provider_summaries_requested: usize,
    provider_summaries_completed: usize,
    directory_indexes_generated: usize,
    directory_indexes_skipped_unchanged: usize,
}

fn generate_stale_leaf_headers(
    provider: &ProviderConfig,
    source_files: &[SourceFile],
) -> Result<LeafHeaderGenerationStatus> {
    let mut pending = Vec::new();
    let mut skipped_unchanged = 0;

    for source in source_files {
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
        });
    }

    let requests = pending
        .iter()
        .map(|pending| file_summary_request(&pending.source))
        .collect::<Result<Vec<_>>>()?;
    let provider_summaries_requested = requests.len();
    let summaries = request_provider_summaries(provider.clone(), requests)?;
    let provider_summaries_completed = summaries.len();
    let redactor = provider_output_redactor(provider);
    let rendered_headers = pending
        .iter()
        .zip(summaries.iter())
        .map(|(pending, summary)| {
            let redacted_summary = redactor.redact(summary);
            (
                leaf_header_path(&pending.source.absolute_path),
                render_file_header(&pending.metadata, &redacted_summary),
            )
        })
        .collect::<Vec<_>>();

    for (path, contents) in &rendered_headers {
        write_generated_file(path, contents, "replace generated leaf header")?;
    }

    Ok(LeafHeaderGenerationStatus {
        provider_summaries_requested,
        provider_summaries_completed,
        leaf_headers_generated: rendered_headers.len(),
        leaf_headers_skipped_unchanged: skipped_unchanged,
    })
}

fn generate_directory_indexes(
    project_root: &Path,
    provider: &ProviderConfig,
    source_files: &[SourceFile],
) -> Result<DirectoryIndexGenerationStatus> {
    let directories = candidate_directory_order(source_files);
    if directories.is_empty() {
        return Ok(DirectoryIndexGenerationStatus {
            provider_summaries_requested: 0,
            provider_summaries_completed: 0,
            directory_indexes_generated: 0,
            directory_indexes_skipped_unchanged: 0,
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

    for directory in &directories {
        let child_inputs =
            direct_child_directory_inputs(project_root, source_files, &directories, directory)?;
        let child_input_hash = directory_child_input_hash(
            child_inputs
                .iter()
                .map(|(path, markdown)| (path.as_path(), markdown.as_str())),
        );
        let output_path = project_root.join(directory_index_path(directory));
        if existing_directory_index_is_current(
            &output_path,
            directory,
            provider,
            &child_input_hash,
        )? {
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
        let provider_markdown = runtime.block_on(summarizer.summarize_directory_index(&request))?;
        provider_summaries_completed += 1;

        let metadata = current_directory_index_metadata(
            directory,
            provider,
            DEFAULT_DIRECTORY_INDEX_PROMPT,
            child_input_hash,
        );
        let redacted_markdown = redactor.redact(&provider_markdown);
        let rendered = render_directory_index(&metadata, &redacted_markdown);
        write_generated_file(
            &output_path,
            rendered,
            "atomically write generated directory index",
        )?;
        directory_indexes_generated += 1;
    }

    Ok(DirectoryIndexGenerationStatus {
        provider_summaries_requested,
        provider_summaries_completed,
        directory_indexes_generated,
        directory_indexes_skipped_unchanged,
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

fn provider_output_redactor(provider: &ProviderConfig) -> Redactor {
    let endpoint = chat_completions_url(&provider.base_url);
    Redactor::new([
        provider.api_key.as_str(),
        provider.base_url.as_str(),
        endpoint.as_str(),
    ])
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

fn request_provider_summaries(
    provider: ProviderConfig,
    requests: Vec<FileSummaryRequest>,
) -> Result<Vec<String>> {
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

    runtime.block_on(async move {
        summarizer
            .summarize_files_bounded(requests, parallelism)
            .await
    })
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

fn format_index_status(status: &IndexStartupStatus) -> String {
    format!(
        "kuusi index complete: configuration loaded from {}; project root is {}; source discovery completed; {} recognized source/text files discovered; provider summaries requested: {}; provider summaries completed: {}; leaf headers generated: {}; leaf headers skipped unchanged: {}; directory provider summaries requested: {}; directory provider summaries completed: {}; directory indexes generated: {}; directory indexes skipped unchanged: {}; failures: {}\n",
        status.config_path.display(),
        status.project_root.display(),
        status.discovered_source_count(),
        status.provider_summaries_requested,
        status.provider_summaries_completed,
        status.leaf_headers_generated,
        status.leaf_headers_skipped_unchanged,
        status.directory_provider_summaries_requested,
        status.directory_provider_summaries_completed,
        status.directory_indexes_generated,
        status.directory_indexes_skipped_unchanged,
        status.failures
    )
}
