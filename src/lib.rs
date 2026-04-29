pub mod cli;
pub mod config;
pub mod diagnostics;
pub mod discovery;

pub use diagnostics::{KuusiError, Result};

pub fn run() -> Result<cli::CliOutput> {
    let cli = cli::Cli::parse_from_env();
    cli::run(cli)
}
