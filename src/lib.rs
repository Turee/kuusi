pub mod cli;
pub mod config;
pub mod diagnostics;
pub mod directory_index;
pub mod discovery;
pub mod generated_file;
pub mod header;
pub mod summarizer;

pub use diagnostics::{KuusiError, Result};

pub fn run() -> Result<cli::CliOutput> {
    let cli = cli::Cli::parse_from_env();
    cli::run(cli)
}
