use clap::Args;

use crate::core::error::Result;
use crate::core::output::Output;
use crate::task::args::Command;
use crate::task::records;

/// Durable task records.
#[derive(Args)]
#[command(after_help = "\
Examples:
  agt task create fix-login --objective \"Fix the expired-password login\" --target-branch main
  agt task list                       # most recently updated first
  agt task show fix-login --pick status
  agt task edit fix-login --revision 1 --check-name \"unit tests\" --check-result pass")]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

pub fn run(cli: Cli) -> Result<Output> {
    match cli.command {
        Command::Create(args) => records::create(&args),
        Command::List { limit } => records::list(limit),
        Command::Show(target) => records::show(&target),
        Command::Edit(args) => records::update(&args),
    }
}
