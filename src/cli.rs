use std::{fs, path::PathBuf};

use clap::{Parser, Subcommand};
use tokio::runtime::Builder;

use crate::{
    config::{default_config_path, load_config_from_path, ProviderConfig},
    diagnostics::Redactor,
    discovery::{discover_sources, SourceFile},
    header::{
        current_file_header_metadata, is_current_file_header, leaf_header_path, render_file_header,
        FileHeaderMetadata,
    },
    summarizer::{FileSummaryRequest, OpenAiCompatibleSummarizer, DEFAULT_FILE_SUMMARY_PROMPT},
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
    let generation = generate_stale_leaf_headers(&config.provider, &source_files)?;

    Ok(IndexStartupStatus {
        project_root,
        config_path,
        provider_summaries_requested: generation.provider_summaries_requested,
        provider_summaries_completed: generation.provider_summaries_completed,
        leaf_headers_generated: generation.leaf_headers_generated,
        leaf_headers_skipped_unchanged: generation.leaf_headers_skipped_unchanged,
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
    let redactor = Redactor::new([provider.api_key.as_str()]);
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
        fs::write(path, contents).map_err(|source| KuusiError::GeneratedHeaderWrite {
            operation: "write generated leaf header",
            path: path.clone(),
            source,
        })?;
    }

    Ok(LeafHeaderGenerationStatus {
        provider_summaries_requested,
        provider_summaries_completed,
        leaf_headers_generated: rendered_headers.len(),
        leaf_headers_skipped_unchanged: skipped_unchanged,
    })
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
        "kuusi index complete: configuration loaded from {}; project root is {}; source discovery completed; {} recognized source/text files discovered; provider summaries requested: {}; provider summaries completed: {}; leaf headers generated: {}; leaf headers skipped unchanged: {}; directory-index phase not run in S04\n",
        status.config_path.display(),
        status.project_root.display(),
        status.discovered_source_count(),
        status.provider_summaries_requested,
        status.provider_summaries_completed,
        status.leaf_headers_generated,
        status.leaf_headers_skipped_unchanged
    )
}
