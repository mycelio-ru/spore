use crate::Error;
use clap::{Parser, Subcommand};
use clap_complete::Shell;
use std::path::PathBuf;

use crate::commands::completions;
use crate::commands::serve;

#[derive(Parser)]
#[command(name = "spore", about = "Spore", version)]
pub struct Cli {
    /// Path to the configuration file
    #[arg(
        short = 'c',
        long = "config",
        global = true,
        value_name = "FILE",
        default_value = "config.toml"
    )]
    pub config: PathBuf,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand)]
pub enum Commands {
    Completions { shell: Shell },
    Serve {},
}

impl Cli {
    pub async fn run() -> Result<(), Error> {
        let cli = <Self as Parser>::parse();

        match cli.command {
            Commands::Completions { shell } => {
                completions::run(shell);
                Ok(())
            }
            Commands::Serve {} => serve::run(cli.config).await,
        }
    }
}
