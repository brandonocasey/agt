//! The parts of `--help` that every command shares: one example, the exit codes, and the global
//! flags a command does not use.

use clap::{Arg, Command};

/// Exit codes that every command has: usage mistakes and runtime errors.
const BASE: &str = "0 ok, 2 bad command line, 6 error";

/// One example per command (a hybrid command, such as `cleanup`, has its own). The command path
/// is the key, without `agt`.
const EXAMPLES: &[(&str, &str)] = &[
    (
        "review run start",
        "agt review run start --reviewers reviewers.json",
    ),
    ("review run end", "agt review run end --usage usage.json"),
    (
        "review pass start",
        "agt review pass start --kind full --reviewers reviewers.json",
    ),
    ("review pass abort", "agt review pass abort --run rv-7k2m"),
    (
        "review pass end",
        "agt review pass end --pass rv-7k2m.c1p0 --findings findings.json",
    ),
    (
        "review finding kill",
        "agt review finding kill rv-7k2m.c1p0.f1 --reason 'not reproducible'",
    ),
    (
        "review comment",
        "agt review comment --body 'Needs a test' --path src/lib.rs --line 12",
    ),
    (
        "review reply",
        "agt review reply h1 --body 'Fixed in abc1234'",
    ),
    (
        "review edit",
        "agt review edit h1/c1 --body 'Needs two tests'",
    ),
    ("review delete", "agt review delete h1/c1 --yes"),
    ("review resolve", "agt review resolve h1 --fixed abc1234"),
    (
        "review setup",
        "agt review setup 12 --packet-dir /tmp/review --skip-reviewed",
    ),
    (
        "review packet",
        "agt review packet main...HEAD --output packet.md",
    ),
    ("review list", "agt review list --open --limit 20"),
    ("review show", "agt review show h1"),
    ("review status", "agt review status"),
    ("review sync", "agt review sync --pr 12"),
    ("review approve", "agt review approve --dry-run"),
    ("review publish", "agt review publish --dry-run"),
    ("qa run start", "agt qa run start --env os=macos"),
    ("qa run end", "agt qa run end"),
    (
        "qa check",
        "agt qa check --name 'login with an expired password' --outcome pass",
    ),
    (
        "qa finding",
        "agt qa finding --check qa-7k2m.k1 --type bug --body 'No error shown'",
    ),
    (
        "qa comment",
        "agt qa comment --body 'Sidebar flickers on resize'",
    ),
    ("qa reply", "agt qa reply h1 --body 'Reproduced on Safari'"),
    (
        "qa edit",
        "agt qa edit h1/c1 --body 'Reproduced on Safari 19'",
    ),
    ("qa delete", "agt qa delete h1/c1 --yes"),
    ("qa resolve", "agt qa resolve h1 --fixed abc1234"),
    ("qa sync", "agt qa sync --dry-run"),
    ("qa list", "agt qa list --open --limit 20"),
    ("qa show", "agt qa show qa-7k2m"),
    ("qa status", "agt qa status"),
    ("qa approve", "agt qa approve"),
    ("qa publish", "agt qa publish --dry-run"),
    ("status", "agt status --all --limit 10"),
    (
        "task create",
        "agt task create fix-login --objective 'Fix the expired-password login'",
    ),
    (
        "task list",
        "agt task list --status active,blocked --limit 10",
    ),
    ("task delete", "agt task delete fix-login --yes"),
    ("task show", "agt task show fix-login"),
    (
        "task edit",
        "agt task edit fix-login --revision 1 --status complete",
    ),
    ("branch check", "agt branch check feat/login"),
    ("check run", "agt check run --name tests -- cargo test"),
    ("check list", "agt check list --name tests"),
    ("check status", "agt check status"),
    ("check clear", "agt check clear --name tests --yes"),
    ("ci failures", "agt ci failures 123"),
    ("ci wait", "agt ci wait 123"),
    ("ci watch", "agt ci watch 123 --on comment,review"),
    ("ci log", "agt ci log 456 --tail 50"),
    ("ci retry", "agt ci retry 456"),
    ("issue sync", "agt issue sync"),
    ("issue list", "agt issue list --state all --limit 20"),
    ("issue show", "agt issue show '#12'"),
    ("issue status", "agt issue status"),
    ("issue link", "agt issue link '#12' --pr 34"),
    (
        "issue comment",
        "agt issue comment '#12' --body 'Fixed in the next release'",
    ),
    (
        "issue create",
        "agt issue create --title 'Login fails' --add-label bug,ui",
    ),
    ("issue edit", "agt issue edit '#12' --state closed"),
    ("issue close", "agt issue close '#12' --reason not-planned"),
    ("issue reopen", "agt issue reopen '#12'"),
    ("issue delete", "agt issue delete local-ab12cd"),
    ("issue push", "agt issue push --dry-run"),
    ("cleanup", "agt cleanup --kind reviews,issues"),
    ("cleanup count", "agt cleanup count"),
    ("schema", "agt schema pr list"),
    ("config show", "agt config show --pick count"),
    ("config check", "agt config check"),
    ("pr show", "agt pr show 123"),
    ("pr list", "agt pr list --state closed --limit 20"),
    ("pr create", "agt pr create --title 'Fix login' --draft"),
    ("pr edit", "agt pr edit 123 --add-label bug,ui"),
    ("pr close", "agt pr close 123 --dry-run"),
    ("pr reopen", "agt pr reopen 123"),
    (
        "pr comment",
        "agt pr comment 123 --body 'Rebased onto main'",
    ),
    ("pr ready", "agt pr ready 123"),
    ("pr upload", "agt pr upload screenshot.png"),
    ("pr merge", "agt pr merge 123 --sha 3aa6857 --method squash"),
    ("pr auto-merge", "agt pr auto-merge off 123"),
    (
        "sessions report",
        "agt sessions report --days 7 --sections cost --by project",
    ),
    (
        "sessions search",
        "agt sessions search 'agt wait' --limit 5",
    ),
    (
        "sessions show",
        "agt sessions show 0f3c9a1e-5b7d-4e21-9a6c-2d4f8b1c7e90",
    ),
    ("sessions coverage", "agt sessions coverage"),
    ("ps", "agt ps --watch --until blocked --timeout 10m"),
    (
        "worktree create",
        "agt worktree create feat/login --prepare",
    ),
    ("worktree prepare", "agt worktree prepare feat/login --wait"),
    ("worktree port", "agt worktree port feat/login --env"),
    ("worktree list", "agt worktree list --merged --limit 10"),
    ("worktree delete", "agt worktree delete feat/login --yes"),
    ("worktree restore", "agt worktree restore a1b2c3d4"),
    ("worktree trust", "agt worktree trust"),
    ("worktree trust list", "agt worktree trust list"),
    (
        "worktree trust remove",
        "agt worktree trust remove feat/login",
    ),
    ("worktree backups", "agt worktree backups list"),
    (
        "worktree backups list",
        "agt worktree backups list --limit 10",
    ),
    (
        "worktree backups show",
        "agt worktree backups show a1b2c3d4",
    ),
    (
        "worktree backups delete",
        "agt worktree backups delete a1b2c3d4 --yes",
    ),
    ("secrets", "agt secrets --staged"),
    ("doctor", "agt doctor --fix"),
    ("wait", "agt wait --exists out/done --timeout 120"),
    ("completions", "source <(agt completions zsh)"),
];

