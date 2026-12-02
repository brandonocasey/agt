//! Each long flag in each command's `-h` output appears somewhere in `docs/reference.md`.
//! `--help`, `--version` and hidden flags are skipped.

use std::collections::BTreeMap;
use std::fs;

use crate::support::Env;
use crate::support::help::subcommand_names;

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

/// The long flag of each flag line in every heading block except `Commands:`: `--limit` from
/// `      --limit <N>  ...` and `--directory` from `  -C, --directory <DIR>  ...`. An optional value,
/// `--draft[=<BOOL>]`, is cut at the `[`.
fn long_flags(help: &str) -> Vec<&str> {
    let mut in_flag_block = false;
    let mut flags = Vec::new();
    for line in help.lines() {
        if line.is_empty() {
            in_flag_block = false;
        } else if !line.starts_with(' ') && line.ends_with(':') {
            in_flag_block = !matches!(line, "Commands:" | "Usage:");
        } else if in_flag_block {
            let flag = line
                .split_whitespace()
                .take(2)
                .find(|word| word.starts_with("--"))
                .and_then(|word| word.split('[').next());
            flags.extend(flag.filter(|flag| !BUILT_IN_FLAGS.contains(flag)));
        }
    }
    flags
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
