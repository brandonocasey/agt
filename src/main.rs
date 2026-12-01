mod branch;
mod check;
mod ci;
mod cleanup;
mod cli;
mod core;
mod doctor;
mod forge;
mod git;
mod issue;
mod pr;
mod review;
mod secrets;
mod sessions;
mod store;
mod task;
mod wait;
mod worktree;

use std::ffi::OsString;
use std::process::ExitCode;

use clap::Parser;
use clap::error::ErrorKind;

use crate::core::output::Output;

fn main() -> ExitCode {
    match cli::run(parse_args(&std::env::args_os().collect::<Vec<_>>())) {
        Ok(Output::Exit(code)) => ExitCode::from(code),
        Ok(Output::Failure(error, code)) => failed(&error, code),
        Ok(output) => {
            let code = match &output {
                Output::Report(_, code) => *code,
                _ => 0,
            };
            match core::output::print(output) {
                Ok(()) => ExitCode::from(code),
                Err(error) => failed(&error, 1),
            }
        }
        Err(error) => failed(&error, 1),
    }
}

/// Parses argv. A flag and its value can reach agt as one element
/// (`T="--target gl-78"; agt qa check $T` under zsh), so when clap reports an
/// unknown argument the elements that start with `-` and hold whitespace are
/// split and parsed once more. Valid command lines never reach the split.
fn parse_args(args: &[OsString]) -> cli::Cli {
    let error = match cli::Cli::try_parse_from(args) {
        Ok(parsed) => return parsed,
        Err(error) => error,
    };
    let joined = if error.kind() == ErrorKind::UnknownArgument {
        joined_elements(args)
    } else {
        Vec::new()
    };
    if joined.is_empty() {
        error.exit();
    }
    let split = split_elements(args);
    match cli::Cli::try_parse_from(&split) {
        Ok(parsed) => {
            for element in &joined {
                eprintln!(
                    "agt: note: split {element:?} into separate arguments (zsh does not split $VAR)"
                );
            }
            parsed
        }
        Err(_) => {
            let _ = error.print();
            eprintln!(
                "hint: {} looks like several arguments passed as one; pass each separately",
                joined
                    .iter()
                    .map(|element| format!("{element:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            std::process::exit(error.exit_code());
        }
    }
}

/// Whether `arg` is a flag-like element that holds whitespace.
fn is_joined(arg: &OsString) -> bool {
    arg.to_str()
        .is_some_and(|text| text.starts_with('-') && text.contains(char::is_whitespace))
}

/// The joined elements before any `--`, past the program name.
fn joined_elements(args: &[OsString]) -> Vec<String> {
    args.iter()
        .skip(1)
        .take_while(|arg| *arg != "--")
        .filter(|arg| is_joined(arg))
        .filter_map(|arg| arg.to_str().map(str::to_owned))
        .collect()
}

fn split_elements(args: &[OsString]) -> Vec<OsString> {
    let mut after_separator = false;
    let mut split = Vec::with_capacity(args.len());
    for (index, arg) in args.iter().enumerate() {
        after_separator = after_separator || (index > 0 && arg == "--");
        match arg.to_str() {
            Some(text) if index > 0 && !after_separator && is_joined(arg) => {
                split.extend(text.split_whitespace().map(OsString::from));
            }
            _ => split.push(arg.clone()),
        }
    }
    split
}

fn failed(error: &core::error::Error, code: u8) -> ExitCode {
    eprintln!("agt: error: {error}");
    ExitCode::from(code)
}
