use clap::CommandFactory;
use clap_complete::{generate, Shell};
use std::io;
use anyhow::Result;

use crate::cli::Cli;

pub fn run(shell: Shell) -> Result<()> {
    let mut cmd = Cli::command();
    let name = cmd.get_name().to_string();
    Ok(generate(shell, &mut cmd, name, &mut io::stdout()))
}