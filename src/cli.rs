use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::{
    config::{default_config_path, load_config_from_path},
    discovery::{discover_sources, SourceFile},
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
    let _config = load_config_from_path(&config_path)?;
    let project_root =
        std::env::current_dir().map_err(|source| KuusiError::ProjectRootUnavailable { source })?;
    let source_files = discover_sources(&project_root)?;

    Ok(IndexStartupStatus {
        project_root,
        config_path,
        source_files,
    })
}

fn format_index_status(status: &IndexStartupStatus) -> String {
    format!(
        "kuusi index startup complete: configuration loaded from {}; project root is {}; source discovery completed; {} recognized source/text files discovered; provider, header, and directory-index phases not run\n",
        status.config_path.display(),
        status.project_root.display(),
        status.discovered_source_count()
    )
}
