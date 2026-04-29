use clap::{Parser, Subcommand};

use crate::{KuusiError, Result};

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

pub fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Index => Err(KuusiError::IndexStartupPending),
    }
}
