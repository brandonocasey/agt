use clap::Args;

use crate::core::error::Result;
use crate::core::output::{Confirm, Output};
use crate::task::args::Command;
use crate::task::records;

/// Durable task records.
#[derive(Args)]
#[command(after_help = "\
Examples:
  agt task create fix-login --objective \"Fix the expired-password login\" --target-branch main
  agt task list --status active,blocked   # most recently updated first
  agt task delete fix-login --yes
  agt task show fix-login --pick status
  agt task edit fix-login --revision 1 --check-name \"unit tests\" --check-result pass")]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

pub fn run(cli: Cli) -> Result<Output> {
    match cli.command {
        Command::Create(args) => records::create(&args),
        Command::List { limit, status } => records::list(limit, &status),
        Command::Show(target) => records::show(&target),
        Command::Edit(args) => records::update(&args),
        Command::Delete { target, yes } => records::delete(&target, Confirm::new(yes)),
    }
}
