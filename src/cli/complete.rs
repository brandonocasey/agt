//! Shell completion of live values. `agt completions SHELL` prints the script clap makes from the
//! command tree plus a wrapper that, for the arguments in [`HOOKS`], asks `agt completions --list
//! KIND` for the branches, worktrees, issue keys, task ids, backup ids or review targets that
//! exist now.

use clap::ValueEnum;
use clap_complete::Shell;

use crate::core::error::Result;
use crate::git::Repo;

/// What a hooked argument completes to.
#[derive(Clone, Copy, ValueEnum)]
pub enum Kind {
    Branches,
    Worktrees,
    Issues,
    Tasks,
    Backups,
    Targets,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Branches => "branches",
            Self::Worktrees => "worktrees",
            Self::Issues => "issues",
            Self::Tasks => "tasks",
            Self::Backups => "backups",
            Self::Targets => "targets",
        }
    }

    /// The values that exist now, one per line, sorted. Reads local state only.
    pub fn values(self) -> Result<Vec<String>> {
        let mut values = match self {
            Self::Branches => Repo::discover()?
                .git(&["for-each-ref", "--format=%(refname:short)", "refs/heads"])?
                .lines()
                .map(str::to_owned)
                .collect(),
            Self::Worktrees => {
                let repo = Repo::discover()?;
                let linked = repo.worktrees()?.into_iter().skip(1);
                linked.filter_map(|entry| entry.branch).collect()
            }
            Self::Issues => crate::issue::keys()?,
            Self::Tasks => crate::task::ids()?,
            Self::Backups => crate::worktree::backup_ids()?,
            Self::Targets => crate::review::commands::target_keys()?,
        };
        values.sort();
        values.dedup();
        Ok(values)
    }
}

/// Where a completion is hooked: the first positional of the command `path`, or the value of
/// `flag` on any command that starts with `path`.
struct Hook {
    path: &'static [&'static str],
    flag: Option<&'static str>,
    kind: Kind,
}

const fn positional(path: &'static [&'static str], kind: Kind) -> Hook {
    Hook {
        path,
        flag: None,
        kind,
    }
}

const fn flag(path: &'static [&'static str], flag: &'static str, kind: Kind) -> Hook {
    Hook {
        path,
        flag: Some(flag),
        kind,
    }
}

const HOOKS: &[Hook] = &[
    positional(&["branch", "check"], Kind::Branches),
    positional(&["worktree", "prepare"], Kind::Worktrees),
    positional(&["worktree", "port"], Kind::Worktrees),
    positional(&["worktree", "delete"], Kind::Worktrees),
    positional(&["worktree", "trust"], Kind::Worktrees),
    positional(&["worktree", "restore"], Kind::Backups),
    positional(&["worktree", "backups", "show"], Kind::Backups),
    positional(&["worktree", "backups", "delete"], Kind::Backups),
    positional(&["issue", "show"], Kind::Issues),
    positional(&["issue", "edit"], Kind::Issues),
    positional(&["issue", "close"], Kind::Issues),
    positional(&["issue", "reopen"], Kind::Issues),
    positional(&["issue", "comment"], Kind::Issues),
    positional(&["issue", "link"], Kind::Issues),
    positional(&["issue", "delete"], Kind::Issues),
    positional(&["task", "show"], Kind::Tasks),
    positional(&["task", "edit"], Kind::Tasks),
    positional(&["task", "delete"], Kind::Tasks),
    flag(&["review"], "target", Kind::Targets),
    flag(&["qa"], "target", Kind::Targets),
    flag(&["status"], "target", Kind::Targets),
];

/// The wrapper that adds the hooks to the script of `shell`; empty for a shell without one.
pub fn wrapper(shell: Shell) -> String {
    match shell {
        Shell::Bash => bash(),
        Shell::Zsh => zsh(),
        Shell::Fish => fish(),
        _ => String::new(),
    }
}

/// The hooked positionals of `kind`, as the `case` patterns `"issue show"|"issue edit"`.
fn patterns(kind: Kind) -> String {
    HOOKS
        .iter()
        .filter(|hook| hook.flag.is_none() && hook.kind.name() == kind.name())
        .map(|hook| format!("\"{}\"", hook.path.join(" ")))
        .collect::<Vec<_>>()
        .join("|")
}

