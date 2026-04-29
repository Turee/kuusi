use std::{fs, path::PathBuf};

use clap::{Parser, Subcommand};
use tokio::runtime::Builder;

use crate::{
    config::{default_config_path, load_config_from_path, ProviderConfig},
    discovery::{discover_sources, SourceFile},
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
    let provider_summaries_completed = request_provider_summaries(config.provider, &source_files)?;

    Ok(IndexStartupStatus {
        project_root,
        config_path,
        provider_summaries_requested: source_files.len(),
        provider_summaries_completed,
        source_files,
    })
}

fn request_provider_summaries(
    provider: ProviderConfig,
    source_files: &[SourceFile],
) -> Result<usize> {
    if source_files.is_empty() {
        return Ok(0);
    }

    let requests = source_files
        .iter()
        .map(file_summary_request)
        .collect::<Result<Vec<_>>>()?;
    let parallelism = provider.parallelism;
    let runtime = Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|source| KuusiError::RuntimeInitialization {
            operation: "create async runtime for provider summaries",
            source,
        })?;
    let summarizer = OpenAiCompatibleSummarizer::new(provider);
    let summaries = runtime.block_on(async move {
        summarizer
            .summarize_files_bounded(requests, parallelism)
            .await
    })?;

    Ok(summaries.len())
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
        "kuusi index complete: configuration loaded from {}; project root is {}; source discovery completed; {} recognized source/text files discovered; provider summaries requested: {}; provider summaries completed: {}; leaf-header and directory-index phases not run in S03\n",
        status.config_path.display(),
        status.project_root.display(),
        status.discovered_source_count(),
        status.provider_summaries_requested,
        status.provider_summaries_completed
    )
}
