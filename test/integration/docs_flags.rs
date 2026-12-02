//! Every long flag `agt` accepts appears in `docs/reference.md`. The command tree is read from the
//! short `--help` output of the binary, one subcommand at a time.

use std::collections::BTreeMap;
use std::fs;

use crate::support::Env;

/// Flags clap adds to every command.
const BUILT_IN_FLAGS: [&str; 2] = ["--help", "--version"];

fn short_help(env: &Env, path: &[String]) -> String {
    let output = env
        .bin(&env.repo)
        .args(path)
        .arg("-h")
        .output()
        .expect("binary runs");
    assert!(output.status.success(), "agt {} -h failed", path.join(" "));
    String::from_utf8(output.stdout).unwrap()
}

/// The lines of the section that starts at `heading`, up to the next blank line.
fn section<'a>(help: &'a str, heading: &str) -> impl Iterator<Item = &'a str> {
    help.lines()
        .skip_while(move |line| *line != heading)
        .skip(1)
        .take_while(|line| !line.is_empty())
}

/// The first word of each `Commands:` line, without `help`.
fn subcommand_names(help: &str) -> Vec<&str> {
    section(help, "Commands:")
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| *name != "help")
        .collect()
}

/// The long flag of each `Options:` line: `--limit` from `      --limit <N>  ...` and `--directory`
/// from `  -C, --directory <DIR>  ...`. An optional value, `--draft[=<BOOL>]`, is cut at the `[`.
fn long_flags(help: &str) -> Vec<&str> {
    section(help, "Options:")
        .filter_map(|line| {
            line.split_whitespace()
                .take(2)
                .find(|word| word.starts_with("--"))
                .and_then(|word| word.split('[').next())
        })
        .filter(|flag| !BUILT_IN_FLAGS.contains(flag))
        .collect()
}

/// Maps each long flag to the first command that takes it.
fn collect_flags(env: &Env, path: &mut Vec<String>, flags: &mut BTreeMap<String, String>) {
    let help = short_help(env, path);
    for flag in long_flags(&help) {
        flags
            .entry(flag.to_owned())
            .or_insert_with(|| format!("agt {}", path.join(" ")));
    }
    for name in subcommand_names(&help) {
        path.push(name.to_owned());
        collect_flags(env, path, flags);
        path.pop();
    }
}

/// True when `text` holds `flag` and not only a longer flag that starts with it.
fn mentions(text: &str, flag: &str) -> bool {
    text.match_indices(flag).any(|(start, _)| {
        !text[start + flag.len()..]
            .starts_with(|next: char| next.is_ascii_alphanumeric() || next == '-')
    })
}

#[test]
fn every_long_flag_is_in_the_reference() {
    let env = Env::new();
    let mut flags = BTreeMap::new();
    collect_flags(&env, &mut Vec::new(), &mut flags);
    assert!(flags.len() > 100, "found only {} flags", flags.len());
    let reference = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/reference.md"))
        .expect("docs/reference.md");
    let missing: Vec<String> = flags
        .iter()
        .filter(|(flag, _)| !mentions(&reference, flag))
        .map(|(flag, command)| format!("{flag} ({command})"))
        .collect();
    assert!(
        missing.is_empty(),
        "flags missing from docs/reference.md:\n{}",
        missing.join("\n")
    );
}