const KINDS: [Kind; 5] = [
    Kind::Branches,
    Kind::Worktrees,
    Kind::Issues,
    Kind::Tasks,
    Kind::Backups,
];

/// The `case` arms that pick the kind for the words typed so far.
fn arms(indent: &str) -> String {
    KINDS
        .iter()
        .map(|kind| format!("{indent}{}) kind={};;\n", patterns(*kind), kind.name()))
        .collect()
}

/// The flag hooks as `(flag, first words joined with |, kind)`.
fn flag_hooks() -> Vec<(&'static str, String, &'static str)> {
    HOOKS
        .iter()
        .filter_map(|hook| Some((hook.flag?, hook.path.join("|"), hook.kind.name())))
        .collect()
}

fn bash() -> String {
    let flags: String = flag_hooks()
        .iter()
        .map(|(flag, first, kind)| {
            format!("        --{flag}) case \"${{path%% *}}\" in {first}) kind={kind};; esac;;\n")
        })
        .collect();
    format!(
        r#"
_agt_live() {{
    local cur=${{COMP_WORDS[COMP_CWORD]}} prev=${{COMP_WORDS[COMP_CWORD-1]}} path="" word kind="" i
    for ((i = 1; i < COMP_CWORD; i++)); do
        word=${{COMP_WORDS[i]}}
        [[ $word == -* ]] || path+=${{path:+ }}$word
    done
    case "$prev" in
{flags}    esac
    if [[ -z $kind && $cur != -* ]]; then
        case "$path" in
{arms}        esac
    fi
    if [[ -n $kind ]]; then
        COMPREPLY=($(compgen -W "$(agt completions --list "$kind" 2>/dev/null)" -- "$cur"))
        return 0
    fi
    _agt "$@"
}}
complete -F _agt_live -o nosort -o bashdefault -o default agt
"#,
        arms = arms("            ")
    )
}

fn zsh() -> String {
    let flags: String = flag_hooks()
        .iter()
        .map(|(flag, first, kind)| {
            format!(
                "    [[ $words[CURRENT-1] == --{flag} && $path[1] == ({first}) ]] && kind={kind}\n"
            )
        })
        .collect();
    format!(
        r#"
_agt_live() {{
    local -a path values
    local word kind=""
    for word in ${{words[2,CURRENT-1]}}; do
        [[ $word == -* ]] || path+=($word)
    done
{flags}    if [[ -z $kind && $words[CURRENT] != -* ]]; then
        case "${{(j: :)path}}" in
{arms}        esac
    fi
    if [[ -n $kind ]]; then
        values=(${{(f)"$(agt completions --list $kind 2>/dev/null)"}})
        compadd -a values
        return
    fi
    _agt "$@"
}}
compdef _agt_live agt
"#,
        arms = arms("            ")
    )
}

fn fish() -> String {
    let mut text = String::from(
        r#"
function __agt_live_path
    set -l words (commandline -opc)
    set -e words[1]
    for word in $words
        string match -q -- '-*' $word; or echo $word
    end
end
function __agt_live_at
    set -l path (__agt_live_path)
    test "$path" = "$argv"
end
function __agt_live_in
    set -l path (__agt_live_path)
    contains -- "$path[1]" $argv
end
"#,
    );
    for hook in HOOKS {
        let values = format!(
            "'(agt completions --list {} 2>/dev/null)'",
            hook.kind.name()
        );
        match hook.flag {
            None => text.push_str(&format!(
                "complete -c agt -n '__agt_live_at {}' -f -a {values}\n",
                hook.path.join(" ")
            )),
            Some(flag) => text.push_str(&format!(
                "complete -c agt -n '__agt_live_in {}' -l {flag} -x -a {values}\n",
                hook.path.join(" ")
            )),
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::command;

    /// Whether `path` names a command of the tree, and when `flag` is given it takes that option.
    fn exists(path: &[&str], flag: Option<&str>) -> bool {
        let mut node = command();
        node.build();
        for name in path {
            let Some(next) = node.find_subcommand(name).cloned() else {
                return false;
            };
            node = next;
        }
        flag.is_none_or(|flag| node.get_arguments().any(|arg| arg.get_long() == Some(flag)))
    }

    #[test]
    fn every_hook_names_a_command_of_the_tree() {
        for hook in HOOKS {
            assert!(
                exists(hook.path, hook.flag),
                "{:?} {:?}",
                hook.path,
                hook.flag
            );
        }
    }
}