/// Exit codes of commands that have more than `BASE`.
const CODES: &[(&str, &str)] = &[
    (
        "branch check",
        "0 ok, 4 not pushed, 5 merge conflicts, 6 error",
    ),
    (
        "check run",
        "the status of the command it ran, 6 an agt error",
    ),
    ("secrets", "0 clean, 1 a match, 2 bad command line, 6 error"),
    (
        "doctor",
        "0 ok, warnings only or a `--fix` plan, 1 a check failed, 6 error or a fix that could not write",
    ),
    (
        "ps",
        "0 ok or an `--until` match, 2 bad command line, 3 `--watch` timed out, 6 error",
    ),
    ("wait", "0 done, 2 bad command line, 3 timeout, 6 error"),
    (
        "pr merge",
        "0 merged or planned, 2 bad command line, 3 a gate of --auto still fails, 6 error",
    ),
    (
        "pr auto-merge",
        "0 ok, 2 bad command line, 3 a gate of `on --local` still fails, 6 error",
    ),
    (
        "worktree prepare",
        "0 ok, 2 bad command line, 3 `--wait` timed out, 6 a step failed",
    ),
];

/// Commands whose own flags run something, though they also have subcommands.
const HYBRIDS: &[&str] = &["cleanup", "worktree trust", "worktree backups"];

/// The global flags a command prints nothing for, hidden from its help: each pair is the
/// command path prefix and the flag ids. A flag stays accepted.
const UNUSED: &[(&str, &[&str])] = &[
    ("completions", &["given", "pick", "format", "json"]),
    ("wait", &["given", "pick"]),
    ("ci log", &["pick"]),
    ("cleanup count", &["given", "pick"]),
    ("secrets", &["given"]),
    ("check", &["given"]),
    ("task", &["given"]),
    ("ps", &["given"]),
    ("sessions", &["given"]),
    ("worktree list", &["given"]),
    ("worktree port", &["given"]),
    ("worktree trust", &["given"]),
    ("worktree backups", &["given"]),
    ("review sync", &["target", "range", "default_branch"]),
    ("review packet", &["target", "range", "default_branch"]),
    ("review setup", &["target", "range", "default_branch"]),
    ("qa sync", &["target", "range", "default_branch"]),
];

/// The leaf commands that print a text form for `--format` and `--json`. Every other leaf always
/// prints JSON (or text) and has both hidden.
const FORMAT_AWARE: &[&str] = &[
    "doctor",
    "secrets",
    "ps",
    "sessions report",
    "status",
    "review status",
    "review list",
    "qa status",
    "qa list",
];

/// `command` with an example and exit codes on every leaf, and the unused global flags hidden.
pub fn finish(command: Command) -> Command {
    walk(command, &mut Vec::new(), &[])
}

