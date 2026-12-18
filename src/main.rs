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
use std::io::IsTerminal;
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
                Err(error) => failed(&error, error.kind.exit_code()),
            }
        }
        Err(error) => failed(&error, error.kind.exit_code()),
    }
}

/// Parses argv. zsh passes an unquoted `$VAR` as one element, so an unknown argument
/// triggers a split of the [`is_joined`] elements and a second parse.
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
        exit_with_parse_error(&error, None);
    }
    let split = split_elements(args);
    match cli::Cli::try_parse_from(&split) {
        Ok(parsed) => {
            note_split(&joined);
            parsed
        }
        // clap reports --help and --version as errors; print them as a successful parse would.
        Err(shown)
            if matches!(
                shown.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            note_split(&joined);
            shown.exit();
        }
        Err(_) => {
            let hint = format!(
                "hint: {} looks like several arguments passed as one; pass each separately",
                joined
                    .iter()
                    .map(|element| format!("{element:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            exit_with_parse_error(&error, Some(&hint));
        }
    }
}

/// Exits like clap does.
/// Usage errors print a JSON error line when stdout is not a terminal.
/// The line carries `hint` in the message.
/// At a terminal they print clap's text and then `hint`.
fn exit_with_parse_error(error: &clap::Error, hint: Option<&str>) -> ! {
    if error.use_stderr() && !std::io::stdout().is_terminal() {
        let mut message = error.render().to_string();
        if let Some(hint) = hint {
            message = format!("{}\n{hint}", message.trim_end());
        }
        core::output::report_error(&core::error::Error::usage(message.trim_end()));
        std::process::exit(i32::from(core::output::USAGE));
    }
    let Some(hint) = hint else { error.exit() };
    let _ = error.print();
    eprintln!("{hint}");
    std::process::exit(error.exit_code())
}

fn note_split(joined: &[String]) {
    for element in joined {
        eprintln!("agt: note: split {element:?} into separate arguments (zsh does not split $VAR)");
    }
}

/// Whether `arg` is a long flag with whitespace, and its first token has no `=`.
/// Values such as `"-x y"` after `--body` are not joined, and neither is `"--reply=Fixed now"`.
fn is_joined(arg: &OsString) -> bool {
    arg.to_str().is_some_and(|text| {
        let starts_with_long_flag = text
            .strip_prefix("--")
            .and_then(|rest| rest.chars().next())
            .is_some_and(|first| first.is_ascii_alphabetic());
        let first_token_is_bare = text
            .split_once(char::is_whitespace)
            .is_some_and(|(token, _)| !token.contains('='));
        starts_with_long_flag && first_token_is_bare
    })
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
    core::output::report_error(error);
    ExitCode::from(code)
}