/// Walks the tree before clap builds it (clap's own `mut_arg` is unsafe on a built command).
/// `globals` are the global flags of the parents: a command hides one by declaring its own
/// hidden copy, which clap then keeps instead of propagating the parent's.
fn walk(command: Command, path: &mut Vec<String>, globals: &[Arg]) -> Command {
    let mut globals = globals.to_vec();
    globals.extend(
        command
            .get_arguments()
            .filter(|arg| arg.is_global_set())
            .cloned(),
    );
    let names: Vec<String> = command
        .get_subcommands()
        .map(|sub| sub.get_name().to_owned())
        .filter(|name| name != "help")
        .collect();
    let mut command = command;
    for name in names {
        path.push(name.clone());
        command = command.mut_subcommand(&name, |sub| walk(sub, path, &globals));
        path.pop();
    }
    let key = path.join(" ");
    let leaf = command
        .get_subcommands()
        .all(|sub| sub.get_name() == "help");
    if !key.is_empty() && (leaf || HYBRIDS.contains(&key.as_str())) {
        command = explain(command, &key);
    }
    hide_unused(command, &key, &globals)
}

fn explain(command: Command, key: &str) -> Command {
    let existing = command
        .get_after_long_help()
        .or_else(|| command.get_after_help())
        .map(ToString::to_string)
        .unwrap_or_default();
    let mut text = existing.clone();
    if !text.contains("Examples:")
        && let Some((_, example)) = EXAMPLES.iter().find(|(path, _)| *path == key)
    {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&format!("Examples:\n  {example}"));
    }
    let described = command
        .get_long_about()
        .is_some_and(|about| about.to_string().contains("Exit codes"));
    if !described && !text.contains("Exit codes") {
        let codes = CODES
            .iter()
            .find(|(path, _)| *path == key)
            .map_or(BASE, |(_, codes)| codes);
        text.push_str(&format!("\n\nExit codes: {codes}."));
    }
    if text == existing {
        return command;
    }
    command.after_long_help(text.trim_start().to_owned())
}

fn hide_unused(command: Command, key: &str, globals: &[Arg]) -> Command {
    let mut command = command;
    let leaf = command
        .get_subcommands()
        .all(|sub| sub.get_name() == "help");
    let ignores_format = leaf && !key.is_empty() && !FORMAT_AWARE.contains(&key);
    let hidden_format: &[&str] = if ignores_format {
        &["format", "json"]
    } else {
        &[]
    };
    let unused = UNUSED
        .iter()
        .filter(|(prefix, _)| key == *prefix || key.starts_with(&format!("{prefix} ")))
        .flat_map(|(_, ids)| ids.iter())
        .chain(hidden_format);
    for id in unused {
        let declared = command.get_arguments().any(|arg| arg.get_id() == *id);
        if let Some(arg) = globals.iter().find(|arg| arg.get_id() == *id)
            && !declared
        {
            command = command.arg(arg.clone().hide(true));
        }
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn each(command: &Command, path: &mut Vec<String>, visit: &mut dyn FnMut(&Command, &str)) {
        visit(command, &path.join(" "));
        for sub in command
            .get_subcommands()
            .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
        {
            path.push(sub.get_name().to_owned());
            each(sub, path, visit);
            path.pop();
        }
    }

    #[test]
    fn every_command_has_an_example_and_exit_codes() {
        let command = crate::cli::command();
        let mut missing = Vec::new();
        each(&command, &mut Vec::new(), &mut |found, key| {
            let leaf = found.get_subcommands().all(|sub| sub.get_name() == "help");
            if key.is_empty() || !(leaf || HYBRIDS.contains(&key)) {
                return;
            }
            let help = found.clone().render_long_help().to_string();
            if !help.contains("Examples:") || !help.contains("Exit codes") {
                missing.push(key.to_owned());
            }
        });
        assert!(missing.is_empty(), "no example or exit codes: {missing:?}");
    }

    #[test]
    fn every_flag_and_argument_has_help_text() {
        let command = crate::cli::command();
        let mut missing = Vec::new();
        each(&command, &mut Vec::new(), &mut |found, key| {
            for arg in found.get_arguments() {
                let id = arg.get_id().as_str();
                if arg.is_hide_set() || matches!(id, "help" | "version") {
                    continue;
                }
                if arg.get_help().is_none() && arg.get_long_help().is_none() {
                    missing.push(format!("{key}: {id}"));
                }
            }
        });
        assert!(missing.is_empty(), "no help text: {missing:?}");
    }

    #[test]
    fn unused_flags_are_hidden_where_they_do_nothing() {
        let command = crate::cli::command();
        let wait = command.find_subcommand("wait").expect("wait");
        let hidden = |id: &str| {
            wait.get_arguments()
                .any(|arg| arg.get_id() == id && arg.is_hide_set())
        };
        assert!(hidden("given"));
        let sync = command
            .find_subcommand("review")
            .and_then(|review| review.find_subcommand("sync"))
            .expect("review sync");
        assert!(
            sync.get_arguments()
                .any(|arg| arg.get_id() == "range" && arg.is_hide_set())
        );
    }
}
