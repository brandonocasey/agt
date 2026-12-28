# Command reference

Use this page to look up commands, defaults, storage, and integration behavior.
For the project’s purpose, read the [overview](../README.md).
For installation and a local example, follow [Getting started](getting-started.md).

## On this page

- [Output and errors](#output-and-errors), [global flags](#global-flags) and [configuration and environment](#configuration-and-environment)
- Review: [targets](#targets), [commands](#commands), [review packet](#review-packet), [review setup](#review-setup), [coverage](#reviewed-counting-and-pruning-rules), [sync](#sync), [publish](#publish), [store](#store), [finding input](#finding-input)
- [QA](#qa): checks, QA findings and the QA approval
- [Issues](#issues) and [tasks](#tasks)
- [Worktrees](#worktrees) and [branch checks](#branch)
- [Pull and merge requests](#pr) and [CI](#ci) (`wait`, `failures`, `log` and `retry`)
- [Offline](#offline) and [Forgejo and Gitea](#forgejo-and-gitea)
- [Sessions](#sessions) and [running agents](#ps)
- [Secrets](#secrets), [check](#check), [wait](#wait), [schema](#schema), [doctor](#doctor), and [cleanup](#cleanup)
- [Compatibility](#compatibility) and [testing](#testing)

## Compatibility

Git 2.31 or newer must be on `PATH`. Git 2.38 or newer supports the full
review coverage checks; older versions count every merge commit as unreviewed.
Repositories with SHA-1 or SHA-256 object IDs both work.

Up to 0.4.0, the binary was `agent-review`; its commands lacked the `review` prefix.
Its stores remain readable. Posted comment markers retain the `agent-review` name.

A `v*` tag publishes release archives through the [release workflow](../.github/workflows/release.yml). The tagged commit needs a passing `ci` run on `main` first.

## Output and errors

Piped output is compact JSON for each command with a JSON form.
A terminal gets a table or text from `doctor`, `secrets`, `ps`, `sessions report`, `status`, `review status` and `qa status`.
Other commands print indented JSON, including `review list` and `qa list` unless you pass `--format table` or `text`.
`wait`, `cleanup count`, `ci log`, `completions` and `worktree port --env` print text even when piped.
`--format json|table|text` forces the form, and `--json` is the same as `--format json`.
Both go before or after the subcommand.

`table` and `text` differ only for a command with both.
A command with no text form always prints JSON and ignores them.
Commands with a text form: `ps`, `doctor`, `secrets`, `status`, `sessions report`, `review list`, `review status`, `qa status` and `worktree port` (`--env`).
`review list --format text`, also spelled `prompt`, prints the agent prompt.

`sessions report` in JSON mode prints the cost rows as JSON.
With several sections it prints an object of section name to those rows.
A section with no JSON form yet appears as its table text.
A single section other than cost prints that object too, such as `{"tools": "<text>"}`.
Timestamps are RFC 3339 in UTC with seconds, such as `2026-10-16T12:00:00Z`.
Every time key ends in `_at`, and a missing time is `null`.
Task records use `recorded_at`; backup and prune records use `created_at`.
Sessions use `created_at`, issue errors use `failed_at` and events use `occurred_at`.
Each `status --all` entry in `targets` has `number`, the PR or MR number.

### Lists, names and arguments

Every list command prints `{"count": N, "<plural>": [...]}`.
`count` is the number of rows printed.
The plurals are `tasks`, `prs`, `issues`, `threads`, `worktrees`, `backups`, `trusted` and `agents`.
Three more: `findings` (`secrets`), `results` (`sessions search`) and `targets` (`status --all`).

Each list command takes `--limit N`, a whole number of at least 1.
`pr list` takes 1 to 100.
`sessions search` takes 1 to 1000.
On `ci failures`, `--limit` is the number of pipelines to compare.

A flag with several values repeats, and some also take commas.
Comma splitting works only where a value cannot hold a comma.
These flags take commas or repeats: `--kind`, `--checks`, `--sections`, `--by`, `--on` and `--until`.
So do `--only` of `review publish`, `--cover`, and the label and assignee flags.
Free-text flags take repeats only: `--job`, `--env`, `--evidence` and `--root`.
So `--job 'test (a, b)'` is one job and `--env browsers=a,b` keeps `a,b`.
An empty item, as in `a,,b`, `a,` or `''`, is a usage error that names the flag.
`--kind reviews,issues` and `--kind reviews --kind issues` are the same.

A PR or MR has the key `number` everywhere.
A command argument that names one is `<PR>`: `12`, `#12`, `!12` or its URL.
A bare number is a PR or MR.
A pipeline needs its URL or `pipeline:123`.

The one exception is `ci log` and `ci retry`, which only act on jobs.
There a bare number is a job, and `job:123` means the same.
`ci retry pipeline:123` retries a GitLab pipeline.

The verbs are `show`, `edit` and `delete`.
The old verbs still work but are hidden from help.
They are `pr view`, `pr update`, `task update`, `issue discard`,
`worktree remove` and `worktree backups rm`.
Hidden aliases: `cleanup --only` for `--kind`, `cleanup --count` for `cleanup count`, `ci retry --all` for `--all-jobs`.
They also include `worktree trust --list` and `--remove`, and `worktree backups ID`.
`worktree backups ID` prints `{count, backups}`; `backups show ID` prints the record.

`--tracker` takes a git remote name or a tracker key.
`--remote` is the same flag.
`--body` is the canonical text flag.
A positional text, as in `issue comment`, still works.

`--base` names a branch on `pr create`, `pr edit` and `branch check`.
It is the PR target branch, or the branch `branch check` compares with.
On `worktree create` it is the old name of `--from`, a commit.
On `review pass start` it is the old name of `--since`, a commit.

Two flags name a commit and mean different things.
`--sha` on `pr merge` and `pr auto-merge` guards the merge.
The PR head must still be that commit.
`--head` on `review` and `status` is the commit that was reviewed or is reported.

`--commit` on `review comment` and `@SHA` in `ci` targets keep their own meanings.
A worktree argument is its branch or its path.
A branch checked out in a worktree wins over a directory of the same name.
A command with modes uses subcommands, such as `worktree trust list` and `worktree backups show`.
So do `worktree trust remove`, `worktree backups list`, `cleanup count` and `sessions show`.

Every leaf command has an example and its exit codes in `--help`.
A global flag that does nothing for a command is hidden from its help.
`--format` and `--json` show only on commands with a table or text form.
`--full` shows on every command, including ones that print the same text with it; see Short output and `--full`.
`--pick` is hidden on commands with no JSON output, such as `completions`, `ci log` and `cleanup count`.

### Short output and `--full`

Most commands print short output: counts, ids, titles, states and one-line summaries.
The global `--full` flag prints the long text whole: bodies, request arguments, logs and stored records.
`agt schema` lists `needs_full` marks with or without the flag.

A text that short output cuts becomes its first non-empty line.
A line over 100 characters is cut to 99 and ends in `…`.
A line that fits has no mark.
The sibling `<field>_chars` gives the length of the whole text.
For a list of texts, it totals every string's length, cut or not.
Short output leaves some fields out, such as the list of tests a finding ran.
A JSON object that left out or cut anything has `"trimmed": true` at the top.
Field paths do not change, so `--pick thread.id` works in both forms.
A `--pick` of a path that short output left out fails with an error that names `--full`.
A `--pick` of a cut text prints the summary.
It notes on stderr that `--full` prints the whole text.
`agt schema <command>` marks each field that needs `--full` with `needs_full`.
`dropped` is a field left out, and `cut` is a text cut to a summary.

These commands print the long text without `--full`:

- `issue show`, `review show`, `qa show`, `qa check`, `task show`
- `ci log`, `config show`
- `sessions search`, `sessions show`, `sessions report`
- `review list --format text|prompt` and `qa list --format text`

A `--dry-run` shows the requests it would send, and prints them in either form.
The dry runs of `issue push` and `issue sync` are the exception; the table lists them.

These need `--full` for the whole text:

| Command | Short output |
| --- | --- |
| `review comment`, `reply`, `edit`, `resolve`, `qa comment`, `reply`, `edit`, `resolve`, `qa finding` | the thread with comment bodies and finding evidence cut and the test list left out |
| `review list` | comment bodies and finding evidence cut, killed findings' scenario and evidence cut, test lists left out |
| `qa list` (JSON) | thread bodies cut, and each check's steps, evidence and note cut |
| `review pass end`, `review finding kill` | the killed findings with scenario and evidence cut |
| `qa run end`, `qa status`, `review status`, `status` | QA checks with steps, evidence and notes cut |
| `task create`, `task edit` | objective, next step, boundary, corrections and check results cut, check inputs left out |
| `task list`, `task delete` | `objective` cut |
| `ci watch` | `body` of comment and review events, and `from` and `to` of body events, cut; `agt schema ci watch` marks all three for every event |
| `issue push --dry-run`, `issue sync --dry-run` | each write with `issue`, `kind` and `title`; `args` and `body` left out |
| `worktree backups show` | `file_mode_count` and `deleted_count` in place of `file_modes` and `deleted` |

`review status`, `qa status` and `status` print every commit and run only with `--full`.
The nested `status` of `review run end` and `qa run end` omits them, even with `--full`.
A plan printed without `--yes`, such as `task delete` and `review finding kill`, is cut the same way.

### Confirm and preview

A destructive command prints a plan and exits 0 until you pass `--yes`.
The plan is JSON with `"plan": true`, what would go, and a `next` line that names `--yes`.
Nothing changes without `--yes`.
This holds for `review delete`, `qa delete`, `review pass abort`, `review finding kill`, `issue delete`, `worktree trust remove`, `worktree delete` and `worktree backups delete`.
`cleanup` also changes nothing without `--yes`, but its plan differs.
It sets `"dry_run": true` and lists its categories under `"plan"`.
`review delete` kept `--force` as a hidden alias of `--yes`.

A command that sends a request to a forge takes `--dry-run`.
It prints the requests it would send and sends nothing.
The output is `{"dry_run": true, "writes": [{"call", "input"}]}`, the shape of `review publish --dry-run`.
`call` is the `gh`, `glab` or `tea` argument list.
The three sync commands nest their writes instead.

Reads still run, so a dry run needs a login and a network.
Checks that a send would make still apply, and a refusal exits 6 as it would without the flag.
A tracker whose `push` is `off` may still be previewed.

The commands are `pr create`, `pr edit`, `pr upload`, `pr merge`, `pr auto-merge`, `ci retry`, `issue sync`, `review sync`, `qa sync` and `review approve`.
Add `--dry-run` to `review publish`, `qa publish`, `issue push` and `review pass start` as before.
`pr --local` takes no `--dry-run`; it sends no request.
`issue create`, `issue edit`, `issue comment` and the publish at the end of a run take none.
They only queue local changes.

A forge may need a reply to go on, so a dry run lists the requests up to the first one that does.
`pr auto-merge` records no paused method during a dry run.

`issue sync --dry-run` and `review sync --dry-run` pull nothing and write no local record.
They print what the push half would send, as `issue push --dry-run` and `review publish --dry-run` do.

`issue sync --dry-run` prints `{"dry_run": true, "push": {"dry_run": true, "trackers": [...]}}`.
Each tracker holds `tracker` and `writes`, and each write has `issue`, `kind` and `title`.
With `--full` a write also has `args` and `body`.

`review sync --dry-run` and `qa sync --dry-run` print `{"dry_run": true, "synced": [], "push": {"published": [...], "kept_local": false}}`.
Each `published` entry is the `review publish --dry-run` output for one target.
With `--pr` or `--target`, a dry run finds the review as the real sync does.
It reads the PR or MR from the forge and writes nothing.
A missing PR or an unknown target fails as it does without the flag.

### Exit status

One table for every command:

| Status | Meaning |
| --- | --- |
| 0 | ok (`doctor` with only warnings, or a `doctor --fix` plan, is 0) |
| 1 | a negative result: `ci` needs action, `secrets` found something, `doctor` has a failed check |
| 2 | usage: an argument error clap rejects, or any command line agt finds wrong itself (a missing or conflicting flag, a value of the wrong form, nothing to change, tracker selection); errors about state exit 6 |
| 3 | timeout: `wait`, `ci`, `ps --watch`, `pr --auto` or `worktree prepare --wait` ran past its limit |
| 4 | `branch check`: the branch is not pushed |
| 5 | `branch check`: merging the branch conflicts |
| 6 | a runtime error: a failed call, a missing thing, a refusal; also a failed `--pick`, a failed `worktree` step and a `doctor --fix` write that failed |
| 130, 143 | `ci wait` and `ci watch` after SIGINT or SIGTERM |

`agt check run` exits with the status of the command it ran.
Where one run has several results, the highest of 4, 5 and 6 wins in `branch check`.

### Errors

A terminal gets `agt: error: <message>` on stderr; a command line that clap refuses prints clap's own `error:` text there.
In JSON mode (stdout piped, or `--format json`) stderr carries one JSON line instead:

```json
{"error": {"kind": "not_found", "message": "thread rv-1 not found"}}
```

`kind` is one of `not_found`, `offline`, `refused`, `conflict`, `timeout`, `usage` or `other`.
The kind sets the status: `usage` exits 2, `timeout` 3, and the rest 6.
A usage error clap finds (an unknown flag) is a `usage` line too when stdout is not a terminal.

A missing thing reads `<thing> not found`, with ` in <place>` when a place is known.
`--pick` does not change the error line.
At a terminal it stays `agt: error: <message>`.

`AGT_TRACE=1` logs every `git`, `gh`, `glab` and `tea` call to stderr.
The line reads `agt: trace: <command> (<ms>ms, exit status: <code>)`, for instance `exit status: 0`.
A call killed by a signal reads `signal: <n>` in place of the exit status.
A call that cannot start gives the error text instead.
Long arguments are cut.

### Durations

These flags take a duration:

- `--timeout` and `--interval` of the waiting commands, below
- `ci wait` and `ci watch --max-interval`
- `ps --interval`
- `sessions report --gap`, the idle gap that counts as a cache gap

A duration is `90s`, `5m`, `1h` or plain seconds.
Fractions are allowed (`0.5`, `1.5m`).
A plain number is seconds, except for `sessions report --gap`, where it is minutes.
A duration over one year is refused.

A `--timeout` or `--interval` of zero is refused (exit 2).

### Waiting commands

Every command that waits takes `--timeout` and `--interval`.
Both use the same duration form.
A wait that passes its `--timeout` exits 3.
In JSON mode it prints one error line on stderr with kind `timeout`.

These are the defaults:

| Command | `--timeout` | `--interval` |
| --- | --- | --- |
| `wait` | 270s | 5s |
| `ci wait`, `ci watch` | 1h | 15s, doubling up to `--max-interval` (120s) |
| `worktree prepare --wait` | 270s | 1s |
| `ps --watch` | none; 270s with `--until` | 5s |
| `pr merge --auto --local`, `pr auto-merge on --local` | 270s | 5s |

The two flags on `pr` are refused without `--local`, as only a local auto-merge waits.
`worktree prepare` refuses them without `--wait`.
The code keeps these defaults in `src/core/waiting.rs`.

A reader that closes stdout early, such as `head`, ends the command quietly.
It prints no error.
Its exit status is that of its result, or 0 when it had none.

## Global flags

`--offline` blocks network access (see [Offline](#offline)).

`-C, --directory <DIR>` runs the command as if agt started in `DIR`, like `git -C`.
It goes before or after the subcommand.
A relative `DIR` is taken from the directory agt started in.
A missing `DIR` is an error.
Relative path arguments, such as the files of `agt secrets`, are taken from `DIR`.

`--pick <path>` prints one field of a JSON result instead of the whole document, so no `jq` is needed.
The path is dotted keys; a number picks an array item (`runs.0.id`), and `*` maps the rest of the path over an array (`issues.*.key` is the array of every key).
Several paths, comma separated (`--pick run,pass.id`), print one line each, in order.
It goes before or after the subcommand.
A string prints raw, a number or boolean as text, and an object or array as compact JSON.

A path that is not in the result still prints the whole result on stdout, so the id of what a write created is not lost.
Stderr names the path and, when the result is an object, its top-level keys.
A top-level array has no keys to name.
The exit status is 6. Do not retry such a write.
A `*` path fails when one item lacks the key.


`--pick` on a command that prints text (a table, a prompt, a message) prints nothing.
It says so on stderr and exits 6.
Pair it with `--format json` where the command has a JSON form.
Commands that stream lines print as they do without `--pick`.

```sh
R=$(agt qa run start --pick id)
agt review pass start --kind full --pick pass.id
```

On an unknown argument, agt splits each long-flag argument that holds whitespace.
zsh passes an unquoted `$VAR` as one argument, such as `"--directory /repo"`.
agt then parses again and notes each split on stderr, unless the split parse fails.

An argument whose first word has `=`, such as `"--reply=Fixed now"`, stays whole.
Arguments after `--` are never split.

After the `--` of `agt wait`, `-C` belongs to the command that `wait` runs.

Two guards protect the shell that called agt.
Each treats both the directory agt started in and `DIR` as the current directory:

- `agt worktree delete BRANCH|PATH` refuses a worktree that holds either one.
- `agt cleanup --kind worktrees` keeps a worktree that holds either one, and its branch.

## Configuration and environment

Configuration files live under `$XDG_CONFIG_HOME/agt/` (`~/.config/agt/` when
`XDG_CONFIG_HOME` is unset or relative). None is required.

| File | Keys and defaults | Described in |
| --- | --- | --- |
| `$XDG_CONFIG_HOME/agt/config.toml` | `[sync]` `pull = "manual"`, `push = "off"`, `max_age_secs = 300`, `remotes = "all"`; `[issues]` and `[pull_requests]` `pull`, `push` (unset: `[sync]`); `[[tracker]]` `host`, `repo`, `forge`, `remote`, `pull`, `push`, `enabled = true`, `issues`, `pull_requests`; `[worktree]` `roots` (unset: `~/Projects/*/*` and `~/projects/*/*`); `[worktree.hooks]` `create = []`, `remove = []` | [Issues](#issues), [worktrees](#worktrees) |
| `<main checkout>/.config/agt.toml` | The same keys, overriding the global file field by field (arrays replace); linked worktrees read the main checkout's file | [Issues](#issues) |
| `$XDG_CONFIG_HOME/agt/hosts.json` | Host name to `{"service": "github" \| "gitlab" \| "forgejo" \| "gitea"}` (the last two are one forge) | [Sync](#sync), [PR](#pr), [CI](#ci), [Cleanup](#cleanup) |
| `$XDG_CONFIG_HOME/agt/model-prices.json` | Optional; a `models` object of rates that replace the built-in ones per model | [Sessions](#sessions) |

Unknown keys and invalid values in the TOML files are errors that name the file and the key.

`agt config show` prints every value that either TOML file sets, as commands see it.
It prints `{count, settings, files}`, and a setting has `key`, `value` and `file`.
A key such as `tracker[0].host` names an entry of an array of tables.
A key that neither file sets has its default and is left out.

A `push` that the repository file sets below the global one shows the global file.
A terminal gets one `key = value  (file)` line per setting.
`--format json` forces JSON.

`agt config check` validates the global file and the repository file, then the two together.
It prints `{ok, files}`, and a file has `name`, `path`, `exists`, `ok` and `error`.
A missing file is valid.

The `error` names the file and the key or line.
It covers an unknown field, a removed key or a wrong type.

It exits 1 on a problem and 0 when every file is valid.
Neither command reads a forge or the network.

Environment variables agt reads, or sets for programs it runs:

| Variable | Used by | Meaning | Kind |
| --- | --- | --- | --- |
| `AGT_MODEL`, `AGT_EFFORT`, `AGT_HARNESS`, `AGT_HARNESS_VERSION`, `AGT_SESSION` | `review`, `qa` | The agent author's model, effort, harness, harness version and session when no flag or stored `--reviewer` gives them, except that `AGT_EFFORT`, `AGT_HARNESS_VERSION` and `AGT_SESSION` do not fill when `AGT_HARNESS` names a different harness than the resolved one (see [Commands](#commands)); with no flag and no default author, `AGT_MODEL` and `AGT_HARNESS` together make the agent author | user |
| `AGT_OFFLINE` | every command | Anything but empty, `0` or `false` acts as the root `--offline` flag, which every command that reaches a remote honours (see [Offline](#offline)) | user |
| `AGT_PRICES` | `sessions` | Price file to use instead of `model-prices.json`; it must exist | user |
| `AGT_LS_REMOTE_TIMEOUT` | `worktree`, `cleanup` | Seconds a remote check may take (default 10) | user |
| `AGT_HOOK`, `AGT_WORKTREE`, `AGT_MAIN_CHECKOUT`, `AGT_BRANCH` | `worktree` hooks | Set by agt for each hook command | set by agt |
| `AGT_NOW` | all | Unix seconds replacing the current time | test only |
| `AGT_SYNC_CAP_MS` | `review`, `issue` | Milliseconds replacing the 15-second auto-sync limit | test only |
| `AGT_ROLLUP_GRACE_SECS` | `ci wait` | Seconds replacing the 120-second grace for an empty rollup and for a required check that is missing while nothing runs | test only |
| `AGT_AUTO_MERGE_WAIT_SECS` | `pr --local` | Seconds replacing the 270-second auto-merge wait | test only |
| `AGT_GH_BIN`, `AGT_GLAB_BIN`, `AGT_TEA_BIN` | everything that calls a forge | Program to run instead of `gh`, `glab` or `tea` | test only |
| `AGT_GIT_BIN`, `AGT_MISE_BIN` | `doctor` | Program to run instead of `git` or `mise` for its version checks; other commands still run `git` | test only |
| `AGT_CLEANUP_TMP` | `cleanup` | Directory standing in for `/tmp` when looking for session scratch files and browser temp profiles | test only |
| `AGT_CLEANUP_PID` | `cleanup` | Limits the orphan-process sweep to this pid; `0` looks at none | test only |

## Targets

A target is one thing under review. Commands pick it like this:

- By default, the current branch. The target key is the branch plus its
  merge-base with the default branch (`origin/HEAD`, else local `main`,
  `master` or `init.defaultBranch`; override with `--default-branch <ref>`, which the
  target remembers as `default_branch`, so later commands on it need not repeat the flag).
  The target also stores the branch's reflog birth (time and sha of the oldest
  `refs/heads/<branch>` reflog entry, shared by linked worktrees). Lookup takes,
  in order: a target of this branch with the same reflog birth; the exact key;
  a target of this branch that shares a reviewed commit or patch-id with it
  (covers rebases and merges from the default branch when the reflog is
  missing); else a new target. So a rebase keeps the target even when every
  commit conflicts, and a branch deleted and created again (same name, same
  base) starts fresh. Two births in the same second at the same sha cannot be
  told apart. A branch name longer than 100 encoded characters is cut and
  followed by a hash of the full name, so keys stay within the store's limit.
- `--range <from>..<to>` reviews a range; `--range <rev>` reviews one commit.
  Each gets its own target.
- `--target <key>` uses a stored target by its key. A branch target's head is
  `HEAD` when that branch is checked out or when `HEAD` is detached on top of
  the local branch or the synced PR/MR head (a review worktree with fix commits,
  also after a force-push); else the local branch; else the synced PR/MR head.
  An unrelated `HEAD` never stands in. With none of these, reading commands
  (`status`, `list`, `show`) use the last pass head, or report `head: null` and
  `current: null` when there is no pass; writing commands fail. With a `gh-<n>`
  or `gl-<iid>` target, `sync` and `publish` use that PR/MR without `--pr`, also
  on a detached `HEAD`.

On the default branch itself, the root commit names the target. A pass there
covers uncommitted work by default; `pass start --since <rev>` reviews
`<rev>..HEAD` and still counts as a whole-branch pass (never `partial`): it
covers its commits, advances `last_reviewed_head` and `review_from`, and
`run end` records its repair. `--range` reviews commits too.

## Commands

`agt review` records reviews performed by people or agents; it does not launch reviewers.
A run groups a review and its repairs. A pass records one round within that run.
Commands in this section use the `agt review` prefix.

A `full` pass without `--run` starts a run and its first pass. A `full` pass opens a
new cycle (`c1p0`, `c2p0`); `fix-check` and `reveal` passes continue the current
cycle (`c1p1`, `c1p2`) and need `--run`.
`run start` is `pass start --kind full` without `--run`. It takes the same other flags.

```sh
agt review pass start --kind full --reviewers - <<'EOF'
[{"model": "claude-opus-5-5", "effort": "xhigh", "harness": "claude-code",
  "harness_version": "2.1.296", "starting_context": "fresh",
  "session": "a0b5ad828155531d2"}]
EOF
# {"target": "branch-feat%2Flogin-1a2b...", "run": "rv-7k2m", "pass": {"id": "c1p0", ...}}
agt review pass start --run rv-7k2m --kind fix-check --reviewers - < reviewers.json
```

Reviewer ids are `r<n>`, assigned in order unless you pass `"id"`.
A custom id starts with a lowercase letter.
It uses only lowercase letters, digits and hyphens (`w1`, `fix-up`). Two ids are
reserved: `manual` for the main session's own pass and `fix` for the fixer,
who signs fix replies and shows as the main session in the summary; give them
model, effort, harness and version like any reviewer. `"session"` is the
harness's id for the reviewer, such as a subagent or session id; posted
comments name its first 8 characters (`agent a0b5ad82`, or `session …` for
`manual` and `fix`). A reviewer continued in a later pass
keeps its id; give only `"id"` and `"starting_context"` and the rest is copied
from its earlier pass. `--since <rev>` sets the start of the reviewed delta (`--base` is the old name)
(default: the merge-base for a full pass, the previous pass's head otherwise). A
pass whose base is after the merge-base, and that does not continue a
whole-branch pass from its head, is `partial`: it marks the commits it reviewed
but never covers the whole head. On a range or commit target, `--head <rev>`
reviews a later head, such as a fix for a fix check; it MUST descend from the
target's end, else the pass is refused. Pass output leaves out the per-commit
patch-ids (`commit_count` gives their number); `show <run>.<pass>` prints them.

`pass start --cover <sha>` (repeatable) counts a commit the pass did not walk as reviewed.
Use it when a rebase changed a commit's patch-id by moving only its context lines.
Each sha MUST be a non-merge commit of the range, empty on the default branch.
A bad sha, or an empty range, fails before any write, `--dry-run` included.

The pass stores each covered commit and its patch-id in `covered`.
The pass output shows `covered_count`, and `show <run>.<pass>` prints `covered`.
Once the pass ends, `status` counts the commits reviewed, with `via: "cover"` in their `by` entries.
A later rebase that keeps their patch-id keeps them counted.

A target written without `--cover` loads and is written unchanged.
Older agts read a target with `covered` but count a covered-only commit as unreviewed.
They refuse to write it ("has field ... that this agt does not know").
Use `--cover` only once every host runs an agt that knows it.

`pass start --review <name>` (default `code`) names the review the pass belongs to.
Examples are `writing` and `security`.
A name is a lowercase letter, then lowercase letters, digits or hyphens.
Any other name fails before anything is written, `--dry-run` included.

The pass stores the name in `review`, and `code` is never written.
A target without named passes is written unchanged, so older agts read the same file.
Use `--review` only once every host runs an agt that knows it.
An older agt ignores the key and counts a named pass as a code review.
Its `status` and the local merge gate then read the branch as reviewed.

A fix-check or reveal pass joins the latest cycle of its own review.
It needs a full pass of that review in its run.
`already_reviewed` in the `pass start` output compares against passes of the same review.

`show <run>` prints a named pass's `review` key.
`status --full` prints the named passes' reviews as `pass_reviews` in `runs`.
Every other top-level status field counts `code` passes only.
See `reviews` under `status`.

Optional analysis fields let later work measure rework by task type, risk tier and
implementer. `pass start --task-type <design|bug|feature|fix|other>` and
`--implementer <model>` (free text on one line, such as `claude-sonnet-5-5`) belong to the
run: the pass that starts the run sets them, and a later pass may repeat them but never
change them or add one the run lacks (`--dry-run` refuses the same values with the same message). `--risk <low|medium|high>` belongs to each pass,
because a new head can change the tier. `show <run>`, `show <run>.<pass>`, the pass output
and `status --full` (its `runs`) print the fields that are set and nothing for the rest. A target
written without them loads unchanged, and a target where no pass sets them is written
byte for byte as before. Agt 0.33.0 and older read a target that carries the fields but
refuse to write to it ("has field ... that this agt does not know"), so give the flags only
once every host that touches the repository runs an agt that knows them.

`pass start --issue <issue>` (`owner/repo#12`, `#12` or `12`; the issue MUST be on the host, as for
`comment --issue`) links the whole run to an issue. It belongs to the run like `--task-type`: the pass
that starts the run sets it, and a later pass may repeat it but never change it or add one (`--dry-run`
checks the same). The issue's `links.reviews` gains the target, the issue is checked and linked before
anything is written, and `show <run>` and `status --full` print it. The posted summary names it in its
footer as `Related: <owner/repo#n>`, once per distinct issue. A target written without it loads
unchanged. Agt 0.37.0 and older refuse to write to a target that carries the field, as above.

`--run` is optional on `run end`, `pass end`, `pass abort`, `qa run end` and `qa check`: left out, it is the
target's only open run (QA run for `qa`). With none or several open, the command fails and lists the open run ids.
A run id that is not found is cut to 40 characters in the error.

On `pass start` and `run end`, `--head` on a branch target is accepted when it is the branch head.
Any other value is refused with the branch head named.
`status` and `list` take any commit as `--head`, since they only evaluate it.

Commands that create or change one record print a top-level `id`, next to their existing keys:

- run id: `run start`, `run end`, `qa run start`, `qa run end` and `qa approve`
- pass id: `pass start`, `pass end` and `pass abort`
- check id: `qa check`
- thread id: `comment`, `reply`, `approve`, `qa finding` and `resolve` of one thread (`ids`, the list, for several)
- comment id: `edit` and `delete`
- finding id: `finding kill`

`publish` and `sync` act on many records and print no `id`.

A first pass that fails to start leaves no run behind. A pass left open blocks `run end`
and another `pass start --run` on that run; `pass abort --run <run> [--pass <id>]`
deletes the open pass once you pass `--yes`; without it, a plan prints (an ended pass is refused, and so is one with findings or replies from its reviewers), and the
run too when that leaves it without passes. An aborted pass counts for nothing.

`pass start` adds `already_reviewed` to its output, information only: the pass still
covers the whole requested range. `head` lists the passes that already cover the whole
head, `commits` each already reviewed commit with `via` (`sha`, `patch-id`, `tree`,
`cover` or `repair`) and `by` (`target`, `run`, `pass`, `kind`, `pass_commits`, `via`; a repair has
no `pass` or `kind`), `unreviewed` the other shas, oldest first, including changed merges
no pass contains, and `hint` says what `--since <sha>` would review instead (null when
nothing is reviewed yet; no `--since` when it would be the range start or the pass's own
base). A fix check or reveal pass
leaves its own run's earlier passes out. `pass start --dry-run` prints the same report
(`dry_run: true`, no `pass`) and writes nothing: no run, pass or store file.

```sh
agt review pass end --run rv-7k2m --pass c1p0 --lock
agt review pass end --run rv-7k2m --pass c1p0 --findings - --reviewer r1 < all.json
agt review finding kill rv-7k2m.c1p0.r1.f2 --reason "The caller checks it." --yes
agt review run end --run rv-7k2m
agt review run end --run rv-7k2m --reveal-agree 2 --reveal-disagree 0
```

`pass end --findings <file|->` adds findings and ends the pass in one write:
each finding names its `"reviewer"`, or
takes `--reviewer`; `[]` ends a clean pass. Output lists the new ids under
`added` and `killed`, each in input order. The input may instead be an object,
`{"findings": [...], "usage": [{"reviewer": "r1", "tokens": 52000,
"duration_ms": 61000, "tool_uses": 9}]}`, which also stores what each reviewer
spent (as its harness reports it) on the pass. `pass end --lock` freezes the pass for a blind review:
adding findings to it then fails. `finding kill` moves a surviving finding to its pass's killed list once you pass `--yes`, also
on a locked pass; `finding kill` refuses a finding that is posted or being posted to the
PR/MR, so resolve it with `--stale` instead. `run end` closes the run, records commit patch-ids
for every pass whose reviewed tree now equals `HEAD`'s tree (see below), records
`HEAD` (on a range or commit target, its end or `--head <rev>`, which MUST
descend from the end) as the run's `repaired_head` (commits after the last pass
up to it are the run's `repair`), stores the reveal counts for the summary, and prunes
old targets of this repository. After a rebase, `repair` starts after the commit matching the last
recorded one by patch-id. With no match, a warning says so and nothing is recorded. Its output ends
with `status`: the brief `status` of that head, so no separate call is needed.

`run end --usage <file|->` stores what the main session spent, as an array of `{"role": "fix", "tokens",
"duration_ms", "tool_uses"}` (roles such as `fix`, `manual`, `main`); `reviewer` is the same field under
its `pass end` name, and either name works in both places. Its output's
`spent` gives the run's wall time, the time inside passes (`reviewing_secs`) and
outside them (`fixing_secs`), and the reported reviewer and main-session
tokens; the summary's steps show each run's time.

`agt review approve` is `publish --approve`, with `--formal`, `--body`, the author flags and the `publish` flags.
`publish --approve` first records an approval of the head as a general thread,
refused while a `bug`, `requirement` or `question` is open; approving the same
head again reuses the same thread, and `--formal` upgrades a comment approval.
`publish` posts no comment for it, except the `COMMENT` review or GitLab comment below (the text, default `Approved at <sha>.` or
`--body`, stays in the store, also after `sync` reads back the review or comment that carries a formal
approval).
The review summary headline shows ` · 🔍 approved` while the PR/MR head is the approved head and
no open finding blocks approval. The author flags (`--author`,
`--reviewer`, `--model`, ...) sign the approval as for `comment`. With `--dry-run`
the approval is still recorded locally, and nothing is posted.
`--approve --formal` submits the host's approval: a GitHub `APPROVE` review whose body is
only the hidden marker, or GitLab's `approve` at that head. On your own GitHub PR, which
GitHub refuses to approve, a `COMMENT` review carries the approval text with its footer
instead, posted once, and `skipped` lists `<id>/formal`. When GitLab will not let you
approve (HTTP 401 or 403; not a 409 for a head that moved),
a comment (a note, which needs no resolving) carries the approval text with its footer
instead, posted once, and the refusal's `posted` entry adds `"fallback": "comment"`; a
comment that fails to post is sent by the next `publish`. A host
refusal of the formal approval (an HTTP 4xx: already approved, not allowed)
shows as an `error` under `posted`, blocks nothing and is remembered, so
`publish` does not send it again; `publish --approve --formal` again retries only the host's
approval. A failure that is not a refusal (a timeout, a 5xx, the tool failing)
shows as an `error` too but is not remembered: the next `publish` sends the
approval again. An accepted approval is never sent again. An approval posts
only while the PR/MR head is the head it approved and no blocking finding is
open, never counts as open, and goes to someone else's PR/MR with
`publish --not-own --approve` (the approval is named for you).

A wrong run, pass or reviewer id fails with the valid ones named: the open
runs, the run's passes, or the pass's reviewers. Run ids are unique in the repository. With no `--target` or `--range`, a
command that names a run (`--run`, a `--reviewer <run>.<pass>.<id>`, or a thread, killed
finding or pass id that starts with one) works on the range, commit or PR/MR target holding
that run, unless the current branch's own target holds it; so a `--range` review needs
`--range` only on the first `pass start`. Another branch's target is never picked, since it
would evaluate that branch's tip rather than the checked-out work.

Threads for humans and agents:

```sh
agt review comment --body "Why 3 retries?" --path src/net.rs --line 42
agt review comment --body - --type question < note.md   # general comment
agt review reply h1 --body "Matches the API limit."
agt review reply rv-7k2m.c1p0.r1.f1 --body "Fixed in 9e8d7c6" \
  --reviewer rv-7k2m.c1p0.fix --model claude-opus-5-5 --harness claude-code \
  --session dcec84d5-4c7a-492f-ba78-a9ddd3d1bc7f
agt review edit h1/c2 --body "Matches the API limit, see #12."   # rewrite a comment
agt review delete h1/c2 --yes                                  # remove a comment
agt review resolve h1 --answered
agt review resolve rv-7k2m.c1p0.r1.f3 --issue '#57'          # left for a follow-up issue
agt review comment --body "Same race as #12." --issue '#12'  # names a related issue
agt review resolve rv-7k2m.c1p0.r1.f2 --triage question     # held, stays open
# Fixed: triage, resolution and a "✅ Fixed in <sha> <subject>." reply for each, in one write
agt review resolve rv-7k2m.c1p0.r1.f1 rv-7k2m.c1p0.r2.f1 --fixed 9e8d7c6 \
  --reviewer rv-7k2m.c1p1.fix
# A fix check disagrees: reopen with a "❌ Not fixed: <reason>." reply
agt review resolve rv-7k2m.c1p0.r1.f1 --not-fixed "still loses data" \
  --reviewer rv-7k2m.c1p1.r1
```

- `comment` options: `--type bug|question|requirement|nit|comment` (default
  `comment`), `--severity high|medium|low`, `--path`, `--line`, `--old-line`,
  `--side new|old`, `--start-line`, `--commit <rev>`. Line numbers refer to
  `--commit`, else `HEAD`, else the uncommitted work tree when it is dirty.
- Author: `--author <login>` for a human, or agent flags `--model`,
  `--effort`, `--harness`, `--harness-version`, `--reviewer`, `--session`.
  `--session` is the harness's id for the agent, such as the main session's.
  - Reviewer forms: `--reviewer <run>.<pass>.<id>` (such as `rv-7k2m.c1p0.r1`) names a reviewer of a stored pass.
    It fills the rest from that reviewer.
    It also records that run, pass and reviewer on the author.
    A bare id (`r1`, `fix`) expands to `<run>.<pass>.<id>` when the target has exactly one open pass whose reviewers include it.
    A full id whose pass has no such reviewer is accepted when flags or the environment give the model and the harness.
    The environment gives them through `AGT_MODEL`, `AGT_HARNESS`, or Claude Code's harness.
    Otherwise the error names the pass's reviewers.
  - Fill order: a flag, then the stored reviewer `--reviewer` names.
    Then `AGT_MODEL`, `AGT_EFFORT`, `AGT_HARNESS`, `AGT_HARNESS_VERSION` and `AGT_SESSION`.
    Then what Claude Code's environment gives: with `CLAUDECODE=1`, the harness `claude-code`.
    It also gives the version (the last part of `CLAUDE_CODE_EXECPATH`, when it looks like one), `CLAUDE_CODE_SESSION_ID` and `CLAUDE_EFFORT`.
    Each source fills only what the earlier ones leave.
    The exception is a source that names a harness different from the one already resolved.
    That source gives no effort, version or session.
    Same for a stored reviewer, also when a later pass's `--reviewers` names its id.
    `AGT_EFFORT`, `AGT_HARNESS_VERSION` and `AGT_SESSION` fill unless `AGT_HARNESS` is set and names another harness than the flags or stored reviewer gave.
    Claude Code's effort, version and session fill only when the harness is `claude-code` or still unset.
    So `--model gpt-5 --harness codex` keeps `AGT_EFFORT` and `AGT_SESSION` but takes none of Claude Code's.
    With `AGT_HARNESS=mine` it takes none of either.
  - Model and detection: the model comes only from `--model`, `AGT_MODEL` or a stored `--reviewer`.
    Claude Code does not name it, and agt cannot tell a sub-agent from the main session.
    So set `AGT_MODEL`. Codex is not detected.
  - Environment as author: a flag is what makes the author an agent, so `--author` never conflicts with the environment.
    The environment alone never replaces a default author.
    A default author is a forge login that `sync` last authenticated as, or git `user.name`.
    With no flag, no `--author` and no default author, an environment that gives both a model and a harness becomes the author.
    That means `AGT_MODEL` with `AGT_HARNESS`, or Claude Code.
  - Default author: with no author flags, the author is the forge login that `sync` last authenticated as for this repository.
    Else it is git `user.name`, which the next `sync` (or `publish`) replaces with the forge login.
  - Errors: with none or several open passes, a bare `--reviewer` id fails and the error says so.
    When there are open passes with reviewers, the error ends `; candidates: <run>.<pass>.<id>, ...`.
    The list spans all passes. A long list is cut at 200 characters, and the id at 40.
    An empty `--reviewer` fails as empty.
    An id that is neither bare nor `<run>.<pass>.<id>` fails with `--reviewer <id>: must be <run>.<pass>.<reviewer>...`.
    An agent author that lacks a required flag fails with an error that names `--reviewer` and the `AGT_*` variable.
    With no flag, no git `user.name` and no environment that names an agent, the error names both routes.
    For a human, the routes are `--author` or git `user.name`.
    For an agent, they are `--model` (or `AGT_MODEL`) or a stored `--reviewer` (QA names `--model` and `--harness`).
    An empty `--author` or `--fixed` fails as empty.
- `reply --local` keeps the reply in the store only, such as the user's answer
  to a held question: `list --format prompt` shows it and `publish` never posts
  it.
- `edit <comment-id> --body <text|->` and `delete <comment-id> --yes` change one comment.
  - `delete` prints a plan and removes nothing without `--yes`; `--force` is a hidden alias of `--yes`.
  - The id is the thread id and `/c<n>`, such as `h1/c2` or `rv-7k2m.c1p0.r1.f1/c1`.
  - A comment not posted yet is rewritten by `edit` and removed by `delete`.
    Deleting the comment that opens the thread removes the thread and its replies.
  - A posted comment only records the change, so both commands work with `--offline`.
    `edit` stores the new text and sets `edit_pending`.
    `sync` keeps that text over the host's.
    `delete` sets `delete_pending` and drops a pending edit.
  - `publish` sends the change (see [Publish](#publish)).
    `--offline` and `push = "off"` hold it back.
    `publish --dry-run` prints the call.
  - Both commands fail on a comment imported from the host (`remote-<id>`).
  - Both commands fail on a comment that is being posted.
    Run `sync` to see whether it landed.
    A GitLab comment whose draft is not published stays in that state after `sync`.
    Run `publish` to publish the draft first.
  - `edit` also fails on a comment queued for deletion.
  - `edit` prints the `thread`.
    `delete` prints `deleted` (the id), `pending` and `thread_removed`.
    `pending` is true for a posted comment left for `publish`.
- `resolve` takes one outcome flag, or none to resolve the thread as it is:
  `--fixed <sha>` (triage `fixed`, resolution `fixed <sha>`, plus a reply
  `✅ Fixed in [<sha> <subject>](<commit URL>).`, linked once the target is linked
  to a PR/MR); `--not-fixed <reason>` (reopens with resolution `not fixed: <reason>`
  and a reply `❌ Not fixed: <reason>.`); `--rejected <reason>` (resolves a finding
  that will not be fixed with `rejected: <reason>` and a reply `🚫 Won't fix: <reason>.`;
  the summary counts it as `<n> rejected`); `--stale` (triage and resolution `stale`, reply
  `➖ No longer applies: the code changed.`);
  `--answered` (resolution `answered`, reply `💬 Answered above.`); `--issue <issue>` (resolves a finding left for a
  follow-up issue with `moved to <owner/repo#n>` and a reply `📋 Moved to <owner/repo#n>.`,
  which the host links; the issue must already be on the host, and its `links.reviews` gets the
  target key); a bare `resolve` (reply `✅ Resolved.`); `--triage valid|question` (only records the triage and leaves the thread open;
  `question` marks it held). A finding or QA thread resolved in any way before it was ever
  posted is not posted; the summary counts it, and lists one moved to an issue under
  follow-up issues. Another store that syncs a reply to a general comment reads a fix or
  rejection back.
- `comment --issue <issue>`, `agt qa finding --issue <issue>` and the `issue` field of a `pass end
  --findings` entry record a related issue and add the target to the issue's `links.reviews`; the
  posted text and the summary (open items and the closed findings table) name
  `Related: <owner/repo#n>` and the thread stays open. `--reply <text>`
  replaces the default reply, or adds a reply to any `resolve`; the author flags sign it.
  `resolve` takes several ids and changes them all in one write, or none when one is
  missing. With one id the output is the `thread`; with more, `threads` lists each id with
  `resolved`, `resolution` and `held`.

Reading:

```sh
agt review list --open
agt review list --run rv-7k2m --format prompt   # fix-check and reveal input
agt review list --run rv-7k2m --cycle 2         # one cycle's findings
agt review show rv-7k2m.c1p0.r1.f1              # thread or killed finding
agt review show rv-7k2m                          # run
agt review show rv-7k2m.c1p0                     # pass
agt review status
agt review status --head 1a2b3c4
agt review status --full                         # plus commits, runs, records
agt review status --sync                         # import the PR/MR first
agt review status '!12'                          # a PR/MR, worktree or branch by name
agt review status --all                          # every open PR/MR, as a table
agt status [NAME]                                # review and QA together
agt qa status [NAME]                             # QA only
```

`NAME` is a PR/MR (`12`, `#12`, `!12` or its URL), a worktree (directory name or
path) or a branch, tried in that order, and defaults to the current branch. A PR/MR
uses the stored target with that number, else asks the forge for its head branch: a URL
asks the pull request tracker it names (no tracker, no answer), a bare number the tracker
chosen as `agt pr` does.
A name that matches two different branches fails and lists both. `NAME` does not
combine with `--target`, `--range` or `--all`.

At a terminal, the three status commands print a report; piped, or with `--json`,
they print JSON, so scripts see the same keys as before plus new ones. `review
status` hides QA and `qa status` shows only QA. The report shows the PR/MR (link,
branch, author, age, state), `N of M commits unreviewed` with each commit, the open
findings and held questions, the commits untested since the newest commit a check
ran on (a rebase with the same tree counts as tested), and what was fixed with each
fix commit. New JSON keys: `opened_at`, `untested_commits`, `tested_head` and
`fixed` (`threads`, `checks`).

`agt status` also shows what the host says about the branch.
Its JSON adds `pr`, `ci`, `pushed` and `landable`.
`pr` has the fields of `agt pr show`.
`ci` has the `status` and `reason` of the PR/MR's checks, as `ci wait` reads them.
It leaves out a merge conflict, which `pr.conflicts` shows.

`pr` is the PR/MR that you name by number or URL.
Otherwise it is the one stored with the target, or the one of the branch when none is stored.
When the stored one is closed or merged, an open or newer one of the branch replaces it.
`--target` keeps the stored one.

`pushed` and `landable` are checks of `agt branch check`, with `status` and `report` or `error`.

A field is `null` when it cannot be read.
That is so offline, without a tracker, or with no PR/MR for the branch.
Offline, only `landable` is read.

The calls are those of `pr show`, `ci wait` and `branch check`.
So a slow host slows `agt status`.

A terminal report ends with `pr:`, `ci:`, `pushed:` and `landable:` lines.
It does so only for the current branch.
Offline, the `pr:` line is `-`, as the lookup was skipped.
`--all` adds none of this.

`--all` prints `MR | BRANCH | OPENED | UNREVIEWED | UNTESTED | OPEN | FIXED | QA`:
open PRs/MRs of the pull request tracker chosen as `agt pr` does, oldest first, then
local targets that have records but no PR/MR. Offline, or without a tracker, it lists
the stored open reviews and notes that. `--limit N` keeps the first N. Its JSON is `{repo, offline, note, count, targets: [...]}`.
Each target's PR/MR number is `number`.

`list` prints `{target, count, threads, killed}`: threads (each with `current`: the anchor mapped to `HEAD`, or
for imported threads the host's path, line and outdated state) and killed
findings. `--limit N` keeps the first N threads. `--open` keeps the threads `status` counts as open. `--run` keeps only
that run's findings, and `--cycle <n>` (with `--run`) only that cycle's threads
and killed findings. `--format prompt` prints the text only of comments written
locally or by the authenticated forge user; every other comment shows as
`(comment by another author, text hidden)`, so reviewers never read other
people's comments. A posted thread also shows its forge URL on a `URL:` line.
`--head <rev>` maps anchors to that commit instead of the target's head, such
as a fix after a range target's end. `status` and `list` never write, unless `--sync`
(with `--pr <number|url>` to name the PR/MR, and `--remote` to pick its tracker) first
syncs the PR/MR of this branch. Unlike a bare `sync`, it may import one the store does not
have yet; `--offline` refuses it.

`status` never writes: not to the store, not to the git index or object
database. By default it leaves out `commits`, `runs` and tree ids; `--full`
adds them. It reports whether the head is reviewed, `reviews_at_head`, the passes
that cover it, each commit's reviewed state and what marked it (`commits[].by`: `target`,
`run`, `pass`, `kind`, `pass_commits` and `via`, one of `cover`, `sha`, `patch-id`, `tree`,
`repair` or, for a merge, `contained`), `already_reviewed` (how many commits are
reviewed; in the brief output too), `unreviewed_commits`,
`last_reviewed_head` (the nearest ancestor of the head that a whole-branch pass
reviewed or a run repaired, across this repository's branch and range targets,
to scope the next review), `review_from` (the parent of the oldest unreviewed
commit, else `last_reviewed_head`, else null: where the next review starts),
`reviews` (an object keyed by review name, `{}` when no pass has a name other than `code`),
open threads, `outdated_threads`, held questions, runs, the linked PR/MR and the
trusted imported review records for the head. Without `--head`, when the
target's branch is checked out, `worktree` reports the same for uncommitted
work.

`reviews.<name>` has `reviewed`, `reviews_at_head`, `last_reviewed_head`, `review_from`
and `unreviewed_commits`.
They are computed as the top-level fields are, but from the passes named `<name>` only.
It exists for each name other than `code` that has a pass on the target.
It also exists for a name with a pass of another target covering the head.
`status --review <name>` prints that entry alone, even before the name has a pass.
Without a pass, it shows `reviewed: false` and every commit unreviewed.
`--review code` prints the top-level fields.

Only `code` passes count toward these:

- the top-level fields;
- the merge gate of `agt pr merge --local`;
- the published summary and records;
- `agt status`.

A pass of another name never changes them.
A run's repair counts for a name only when the run has an ended pass of that name.
QA is not affected.

Open threads are unresolved findings and threads still on the host; a
general comment or review body counts only when it is ours (written here, or
posted by `publish` with its marker), so other people's and my own unmarked ones
(a "PTAL") are not open.

Sync with a PR or MR:

```sh
agt review sync                     # refresh every stored review, then publish where push is on
agt review sync --pr 1235           # start (or refresh) the review of one PR/MR
agt review sync --pr https://gitlab.example.com/group/proj/-/merge_requests/3
```

`sync` always pulls (`GET` requests and GraphQL queries), then publishes each synced review
whose tracker has `push = "manual"` or `"auto"`, like `publish`; with the default `push = "off"`
it only pulls and reports the push as kept local. Without `--pr` it never imports a PR/MR the
store does not already have. With `pull = "auto"`, `list`, `show` and `status` refresh stale data; see
[Auto-sync](#auto-sync) and [Sync](#sync).

Publish to an own PR or MR:

```sh
agt review publish --dry-run        # print every payload; writes nothing
agt review publish
agt review publish --pr 1235 --not-own
agt review publish --only rv-7k2m.c1p0.r1.f1,h1
```

`publish` posts what changed locally since the last publish. See
[Publish](#publish).

Cleanup: `agt cleanup --kind reviews` (plan) and `--yes` (delete), for every repository.

### Review packet

`agt review packet [<range>] --output <path> [--max-bytes <bytes>]` writes one Markdown file. It
holds what every reviewer and tester of a change needs first. The command writes only that file. It
opens no review store and uses no network.

```sh
agt review packet main...HEAD --output packet.md
agt review packet --output packet.md                  # the work tree against HEAD
```

`<range>` is `<a>..<b>` or `<a>...<b>` (from the merge base). A side left out is `HEAD`. Without a
range the packet shows the work tree against `HEAD`. That includes untracked files, but not ignored
ones.

`--target`, `--range` and `--default-branch` are refused. An existing output file is replaced.

The packet holds, in order:

1. The resolved ends. A range packet also lists its commit subjects (the newest 200).
2. An index of the changed files. It gives each file's status, line counts and place in the packet.
3. The rule files that apply to the changed paths, and the files they import (`@path`).
4. One diff per file, with renames detected and the whole changed function as context.

Rule files are `AGENTS.md`, `CLAUDE.md` and `.claude/CLAUDE.md`. They come from the root and from each
directory above a changed path. A range packet reads them at the range's end commit. Otherwise they
come from the work tree, even when git ignores them.

An import never reads a file that git ignores. A symlink or import that leads outside the repository
is not read. The packet notes each file it skips. It notes a missing import only when the word has a
`/` or ends in `.md`.

Function boundaries come from git's built-in patterns, chosen by file name. JavaScript and TypeScript
use one added pattern. The repository's own attributes win. The global and system git config do not
change the diffs.

These files get an index entry with the reason and no diff:

- binary files;
- files marked `linguist-generated`;
- minified files, named `*.min.js` or `*.min.css`;
- lock files: `Cargo.lock`, `package-lock.json`, `npm-shrinkwrap.json`, `yarn.lock`,
  `pnpm-lock.yaml`, `bun.lock`, `composer.lock`, `Gemfile.lock`, `poetry.lock`, `uv.lock`, `go.sum`,
  `Podfile.lock`, `Package.resolved` and `flake.lock`.

A packet over `--max-bytes` (default 200000) is reduced, largest diffs first. They drop to three
lines of context, then to the index entry alone. A reduced diff is restored if it still fits. It
gets its whole function back if possible, else three lines.

Each reduced diff is marked. The header, index and rules are never cut. A very small limit can
therefore be exceeded. The packet then says so.

The JSON has `path`, `range`, `bytes`, `files`, `reduced` and `rules`. `range` holds `base` and
`head`. `head` is `null` for the work tree. `reduced` lists each file shown with less than its whole
functions, and why.

### Review setup

`agt review setup [<target>] [--packet-dir <dir>] [--skip-reviewed]` prints one JSON result with
what a review needs to start. It fetches commits. It imports a PR/MR into the local review store as
`review sync --pr` does. With `--packet-dir` it also writes the packet of a `ready` review. It never
posts, creates a worktree or runs checks. It leaves branches, tags, `HEAD`, the index and the work
tree as they are. `--target`, `--range` and `--default-branch` are refused.

```sh
agt review setup 12 --packet-dir /tmp/review --skip-reviewed
agt review setup main..feat
agt review setup                     # the work tree when it is dirty, else the current branch
```

| Target | Range | `store.flags` |
|---|---|---|
| PR/MR number or URL | Merge base of its own base and head | `--target <key>` |
| Branch | Merge base with the newest default branch, or with the one [stored with the target](#targets) when that is closer to the head | None. `--range` for the default branch, or for the head of a detached checkout |
| Commit, `HEAD` included | Its first parent to it | `--range <sha>` |
| `<a>..<b>` | `a` to `b` | `--range <a>..<b>` |
| Work tree | `HEAD` to the work tree (`range.head` is null) | None |

`--default-branch <base>` is added when later commands would use another base. Those measure from the
stored default branch, else from the one of the repository. When the stored branch of a branch target
is gone, `unknown` says so.

A local branch is used as it is. A branch that only a remote has, or one named as
`<remote>/<branch>`, is fetched. A branch whose head is the head of your own open PR/MR becomes that
PR/MR.

Without a target, the work tree is used when it has a change to commit. Otherwise the current branch
is used. A detached `HEAD` without such a change needs a target. A file that only a submodule's own
work tree has does not count. A packet does, so use a `<dir>` that git ignores or one outside the
repository.

Every later `agt review` and `agt qa` command takes `store.flags`. Run those commands in a checkout
of the head. Elsewhere they use the local branch, which can be at another commit. Without flags they
use the branch that is checked out. A detached `HEAD` has no flags for uncommitted work. A review of
that work cannot be recorded. For a self-hosted GitLab, those commands may also need `GITLAB_HOST`.

`outcome` is one of:

- `empty`: the range changes no file. There is no packet.
- `skip`: `--skip-reviewed` was given for your own PR/MR, and nothing is left to review. It is
  reviewed, with no unreviewed commit and no open thread. There is no packet.
- `ready`: everything else.

The other fields:

| Field | Holds |
|---|---|
| `target` | `kind` (`pull`, `branch`, `range` or `worktree`), `given`, `url`, `branch` |
| `range`, `store` | `base` and `head`; `flags` and `review_from` |
| `worktree` | A linked worktree at the head (`path`, `branch`, `clean`), or null. The main checkout never counts |
| `reviews` | `reviewed`, `reviews_at_head`, `unreviewed_commits`, `open_threads` and `runs` (ids), as [`review status`](#commands) reports them |
| `pr` | The fields of [`pr show`](#pr), `own`, and `squash` (`yes`, `no` or `unknown`) |
| `writing_prs` | For a commit or range: URLs of your open PRs/MRs that end at its head |
| `ci` | For a PR/MR: `status` and `reason` of the checks as [`ci wait`](#ci) reports them, without a merge conflict (see `pr.conflicts`), `head`, and the `failed` and `pending` jobs (`name`, `url`), required or not. A GitLab trigger job counts |
| `issues` | Linked issues (`key`, `title`, `url`) from the local copy. No tracker is pulled. With none synced yet, `issues` is in `unknown` |
| `changed` | `lines` and, for each file, `path`, `added`, `deleted` |
| `rules` | `AGENTS.md`, `CLAUDE.md`, `.claude/CLAUDE.md`, `CONTRIBUTING.md` and `REVIEW.md` at the root and above each changed file, and PR/MR templates, as the head holds them |
| `packet` | With `--packet-dir`: `path`, `bytes` and `reduced` of the [packet](#review-packet) at `<dir>/packet-<short head>.md` (a work tree is named by its `HEAD`); else null |
| `unknown` | Each fact that could not be read, with `fact` and `reason` |

A field that does not apply is null or empty. A fact that could not be read is also in `unknown`.
Read that list before you treat an empty field as fine. The command stops with an error when it
cannot tell what to review. A PR/MR that cannot be read is one case.

## QA

`agt qa` has the same commands as `agt review` where QA needs them.
It adds `qa resolve`, `qa sync`, `qa list --open --run` and `qa status --full --sync --pr --remote`.
`qa resolve` takes the flags of `review resolve`, except that `--reviewer` is refused.
`qa sync` takes `--pr`, `--remote` and `--dry-run` and does what `review sync` does.
`qa list --open` shows only open threads.
`qa list --run RUN` shows the checks and threads of that QA run.
`qa list --format text` prints the checks and threads as plain text, as `review list --format text` does.
`qa status --full` adds `commits`, with whether a check covers each, and `qa_runs`, each run in full.
A merge commit has no `tested` key, as `untested_commits` never lists merges.
`qa status --sync` imports the PR or MR first, as `review status --sync` does.
`--pr` and `--remote` then pick it.

`agt qa` records what was tested, where, and what came up. It records tests people or agents
ran; it does not run them. QA lives in the same target as the review, so it takes the same
`--target`, `--range` and `--default-branch` flags, and its threads are review threads.

```sh
agt qa run start --env browser=firefox --env os=linux --model claude-opus-5-5 --harness claude-code
# {"target": "branch-feat%2Flogin-...", "run": "qa-4f2a", "tester": {...}}
agt qa check --run qa-4f2a --name "login with an expired password" --outcome pass \
  --steps - --evidence https://example.com/shot.png --evidence shots/login.png <<'EOF'
Open /login, enter the expired account, submit.
EOF
agt qa check --run qa-4f2a --name "checkout total" --outcome fail --env browser=chrome
agt qa finding --check qa-4f2a.k2 --type bug --severity high --body "The total ignores the coupon."
agt qa run end --run qa-4f2a
agt qa status                       # latest outcome per check, blockers, approvable (also `[NAME]`, `--all`)
agt qa approve                      # refused while anything blocks
agt qa publish --dry-run            # as agt review publish
```

`qa check` and `qa run end` take `--run`. Left out, it is the target's only open QA run.
With none or several open, they fail and list the open run ids.
`qa run start` and the other commands that create or change a record print `id`; `qa publish` does not.
See [Commands](#commands). `qa run end` keeps its `run` object. The tester's model, effort, harness, harness
version and session follow the agent identity order in [Commands](#commands), including `AGT_MODEL` and the other `AGT_*` variables.

`qa run start --implementer <model>` names who implemented the work under test, and
`--round <n>` says which QA this is: 1 is the first QA after the implementer handed back,
2 and up are retests after fixes. Both are optional. `qa show <run>`, `qa list` (its
`runs`) and the `qa` part of `status` print them when set. The same older-agt limit as
for review runs applies: agt 0.33.0 and older cannot write to a target that has them.

`qa run start --issue <issue>` links the whole QA run to an issue and `qa check --issue <issue>`
links one check (same forms and checks as `pass start --issue`: the issue MUST be on the host, it is
linked into the issue's `links.reviews` before the write, and a bad key stores nothing). `qa show`,
`qa list` and the output of both commands print it when set. The summary names a run's issue in its
footer, once with any equal review run issue, and a check's issue in its row of the QA check table,
both as `Related: <owner/repo#n>`. A target written without them loads unchanged; agt 0.37.0 and older
cannot write to a target that has them.

- A check records its name, kind (`manual`, `automated`, `exploratory`), outcome (`pass`, `fail`,
  `blocked`, `skipped`), steps, command, environment, evidence and note, against the current
  head and tree. A dirty work tree is recorded by its tree, with no head.
- `--command TEXT` records the command an automated check ran. `--note TEXT` records a
  free-form remark about the check. Both are optional, but a value given must be non-empty text of
  at most 65536 bytes; a blank one fails with "must not be empty". The stored check and the
  `qa check` result carry both. `agt qa status` shows the note in its `note` field, and `agt status`
  prints it after the name of a failed or blocked check. Nothing posts either to the host.
- `--env key=value` on a check adds to the run's environment; the same key replaces the run's
  value.
- The latest check of a name replaces earlier ones. A check is current while the evaluated tree
  equals the tree it ran against, so a rebase that changes no content keeps it; new content
  makes it stale.
- `finding` opens a general thread linked to the check (`check` field). Its author defaults to
  the run's tester. Reply to and resolve it with `agt review reply` and `agt review resolve`.
  An open QA bug, requirement or question also blocks the review's approval.
- `agt qa comment` takes the arguments of `agt review comment` and an optional `--check <qa-id.kN>`
  that sets the thread's `check`; `agt qa reply` takes those of `agt review reply`. Both store
  the comment with `qa: true`, as `finding` does, and sign it as QA (`--reviewer` is refused).
  `agt qa edit|delete` and `agt review edit|delete` work alike.
  The comment keeps `qa: true`.
- `approve` records an approval of the head on the newest QA run. It needs a clean work tree, at
  least one check, no latest check that fails, is blocked or is stale, and no open bug,
  requirement or question found by a check. It sends no host approval.
- `agt review status` carries the same QA state under `qa` (`null` before the first QA run).
  QA runs never count as reviews.
- `show` takes a QA run (`qa-4f2a`) or check (`qa-4f2a.k1`) id, as does `agt review show`.
- `publish` posts QA in its own PR/MR comment, apart from the review summary. The QA summary
  lists open QA findings. It also lists current failed or blocked checks that no open thread explains. A check
  that ran against an older head does not count; the table says `(out of date)`. The checks
  table sits under Details. Evidence URLs are linked; local paths are only counted. Each covered QA run leaves
  a `<!-- qa-record v1 id=<run> head=<sha> -->` marker, distinct from review records, which
  `sync` reads to mark the run's record posted. A QA finding is headed
  `**🐛 bug (high)**` on its own line, with the check in the footer
  `> <sub>🧪 agt QA · <check name> · <model></sub>`; it follows the same posting rules as a review
  finding, so on GitHub, where a general comment cannot be resolved, only the summary lists it. With `push = "auto"` for the tracker, `run end`
  publishes the ended QA run, as `agt review run end` does.

## Cleanup

`agt cleanup` checks current and configured repository stores, legacy global stores,
old cache files and orphan processes. Linked worktrees share one repository store. It also lists
leftovers for you to remove by hand. By default it deletes nothing, saves the plan and prints it as JSON;
`--yes` deletes.

A plan prints `plan_id` and a `next` command. It saves what it listed to
`agents/cleanup/plans/<id>.json` under the state directory for a day. Each new plan prunes older
ones. An unknown, unreadable or expired id is an error and deletes nothing.

`--yes --plan <id>` scans again and acts only on the items that plan listed. It keeps the plan's
kinds and worktree flags. `--kind`, `--all-repos`, `--dirty`, `--recent` and `--stop-daemons` are
refused with `--plan`. `--plan` also needs `--yes`, and `--worktree` may still narrow it.

An item that appeared or aged past a cutoff since the plan is skipped. It is reported as
`not in plan <id>`. A process whose pid was reused is a different item.

A plain `--yes` is for unattended runs that never preview. It scans again and deletes what that
scan lists, not what an earlier plan listed. An item that appeared or aged past a cutoff since the
plan is deleted too.

`--kind` limits the pass to `reviews`, `issues`, `checks`, `tasks`, `backups`, `files`,
`processes`, `manual`, `worktrees` or `worktree-backups` (comma separated or repeated). `worktrees` and
`worktree-backups` run only when named. `worktrees` removes landed worktrees and deletes their
branches ([Worktrees](#worktrees)), so a plain `--yes` never does. Before 0.8.0 `agt cleanup` was
`agt prune`; before 0.14.0 the `worktrees` kind was `agt worktree cleanup`.

```sh
agt cleanup                            # print the plan
agt cleanup --kind backups             # plan for one kind
agt cleanup --yes --plan <id>          # delete only what that plan listed
agt cleanup --yes                      # delete what a fresh scan finds; processes and worktrees are left alone
agt cleanup --kind processes --yes     # stop orphan processes
agt cleanup --kind worktrees [--all-repos] [--offline] [--dirty] [--recent] [--stop-daemons] [--worktree NAME-OR-PATH]... [--yes]
agt cleanup --kind worktree-backups [--yes]   # old worktree backups that hold nothing beyond a landed head
agt cleanup count                      # leftovers the last --yes run listed
```

Store documents are kept 90 days (`retention_days`). The rules:

- `reviews`: the review rule above, applied to every repository, and skipped for a
  target whose `.<key>.publish.lock` is held. It also lists the `locks` of the review stores. For legacy global stores, agt records the absolute git common
  directory of a `local/<name>-<hash>` repository in `<dir>/.repo.json`, with `last_seen`
  (refreshed by commands that write, at most once a day; a record without it counts from the
  file's modification time). A repository is listed under `local_repos` at any age, with all its
  targets, only when that directory no longer exists, agt last wrote there 30 or more days ago, and
  the directory is not below a mount root (`/Volumes`, `/media`, `/run/media`, `/mnt`), where
  it may only be unmounted. Otherwise, including a repository that was moved a moment ago, it is
  listed only when every target in it has expired, and its reason says which rule applied. A
  directory with no targets at all (only cache files) is listed once agt last wrote there 90
  or more days ago. Either
  way its directory may hold only targets, `.account.json`, `.repo.json`, `.auto-sync.json` and stray
  lock files; a subdirectory, link or any other file keeps it.
- `issues`: a closed issue, 90 days after the later of its last local and host update,
  and only with no queued change, unsent comment or create, conflict, failed send, note,
  local-only comment, comment deleted on the host, or link to another issue, review,
  task or branch or local PR link. An unreadable timestamp keeps the issue, and so does
  a document with fields this agt does not know or cannot read (with a warning). Open issues,
  `tracker.json` and anything holding such data stay. It also lists the `locks` of the issue stores.
- `checks`: an `agt check run` pass (`.agt/checks/<key>.json`) 7 days after its `ran_at`,
  the age at which its output log goes. An unreadable timestamp keeps the entry. An entry agt cannot read is listed at any age, since only a run of its exact key would replace it; one written by a newer agt is kept with a warning. It also lists
  the `locks` of the check stores.
- `tasks`: a `complete` task 90 days after its `updatedAt`. Active, paused and blocked
  tasks stay, and so does the session index, a cache that `agt sessions search` rebuilds.
- `locks` (a category of the `reviews` and `issues` kinds, not a kind of its own): `.<key>.lock`
  and `.<key>.publish.lock` files whose `<key>.json` is gone, except an issue tracker's
  `.push.publish.lock` while `tracker.json` exists.
- `backups`: `<namespace>-v<n>-<stamp>` directories that agt made before a schema
  migration, 90 days after they were taken, except the newest of each namespace (a
  stamp in the future does not count as the newest), and
  unfinished `.<namespace>-v<n>-<stamp>.partial` copies (`partial_backups`). Other
  names in the same backups directory belong to other tools and are never touched.
  Repository schema backups use `agents/backups/repositories/<clone-id>/`; newest-backup
  protection applies separately per clone and namespace.

The `files` kind covers cache files, which go by age (its categories are `output` and `scratch`). Each top-level entry goes whole, and only once nothing in it changed
for the whole period, so a task that is still writing keeps all of its files:

- `output` category: entries of `$XDG_CACHE_HOME/agents/output` (default `~/.cache`) untouched for
  7 days.
- `scratch` category: entries of `$XDG_CACHE_HOME/agents/scratch` (except `.keep`) and Claude Code
  session directories, `<root>/claude-<uid>/<cwd-slug>/<session>` under `~/.cache/claude-tmp`
  and `/tmp`, untouched for 30 days. A `<cwd-slug>` directory goes once its last session
  has gone. Links are never followed: a `claude-<uid>` directory that is a link or another
  user's is skipped with a warning, and nothing is deleted unless every directory above it,
  up to its root, is a real directory of this user. `agents/output` and `agents/scratch`
  themselves may be links (say, to a bigger disk); they are in the user's own cache.
- `scratch` category, checkout scratch: entries of `<checkout>/.cache/agents/scratch` (except
  `.keep`) untouched for 30 days, in every main and linked checkout of the repositories under
  the `[worktree] roots` and of the repository holding the current directory. A checkout is
  left out when git tracks a file under that path. Anyone can commit a link, so here
  `.cache`, `.cache/agents` and `scratch` must be real directories of this user too; a link
  is skipped with a warning.
- `scratch` category, transcript cost cache: entries of `$XDG_CACHE_HOME/agents/transcript-calls`
  untouched for 30 days. `agt ps` keeps one entry per Claude Code transcript. It parses only the
  bytes appended since its last run. A transcript read again rebuilds its entry.
- `scratch` category, browser temp directories: `puppeteer_dev_chrome_profile-*` and the
  `playwright_{chromium,firefox,webkit}dev_profile-*` profiles untouched for 1 day, and
  `playwright-artifacts-*` and `playwright-tracing-*` untouched for 7 days, in `/tmp` (and
  `$TMPDIR` where that differs). A browser killed before it could clean up leaves them behind.
  Only real directories of this user are listed, and none that a running process's command line
  names. Playwright's artifacts and traces directories are named on no command line, hence the
  longer wait.

`processes` lists the user's own processes that carry `CLAUDE_PID` and are a day or more
old (browser servers: see below), whose Claude Code session is gone. A session is gone when its pid no longer runs, or
when every `<pid>.json` record in `~/.claude*/sessions` (and `$CLAUDE_CONFIG_DIR/sessions`)
names a process that started at another time, by its `procStart` (clock ticks on Linux,
`ps` `lstart` text on macOS). A pid that runs with no record, or with a record that cannot
tell (no `procStart`, or a time inside a daylight saving shift), is left alone. Claude and Codex themselves are never listed, nor agt and its parents.
`--yes` signals them only when `--kind processes` is named: SIGTERM, then SIGKILL to any
still running 10 seconds later, each only while its pid still has the planned start time.
Linux reads `/proc`. macOS hides the environment of Apple's own binaries, such as
`/bin/sleep`, so those are never found there.

A browser-MCP server (`chrome-devtools-mcp`, `firefox-devtools-mcp`) or a browser driven over a pipe
(`--remote-debugging-pipe`, `-juggler-pipe`, `--inspector-pipe`) whose parent is gone (adopted by init,
pid 1) is listed after 5 minutes, with or without `CLAUDE_PID`, so a process a Codex session started
is found too. Whatever such a process started is listed with it. A browser with a running parent waits
a day like any other tool: the `chrome-devtools` daemon's Chrome carries the `CLAUDE_PID` of the session
that started the daemon, though other sessions may still drive it. A command line holding `daemon`
never counts as a browser server. A parent that is a `systemd --user` manager rather than init is not
treated as gone. A program that init or a launchd agent runs on purpose with one of these markers
and no `CLAUDE_PID` would be listed too, so read the dry run before `--yes`.

`manual` lists what cleanup never deletes, once it is at least 30 days old (a branch by its tip's
commit time, a worktree backup by its record's creation time, anything else by the newest change
of any file in it), in `manual` by section: `branches` (local branches in
the default branch, not protected and not checked out, as `git -C <repo> branch -d <name>`), for
the repositories under the `agt worktree` roots; this uses local ancestry, without network calls.
A repository git cannot read adds a `warnings` entry. The rest are still listed.

The current repository adds one when git rejects it (`current repository skipped: <git's message>`),
once per report. There is none outside a repository or without git.

Merged worktrees are not listed: `agt cleanup --kind worktrees --all-repos --offline` plans their
removal.

`backups` (worktree backups as `agt worktree backups delete <id> --yes`, then everything in
the backups directory but agt's own, largest first); `codex_releases` (all but the current
and the one before it); and `playwright` (superseded browser builds, in
`$PLAYWRIGHT_BROWSERS_PATH`, else `~/Library/Caches/ms-playwright` and the cache root's
`ms-playwright`). `--kind worktree-backups` deletes the old worktree backups that hold nothing
beyond a landed head. Commands quote any path or branch name the shell would read differently.
`--yes` saves the list
to `$XDG_STATE_HOME/agents/reports/cleanup-candidates.md` (`manual_report`), and `cleanup count`
reads it back without scanning: `agt: <n> cleanup candidates in <path>`, or nothing.

`worktree-backups` deletes each worktree backup (an archive, or an older directory backup with its
ref) in every repository. The backup must be at least 30 days old, by its record's creation time.
Its recorded head must be in the default branch or a remote branch of its repository. It must hold
nothing beyond that head.

A backup exists to keep what the worktree held beyond its head commit. Age and a landed head are
not enough. agt reads the backup itself, without unpacking it.

An archive qualifies when every file and symlink under `files/` has the mode and content of the
head's file at that path. An archive with none qualifies. A directory backup qualifies when its
snapshot commit has the head's tree. Both also need a record that lists no `deleted` path and no
`copied` file.

A tracked edit (a file the head lacks, or has with other content or mode), a deleted path, or a
copied ignored file makes the backup stay. Only backups from agt 0.20.0 and older keep ignored
files (`copied`). A file whose bytes differ from the head's, because a filter such as `autocrlf` or
LFS rewrites them on commit, also makes it stay. So does a backup that holds the worktree's
sparse-checkout patterns or its own config (`worktree-git/info/sparse-checkout`,
`worktree-git/config.worktree`), which `restore` reapplies and git does not have. Untracked files
never decide, since a backup never keeps them.

Without `--yes` the output's `worktree_backups` has `remove` (each with its `evidence`) and
`kept`. With `--yes` it has `removed` and `kept`. `--yes` deletes only the backups it lists under
`removed`. The kind is never part of the default pass, so `--yes` deletes none unless it is named.

A backup older than 30 days stays when it holds more than its head, or its head is in neither
branch. It also stays when its repository is gone, or the backup or its head cannot be checked. A
younger one is not listed. Each kept backup has a `reason`, for example
`holds uncommitted changes to a.txt`, `holds deleted paths`, `holds a file its head lacks: new.txt`,
or `holds sparse-checkout or per-worktree config`.

Each item is deleted under its own lock without waiting; one that another agt process
holds is skipped. The output has `plan` (per category a list of `path`, `key`, `reason`
and `bytes`), `totals` and `warnings`; a place that cannot be read is a warning and the
rest of the pass goes on. With `--yes` it adds `deleted`, `skipped` (with
`why`), `signalled` (`pid`, and `signal`: the last one sent) and `bytes_freed`.

## Reviewed, counting and pruning rules

- A pass records its `base..head`, the reviewed tree id, each commit's
  patch-id, the whole range's patch-id (target merge-base to reviewed tree) and
  the head commit's patch-id. For uncommitted work, the tree id comes from a
  copy of the real index in a temporary `GIT_INDEX_FILE` after `git add -A`
  and `git write-tree`, so tracked files that match `.gitignore` stay in the
  tree and the real index is untouched. The work tree counts only when `HEAD`
  is the target's head; otherwise (such as `--target` from another checkout)
  the pass reviews the head commit's tree and is not dirty.
- An ended pass that is not partial covers a head when the head's tree equals
  the pass tree, the range's patch-id equals the pass's whole-range patch-id,
  or the head is the only commit since the merge-base and its patch-id equals
  the pass's whole-range patch-id (a squash). A matching last commit alone
  never covers a longer head: its earlier commits may have changed. A
  partial pass's range patch-id runs from its own base. A commit is reviewed
  when its patch-id or sha matches any ended pass of the target (including the
  commits it named with `pass start --cover`), or its tree
  matches an ended pass that is not partial (a partial pass's tree says nothing
  about a squash or reorder of the commits around its delta), or its
  sha or patch-id matches an ended pass of another target of this repository
  (such as a `--range` review of the branch's end point). The head is reviewed
  when a pass or trusted record covers it, or when every commit since the
  merge-base is reviewed. Squashes, fixups and plain rebases stay reviewed; a
  conflict resolution changes the patch and shows as unreviewed. Merge commits
  are listed only when their tree differs from git's automatic merge of their
  parents (`git merge-tree --write-tree`, run with objects in a temporary
  directory); such a merge is reviewed when an ended pass of any target of this
  repository contains it (`is_ancestor(merge, pass head)` and not
  `is_ancestor(merge, pass base)`, a pass with no base counting from the root), and
  `commits[].match` says `"merge"`. Ancestors of a reviewed head, tree matches
  across targets or partial passes, forge approvals and commits of killed or open
  passes do not count, and neither does a repair. While a changed merge is
  unreviewed no pass covers the head. So `--range <merge>` marks that merge reviewed
  in its own target, and a range that starts at the merge (`<merge>..<head>`) does
  not. A run of only partial passes adds no repaired head to `last_reviewed_head`,
  and a run's repaired head counts only when it descends from the run's last pass
  head (a rebase before `run end` breaks that).
  An unreviewed commit whose subject and author match a commit of a pass of this target under
  another patch gets `earlier_version` (`target`, `run`, `pass`, `sha`) in `status
  --full` and the text output; it is a hint only and never counts as reviewed.
- `run end` adds commit patch-ids to passes whose tree now equals `HEAD`'s
  tree, so reviewed uncommitted work stays reviewed after it is committed and
  later rebased. A partial pass is adopted only when its head is an ancestor of
  `HEAD`, and a partial dirty pass never stores `HEAD`'s own patch-id.
- `reviews_at_head` counts covering passes that are full reviews, plus fix
  checks that found no major finding (a `bug` of `high` or `medium` severity).
  Parallel reviewers in one pass count once. A pass of another target of this
  repository (such as a `--range` review of the branch's end point) also covers
  the head when its whole-range patch-id matches the head's, or a one-commit
  head's patch-id; a tree match alone does not, since it says nothing about the
  base. A run stored under two targets counts once. Each `covered_by` entry
  names its `target` and `run`, so `--target <key> list --run <run>` finds it,
  and the open threads and held questions of each target covering the head or
  the work tree show in `open_threads` and `held_questions`. Each open thread
  names its `target` (null for a target not yet stored) and whether it is `held`;
  `held_questions` lists bare ids, so act on another target's held question
  with `--target`.
- Anchors map through `git diff -U0 -M <anchor commit or tree> HEAD`. A
  new-side line inside a changed hunk, or a deleted file, is outdated; other
  lines shift and follow renames. An old-side anchor is outdated once its file
  changes. Anchors on uncommitted work name a tree that no ref points to;
  `agt review` never writes refs to pin it, so once `git gc` prunes it (by
  default about two weeks later, unless `run end` has since moved the anchor
  to a commit) the anchor counts as outdated.
- A target is deleted 90 days after the later of its PR/MR's close or merge
  and its last change, or, with no closed PR/MR, 90 days after its last change. `sync` and `run end`
  apply this to the current repository; `agt cleanup --kind reviews` to every repository.
- Each trusted `review-record v2` marker whose `head` is the evaluated head
  adds its `reviews-at-head` to `reviews_at_head` and makes the head reviewed.
  A summary holds one marker per run; a run's newest marker counts.
  Records of this target's own runs, or of a run whose pass covers the head,
  are skipped; their passes already count.
- A run's `repair` commits (after its last pass, up to `HEAD` at `run end`, along the
  first parent only, so commits a merge brought in from the default branch are not
  repair),
  of this target or another target of this repository (such as a range
  review's `run end --head <fix>`), show as reviewed with `"match": "repair"` in `status` commits (`"pass"` for
  a pass match), but never add to `reviews_at_head`.

## Sync

- Forge, in this order: an entry in `$XDG_CONFIG_HOME/agt/hosts.json`, a JSON object of host to
  `{"service": "github"}`, `{"service": "gitlab"}` or `{"service": "forgejo"}` (`"gitea"` is the same), such as
  `{"git.example.com": {"service": "gitlab"}}`, with host names compared without regard to
  case and entries for other hosts ignored; the
  names below that need no lookup (`github.com`, `gitlab.com`, `codeberg.org`); the forge this
  repository last synced that host with; then the CLI checks below, which are
  the slowest. GitHub (`gh`, with `GH_HOST=<host>`) for `github.com` or a host
  `gh auth status --hostname <host>` knows; GitLab (`glab`, with
  `GITLAB_HOST=<host>`) for `gitlab.com`, the host in `GITLAB_HOST`, glab's
  configured host (`glab config get host`, the global default only), or a host
  `glab auth status --hostname <host>` knows (a self-hosted GitLab glab is
  logged in to); Forgejo or Gitea (`tea`) for `codeberg.org` or a host `tea logins list` names.
  Any other host fails with
  `unsupported forge <host>`; the forge is never guessed. The host and
  repository come from `--pr <url>` (a GitHub `/pull/<n>`, GitLab
  `/-/merge_requests/<iid>` or Forgejo `/pulls/<n>` URL), `--remote <name|host/repo>` or the tracker of the `origin`
  remote ([Issues](#issues) lists how trackers are chosen).
- PR/MR lookup: the PR whose head is `<origin owner>:<branch>` (GitHub) or the
  MR whose source branch is the current branch (GitLab), first in `origin`,
  then in the repository `origin` was forked from. Open ones win, then the
  newest. On GitLab, only MRs whose source project is `origin` count, so a
  fork's MR with the same branch name is skipped. A closed PR/MR joins the
  branch's target only when its head is the branch head or an ancestor of it;
  an older, unrelated PR/MR of a reused branch name syncs into its own target.
- The target is renamed to `gh-<number>`, `gl-<iid>` or `fg-<number>` under both locks, keeping
  its runs and threads. Away from the branch (such as on a detached `HEAD`),
  `sync` joins the local branch target of the PR/MR's head branch the same way,
  unless that target's passes do not lead to the PR/MR head; later commands on
  the branch find it by reflog birth or shared patch-ids. When the PR/MR target
  already exists, the two merge without dropping a thread: a local thread
  whose id is taken gets the next free `h<n>`, and the same remote thread
  merges its comments, keeping unposted local replies. The first sync that
  links a target to a PR/MR stores `attached_at`. `sync` also adopts patch-ids
  like `run end` and prunes.
- GitHub: review threads with all their comments (`reviewThreads` and inner
  comments are paginated), review bodies (empty and pending ones skipped) and
  issue comments, through GraphQL. GitLab: the MR, all discussions
  (`--paginate`) minus `system` notes, and your draft notes. An
  `individual_note` is a general comment; resolvability comes from the first
  note. GitHub threads take `isOutdated`. A GitLab position is outdated when
  its `head_sha` is not the MR's latest head and the line no longer maps to it
  (`git diff -U0 -M`); when its commits are not in the local repository,
  `outdated` is `null` (unknown). `sync` never fetches commits or writes to the
  repository.
- Merge: remote wins for posted text and resolved state, except two local
  changes that stay until `publish` sends them:
  - a resolve or reopen (`resolve_pending`)
  - the text of an edited posted comment (`edit_pending`)
- The review or comment that carries an approval, whose body is only a marker or
  the rendered text, keeps the approval text stored.
- Local fields (type, severity, triage, held, killed findings, anchors of our
  findings) and comments not yet posted stay.
- Remote threads match local ones by remote id
  and kind (a review, an inline comment and a general comment can share a host id on GitHub and
  Forgejo; GitLab matches a note and its discussion by id alone),
  then by a trusted `<!-- review-finding v1 id=<id> ... -->` marker in the first
  comment, then by a trusted `<!-- agent-review id=<local id> attempt=<attempt> -->`
  marker that `publish` adds to every body. That marker claims only a local
  comment in `posting` state with the same attempt id, never a `pending` one:
  another store's comment can carry the same local id (`h1/c1`). Unmatched threads are imported as
  `gh-t<comment id>` (review thread), `gh-r<review id>` (review body),
  `gh-c<comment id>` (general comment), `gl-n<note id>` or, on Forgejo, `fg-t`, `fg-r` and `fg-c` with the same meanings, with `-2`, `-3`
  added when that id is taken; an id is never reused, including a killed
  finding's. A GitLab discussion keeps its thread when a reply turns an
  individual note into a discussion. `publish`'s own review bodies are not
  imported.
- Trust: a marker or record counts only when its comment's author is the
  authenticated user, `editor` is null or that user, and (for a marker) it is
  in the thread's first comment. Untrusted ones import as plain comments.
  GitLab notes report no editor (the API has no `last_edited_by`, and
  `updated_at` also changes on resolve), so a maintainer could edit a note of
  mine unseen. On GitLab, records, `Re:` answers, and both `review-finding`
  and `agent-review` marker claims count only when the note's body matches
  a body this store sent (`sent` on the comment or record); anything else imports as a plain
  comment. A record posted from another clone thus never counts on GitLab.
  A record's `earlier` bodies count too: the run's own record comment from
  builds before the summary, and the summary text an edit replaces until the
  edit's attempt shows on the host. Only the last `agent-review` and
  `review-finding` marker of a body counts, and records only in the marker
  lines that end it, so text that quotes a marker claims nothing.
  Trusted records are stored under `records`; a trusted general comment ending
  in `Re: <thread id>` after `Fixed in <sha>` (or after an `agent-review`
  marker), or marked `<thread id>/c<n>` for `n` above 1 (a quote reply), answers that thread: it is added as a reply and, when the thread is
  not resolvable, resolves it as `fixed <sha>` (a `Fixed in` answer, also with
  the sha as a link) or `rejected: <reason>` (a `Won't fix:` or `Rejected:` answer; a quote
  reply's outcome line follows its quote block), or reopens it (any other answer).
- A draft note with a marker for a local comment and its attempt id marks it
  `posting` with its `draft_id`, so a later publish publishes it; a `draft_id` whose draft is gone
  is cleared.
- Threads and comments the host no longer returns are kept and flagged
  `deleted_remote: true` with `deleted_seen_at`; they are never dropped and
  are not open. The flag clears if they come back. A thread or comment counts as returned
  only under its own kind, so a surviving review with the same host id does not hide a
  deleted general comment (GitLab matches a note and its discussion by id alone).
- Malformed GitHub connection pages or repeated pagination cursors fail the fetch.
  The failed fetch leaves stored threads and publication retry markers unchanged.
- The authenticated login is cached in `.account.json` in the repository's
  store directory.

### Auto-sync

Review commands stay local by default. Set `pull = "auto"` to fetch before
`list`, `show` and `status`, and `push = "auto"` to publish after `run end`. Both are
per tracker and come from `[pull_requests]`, `[sync]` or the `[[tracker]]`; see
[Issues](#issues) for the table and the order. The values of `pull_requests` also govern
`agt pr`. Global settings live in `$XDG_CONFIG_HOME/agt/config.toml`; the main checkout's
`.config/agt.toml` overrides individual fields.

Automatic pulls refresh a known PR/MR after `max_age_secs` (default 300).
Unknown or closed PRs/MRs are looked up at most once per interval. Without a
tracker and with unsupported hosts, reads stay local. Only the tracker `agt` picks without being told (the one of
`origin`) is synced. `.auto-sync.json` remembers failed
requests and unsuccessful branch lookups.

Automatic publication saves the completed run first. It sends only that run's
eligible findings, comments and record, excluding unrelated queued content.
The completed run can attach to an existing PR/MR within the same command.
Ownership, approval and review-completion checks still apply. agt never creates
PRs/MRs automatically.

Automatic remote work has a 15-second aggregate limit. Failure prints a warning
and preserves the successful local operation. Pending publications remain available
for explicit `publish`; automatic publication never forces conflicts or ownership overrides.
A push may fetch remote state for reconciliation even with automatic pulls disabled.

`--offline` and `AGT_OFFLINE=1` prohibit automatic and explicit review network calls.
Explicit `sync` and `publish` otherwise remain deliberate network operations,
independent of automatic settings. Explicit sync has no automatic time limit.
An unreadable configuration prevents automatic network work and names its error;
local reads continue.

## Publish

- Sends only when `push` is `manual` or `auto` for the tracker (`[pull_requests]`, `[sync]` or
  the `[[tracker]]`, see [Issues](#issues)). With `off`, the default, it stays local: it exits 0,
  posts nothing, prints why on stderr, naming the key, and returns `kept_local`; `--approve`
  still records the approval. `--remote <name|host/repo>` picks another tracker than `origin`'s.
- Only on a PR/MR authored by the authenticated login, unless `--not-own`. On
  someone else's PR/MR, `--not-own` posts only replies, resolves and reopens on
  threads imported from the host (other people's threads); our findings, local
  threads and the summary are listed under `skipped`. `--not-own --only
  <id,...>`, when the user asks for it, also posts the named surviving
  findings and local threads the user wrote, with their replies and resolves
  (naming them is the consent); the summary never goes to someone else's PR/MR.
  `--approve` (with `--formal` and `--body`) records the head approval before publishing;
  on someone else's PR/MR it is named for you.
- `--only <id>[,<id>...]` limits writes to those threads and their pending
  replies and resolves; every other thread and the summary are listed under
  `skipped`.
  `publish` syncs first, then posts in this order:
  1. New threads.
  2. A sync.
  3. Replies.
  4. Resolves and reopens.
  5. Edits and deletes of posted comments.
  6. The summary.
  7. A last sync to fill in ids.
- Posted: new surviving findings of ended passes (a locked pass's findings wait
  until a later `reveal` pass of the same cycle, or the run, has ended) and
  local comment threads, new replies, resolve and reopen changes, and the
  summary when a run ended since it was posted or its text changed. Never posted: killed findings,
  findings and QA threads resolved before they were posted (the summary counts them), QA
  threads of runs that ended before the target's `attached_at`, imported comments, local
  comments by another human author, and runs that ended before the target's
  `attached_at` (history from before the PR/MR) with their findings, replies,
  resolves and records (listed under `skipped`).
- `publish` also sends the edits and deletes of posted comments (`edit_pending`, `delete_pending`).
  `--only` and `--not-own` hold them as they hold the thread's replies.
  An automatic publish after `run end` sends only those of that run's agent comments.
- A finding opens with its kind and an emoji on a line of its own, then the text:
  `**🐛 bug (high)**`, `**❓ question**`, `**🎯 requirement**`, `**✏️ nit**`. An agent's
  comment, first or reply, ends with a footer in a grey quote, `> <sub>🔍 agt review · <model></sub>`
  or `> <sub>🧪 agt QA · <check> · <model></sub>` (a QA thread or comment); people sign
  nothing. Every body ends with
  `<!-- agent-review id=<local id> attempt=<attempt> -->`, with one attempt id
  per `publish` (`<attempt>` in a dry run). Finding threads also carry
  `<!-- review-finding v1 id=<finding id> sha=<reviewed sha> -->`.
- A thread anchored to lines of a file the PR/MR changes posts where those
  lines sit in its diff. Lines the diff does not show (an unchanged line outside the
  hunks, or lines a later commit changed, such as a fix) post as a thread on the whole file
  where the host has one, so it can be resolved: on GitHub a file-level review comment
  (`subject_type: file`), on GitLab a file discussion (`position_type: file`, or a diff
  discussion on the unchanged line with both line numbers); its first line names the lines.
  A GitLab position the host refuses posts as a general thread that names its lines; the
  draft note is deleted, and a draft left by an earlier attempt gets the same fallback. A
  file thread the host refuses is shown as an `error` under `posted`, and its finding stays
  unposted (an agent's finding on GitHub has no general comment to fall back to); that and
  the host's approval (above) are the only refusals `publish` reports and goes on from; any
  other refused write fails the publish. A thread on a file the PR/MR does not change posts as a general comment whose
  first line names its location. On GitHub an agent never posts a general comment: on someone
  else's PR a finding or comment there, or without an anchor, goes in the body of a review
  (one paragraph each, with its title and footer and its own
  `<!-- agent-review id=<local id> attempt=<attempt> -->` marker, so `sync` claims it after a
  lost response; a review of only a body when no in-diff comment goes out, and more such reviews
  when the paragraphs pass one body's 65,000 characters), where it cannot be resolved or
  answered in place. On your own PR a finding is listed in the summary with its whole text and
  an agent's plain comment is not posted (`skipped` says so). A
  line range (`start_line`..`line`) posts only as one multi-line comment, with
  both ends on the new side of one hunk. Other threads without an anchor post as
  general comments.
- GitHub: in-diff comments go out as one `COMMENT` review per reviewed commit
  (`POST repos/<repo>/pulls/<n>/reviews`; comment ids are read back from the
  review), whose body is its marker after the comments that have no diff line (each with its
  own marker), with `start_line` and `start_side` for a range. Replies and resolves use the GraphQL
  `addPullRequestReviewThreadReply`, `resolveReviewThread` and
  `unresolveReviewThread` mutations; your reply to a general comment is a new
  issue comment in GitHub's quote form (`> <first line>`, `> — @<author>, [comment](<url>)`,
  then your text). An agent's reply to one is not posted.
- Edits and deletes of posted comments use the routes below.
  - GitHub: `PATCH` or `DELETE` of `repos/<repo>/pulls/comments/<id>` for a diff comment.
    A general comment uses `repos/<repo>/issues/comments/<id>`.
  - GitLab: `PUT` or `DELETE` of `.../merge_requests/<n>/notes/<id>`.
  - Forgejo: `PATCH` of `repos/<repo>/issues/comments/<id>`, also for a diff comment.
    `DELETE` of that route answers 204 but keeps a diff comment.
    A diff comment goes through its review: `DELETE repos/<repo>/pulls/<n>/reviews/<review id>/comments/<id>`.
    With no known review id, `skipped` names the comment and the delete stays pending.
- Each change appears under `posted` as `edit` or `delete`.
  - An edit sends the text a post would send: title, footer and markers.
    It keeps the `path:line` line of a comment placed outside the diff.
    It keeps the quote of a reply the host cannot attach to its thread.
  - A reply posted as a plain comment changes as a general comment.
    This includes a reply on the thread of a review's body.
  - A paragraph of a review's body cannot change alone.
    An example is a `--not-own` finding on GitHub or Forgejo.
    `skipped` names it once, and the change stays pending.
  - A comment or thread the host does not have is only cleared here (`local_only`).
    A `DELETE` the host answers with 404 counts as done (`gone`).
  - A deleted comment leaves the store, and its thread when it was the last comment.
    Replies of a deleted opener stay in the thread.
    The next `sync` links the thread again.
- GitLab: in-diff comments are draft notes at the latest MR diff, each
  published on its own (never `bulk_publish`), with a `line_range` for a range
  (line codes are the SHA-1 of the path plus the old and new line counters).
  General comments are discussions;
  replies are discussion notes; resolves are `PUT .../discussions/<id>`. The
  summary is a plain note, so it never blocks merging.
- In-diff means the line is in a hunk of `git diff -U3 -M` between the PR/MR
  base and the reviewed commit (GitHub) or MR head (GitLab, after mapping the
  line to it); when the commits are not local it is out of diff.
- Review and QA summaries are separate general comments per PR/MR. Each covers only the runs
  of its kind. The review summary holds review findings, `Not reviewed` commits and
  `🔍 approved`. The QA summary holds QA findings, failed checks, the checks table and
  `🧪 QA approved`. Each is posted with the first ended run of its kind. It is edited in place (`PATCH .../issues/comments/<id>` on GitHub,
  `PUT .../notes/<id>` on GitLab). It is posted anew when the host no longer has
  it. The whole PR/MR, whatever `--run` selects to post. Its headline is the only status:
  `**⚠️ <N> to fix** at `<head>`` (plus ` · <n> commits not reviewed`),
  `**⏳ <n> new commits not reviewed** at `<head>`` when nothing is open but a PR/MR
  commit no run read, or `**✅ Nothing to fix** at `<head>``, then ` · 🔍 approved` in the review summary (only while no open finding blocks
  approval) or ` · 🧪 QA approved` in the QA summary, for approvals of that head. When the PR/MR head is not
  in the local repository, `<head>` is the newest head a run read and the head is listed under
  `Not reviewed` as not in the local repository. "To fix" counts open findings and current
  failed or blocked QA checks no open thread explains, each in the summary of its kind;
  out-of-date checks never count. Each
  item is one line: the emoji and the first sentence in bold, then severity, `Waiting on
  the PR author`, `QA: <check>`, the place (`path:line` or `whole PR`), `Related: <issue>`
  and `[thread](url)`; a finding that is not posted as a thread has its whole text quoted
  under the line.
  `Not reviewed: ...` names the commits no ended run read, also one that ended before the
  target's `attached_at`: that run stays unposted and unnamed, but its commits count as
  reviewed. Findings moved to issues are listed under **📋 Follow-up issues**. A collapsed
  Details section holds the QA checks table (a result that tested an older head says
  `(out of date)`) and the closed findings with their outcome,
  with a count of those closed before they were posted. After approval, the follow-ups and
  closed findings drop (a finding closed before the approval stays dropped after a later
  push, by the time it was closed, and a blocking finding opened since shows them again); only the QA table stays in the QA summary. A grey footer names the agt version, what
  ran (🔍 review or 🧪 QA), the reviewers and their models, and the review time. A summary
  longer than 65,000 characters continues in part comments, split at item boundaries and
  edited in place: `<!-- agent-review id=summary/p<N> attempt=<attempt> -->` (`qa-summary/p<N>`
  for the QA summary), each starting `Part <N> of the agt summary` (`agt QA summary`) and
  holding items only; the summary ends with a pointer to them. The summary ends with one
  `<!-- review-record v2 id=<run> head=<repaired head> reviews-at-head=<N> open=<O> -->`
  per run it covers and `<!-- agent-review id=summary attempt=<attempt> -->`. The QA summary
  ends with one `<!-- qa-record v1 id=<run> head=<head> -->` per QA run and
  `<!-- agent-review id=qa-summary attempt=<attempt> -->`. A QA summary hides its closed
  findings once the head has a QA approval. An open QA finding keeps them shown.
  `N` counts the run's passes covering the repaired head by the same rules as
  `status`. Each covered run's `record` names the summary comment and its `parts`.
- Concurrent `publish` commands for one repository and PR/MR run one at a time.
  Each command syncs after waiting, so it does not repeat earlier writes.
- Crash safety: each item is saved as `posting` with the attempt id and the
  exact body it sends (`sent`) before its write and gets its remote id right
  after. A rerun syncs first and matches
  `posting` items by their `agent-review` marker before retrying, and publishes
  a GitLab draft that was created but not published. A `posting` item that a
  sync finds neither as a note nor as a draft goes back to `pending` (keeping
  its attempt id), so it is retried or can be killed.
- `--dry-run` syncs in memory and prints every payload, including the
  summary; it writes nothing to the store, the repository or the forge.

## Store

Review files live in `<main-checkout>/.agt/reviews/`. Linked worktrees use the same
store automatically, even when commands run from a subdirectory. The stored
repository identity remains `<host>/<owner>/<repo>` from `origin`, or
`local/<name>-<hash>` without one. Outside a checkout, or without an available
non-bare main checkout, issue and review commands fail clearly.

Git's common directory holds a private `agt-repository-id` shared by linked worktrees.
It keeps migration and backup ownership stable when the checkout moves.

Records an older agt kept under `$XDG_STATE_HOME/agents/reviews/` and `agents/issues/`
are no longer imported; `agt cleanup` still prunes them by age.
Tasks, session indexes, ports and backups
remain global. Add `/.agt/` to your global Git ignore; agt does not edit that file.

Each target is one JSON file, mode 0600, in a 0700
directory. Writes take a per-target lock (`.<key>.lock`), write a temporary
file in the same directory, fsync it and rename it over the target. Symbolic
links are refused. After `sync`, the key is `gh-<number>` or `gl-<iid>`. Other JSON
documents in a repository directory (their `kind` is not `branch`, `range` or `commit`)
are ignored. A file with a newer `version` than the binary supports is refused with a
message to upgrade, and so is writing a file that holds fields the binary does not know.

The current `version` is 2. It adds `edit_pending` and `delete_pending`, written only while set.
Version 1 files load unchanged and are saved as version 2. That upgrade changes no document
content, so it takes no backup. An agt from before version 2 refuses the file.

Target file:

```json
{
  "version": 2,
  "revision": 7,
  "key": "branch-feat%2Flogin-1a2b3c...-1792152000-5d6e7f...",
  "repo": "github.com/owner/repo",
  "kind": "branch",
  "branch": "feat/login",
  "branch_birth": "1792152000 5d6e7f...",
  "base": "1a2b3c...",
  "head": null,
  "default_branch": "develop",
  "created_at": "2026-10-16T12:00:00Z",
  "updated_at": "2026-10-16T13:10:00Z",
  "review": {
    "forge": "github", "host": "github.com", "repo": "owner/repo",
    "number": 42, "url": "https://github.com/owner/repo/pull/42",
    "state": "open", "closed_at": null, "head_branch": "feat/login",
    "head_sha": "5d6e7f...", "base_sha": "1a2b3c...", "start_sha": null,
    "author": "brandonocasey", "login": "brandonocasey",
    "synced_at": "2026-10-16T13:00:00Z", "attached_at": "2026-10-16T12:50:00Z"
  },
  "records": [
    { "run": "rv-zz99", "head": "5d6e7f...", "reviews_at_head": 2, "open": 0,
      "comment_id": "2001", "url": "https://github.com/...#issuecomment-2001",
      "created_at": "2026-10-16T12:45:00Z" }
  ],
  "runs": [
    {
      "id": "rv-7k2m",
      "started_at": "2026-10-16T12:00:00Z",
      "ended_at": "2026-10-16T13:10:00Z",
      "passes": [
        {
          "id": "c1p0", "cycle": 1, "number": 0, "kind": "full",
          "base": "1a2b3c...", "head": "5d6e7f...", "tree": "9f8e7d...",
          "dirty": false,
          "commits": [{ "sha": "5d6e7f...", "patch_id": "aa11..." }],
          "range_patch_id": "aa11...", "head_patch_id": "aa11...",
          "partial": false,
          "reviewers": [
            { "id": "r1", "model": "claude-opus-5-5", "effort": "xhigh",
              "harness": "claude-code", "harness_version": "2.1.296",
              "starting_context": "fresh" }
          ],
          "started_at": "2026-10-16T12:01:00Z",
          "ended_at": "2026-10-16T12:30:00Z",
          "locked": false,
          "major_found": true,
          "killed": [
            { "id": "rv-7k2m.c1p0.r1.f2", "type": "bug", "severity": "low",
              "anchor": null, "scenario": "...", "evidence": null,
              "tests_run": [], "post_reveal": false,
              "reason": "The guard moved to the caller.",
              "created_at": "2026-10-16T12:20:00Z" }
          ]
        }
      ],
      "repaired_head": "9e8d7c...",
      "repair": [{ "sha": "9e8d7c...", "patch_id": "bb22..." }],
      "reveal": null,
      "record": { "post": "posted", "attempt": "at-x1y2", "sent": "**✅ Nothing to fix** · ...",
                  "head": "9e8d7c...", "remote_id": "2002",
                  "url": "https://github.com/...#issuecomment-2002" }
    }
  ],
  "threads": [
    {
      "id": "rv-7k2m.c1p0.r1.f1",
      "type": "bug",
      "severity": "high",
      "anchor": { "path": "src/net.rs", "line": 42, "old_line": null,
                  "side": "new", "start_line": null,
                  "commit": "5d6e7f...", "tree": "9f8e7d..." },
      "resolved": true,
      "closed_at": "2026-10-16T12:45:00Z",
      "resolution": "fixed 9e8d7c...",
      "triage": "fixed",
      "held": false,
      "finding": { "run": "rv-7k2m", "pass": "c1p0", "reviewer": "r1",
                   "evidence": "...", "tests_run": ["cargo test net"],
                   "post_reveal": false },
      "comments": [
        { "id": "rv-7k2m.c1p0.r1.f1/c1",
          "author": { "kind": "agent", "model": "claude-opus-5-5",
                      "effort": "xhigh", "harness": "claude-code",
                      "harness_version": "2.1.296", "run": "rv-7k2m",
                      "pass": "c1p0", "reviewer": "r1" },
          "body": "Retry loop drops the last response when ...",
          "created_at": "2026-10-16T12:20:00Z",
          "post": "posted", "draft_id": null, "attempt": "at-q3r4",
          "sent": "**bug (high):** Retry loop ...",
          "deleted_remote": false, "deleted_seen_at": null,
          "remote": { "id": "1001", "url": "https://github.com/...#discussion_r1001",
                      "login": "brandonocasey", "is_me": true, "editor": null,
                      "review_id": "5001" } },
        { "id": "rv-7k2m.c1p0.r1.f1/c2",
          "author": { "kind": "human", "login": "Brandon", "git_name": false },
          "body": "Fixed in 9e8d7c6.", "created_at": "2026-10-16T12:40:00Z",
          "post": "pending", "remote": null, "draft_id": null, "attempt": null,
          "sent": null, "deleted_remote": false, "deleted_seen_at": null }
      ],
      "remote": { "kind": "review-thread", "id": "PRRT_kwDO...", "url": "...",
                  "resolvable": true, "outdated": false, "path": "src/net.rs",
                  "old_path": null, "line": 42, "old_line": null,
                  "original_line": 42, "start_line": null,
                  "original_start_line": null, "side": "new",
                  "commit": "5d6e7f...", "review_state": null },
      "resolve_pending": true,
      "deleted_remote": false,
      "deleted_seen_at": null,
      "created_at": "2026-10-16T12:20:00Z",
      "updated_at": "2026-10-16T12:40:00Z"
    }
  ]
}
```

Anchors carry `commit` when the line numbers refer to a commit; for uncommitted
work `commit` is `null` and `tree` names the reviewed tree (`run end` fills in
`commit` once `HEAD` has that tree). Human thread ids are `h<n>`; finding ids are
`<run>.<pass>.<reviewer>.f<n>`. Comment ids are `<thread id>/c<n>` for local
comments and `remote-<id>` for imported ones. Comment `post` is `pending` for
comments written locally, `posting` while `publish` writes it (`attempt` names
the try, `sent` the exact body; `draft_id` a GitLab draft), and `posted` once
the forge has it; `remote` and the target's `review` and `records` are filled by
`sync`. Imported threads have no `anchor`; their position is in `remote`.

## Finding input

`pass end --findings` reads one JSON object or an array of them (or the object form
described above). Unknown fields are rejected, and a parse error lists the fields.

| Field | Type | Required | Meaning |
|---|---|---|---|
| `type` | `bug`, `question`, `requirement`, `nit`, `comment` | yes | Finding class |
| `severity` | `high`, `medium`, `low` | for `bug` | Bug severity |
| `scenario` | string | yes | Failure scenario; becomes the first comment; `body` is an alias |
| `path` | string | with any line field | File, relative to the repository root |
| `line` | integer | no | New-side line; omit with `path` for a file-level finding |
| `start_line` | integer | no | First line of a new-side multi-line range ending at `line` |
| `old_line` | integer | for `side: old` | Old-side line |
| `side` | `new`, `old` | no | Default `new`, or `old` when only `old_line` is set |
| `evidence` | string | no | Evidence for the finding |
| `tests_run` | array of strings | no | Tests or commands the reviewer ran |
| `post_reveal` | boolean | no | Found during the cycle 2 reveal |
| `killed` | boolean | no | `true` stores it as a killed finding on the pass |
| `reason` | string | when `killed` | Why it was killed; only for killed findings |
| `issue` | string | no | A related issue on the host (`owner/repo#12`, `#12` or `12`), as `comment --issue`; not for killed findings |

```json
[
  { "type": "bug", "severity": "high", "path": "src/net.rs", "line": 42,
    "scenario": "Retry loop drops the last response when ...",
    "evidence": "src/net.rs:42 breaks before storing.",
    "tests_run": ["cargo test net::retry"] },
  { "type": "bug", "severity": "low", "path": "src/net.rs", "old_line": 17,
    "side": "old", "scenario": "Removed guard was needed.",
    "killed": true, "reason": "The caller checks it." }
]
```

Line numbers refer to the pass's reviewed state: its head commit, or its tree
for uncommitted work. The output lists the new ids under `added` and
`killed`.

## Tasks

`agt task` takes `create`, `list`, `show`, `edit` and `delete`; `agt task --help` lists them. The id is
the one positional argument: `agt task create <id> --objective ...`, `agt task edit <id> --revision N ...`.
`update` is the old name of `edit`. `list` prints `{count, tasks}` and takes `--limit` and `--status` (`active`, `paused`, `blocked`, `complete`; comma separated or repeated).
`delete ID` prints a plan without `--yes` and changes nothing.
With `--yes` it removes the record and adds `deleted`; the lock file goes with the next `agt cleanup`.
Times print as `created_at`, `updated_at` and, on each check and correction, `recorded_at`.
`edit` also records a completed check with `--check-name` and `--check-result` (both required
together), optionally `--check-code-revision` (default: the task's HEAD as this update records it),
`--check-inputs` and `--check-environment` (default: the platform and host name); the update and
the check are one revision bump.
`create` and `edit` share these free-text fields:

- `--parent-pr`: the PR.
- `--target-branch`: the branch the work lands on.
- `--task-boundary`: what the task may touch.
- `--next-step`: what comes next.

Each is stored as given, and a PR is not resolved or checked. Each is `null` until set. A value
must be non-empty text of at most 16384 bytes. `edit` replaces the stored value.

`--authorization` says where the user's authorization for the work came from. `--scope` says
what it covers. They are stored together as `authorization.provenance` and
`authorization.scope`.

`create --authorization` sets the scope to `unspecified` unless `--scope` is given.
`create --scope` alone stores nothing.

`edit` keeps the value it is not given. It fails with exit 6 when either value would still
be missing, such as `--scope` on a task created with no authorization. `edit --correction
TEXT` appends `{text, at}` to `corrections`, the user's corrections.

Arguments are parsed like every other `agt` command, so a usage error (a missing value, an
unknown flag or command, a bad `--status`, a `--revision` below 1, no command at all) exits with
2 and clap's message; other errors exit with 6.

Task records are one pretty-printed JSON file each in `$XDG_STATE_HOME/agents/tasks/<id>.json`
(mode 0600, directory 0700), guarded by a `.<id>.flock` file (an advisory lock that goes when the process dies) and a `revision` that every
write must name (record `version` 1). The keys are camelCase, such as `updatedAt`. Every `agt task` command prints snake_case keys (`updated_at`). It indents at a terminal and compacts when piped, like other commands. The command that finds and searches sessions is
`agt sessions search`.

## Offline

The root `--offline` flag (or `AGT_OFFLINE=1`) keeps agt from running `git fetch`, `git ls-remote`
and `git push` and from calling `gh` or `glab`. A step that only refreshes is skipped; a command
whose answer comes from the remote refuses with `offline mode forbids <what>` (exit 6) before it calls anything.

| Command | Under `--offline` |
| --- | --- |
| `pr` (all), `ci` (all) | Refuse. |
| `review sync`, `publish`, `status --sync`, `list --sync` | Refuse. Other review commands stay local: no automatic pull before a read, no automatic publish at `run end`. |
| `issue sync`, `issue push` | Refuse. Other issue commands stay local: no automatic pull or push. |
| `branch check` | `--checks pushed` refuses (the remote tip and the PR/MR are the answer, also by default). `--checks landable` weighs the local default branch only and fetches no remote. |
| `worktree create` | Weighs the local default branch only. A branch with no local branch and no `origin/<branch>` tracking ref refuses unless `--from` is given, since only origin can say whether it exists. Submodules are cloned over no network transport: one whose URL is a local path (including one the main checkout has already registered) is filled, any other is skipped with a `warnings` entry and the hooks still run. |
| `worktree delete` | Checks as `agt cleanup --kind worktrees --offline` does: a tag that no commit elsewhere holds counts as unheld, so removal refuses naming it. |
| `worktree prepare`, `create --prepare` | Refuse when `mise install` or a lockfile install would run, since those download; `create --prepare` reports the refusal as a failed `prepare` step (exit 6) and still runs the create hooks, and a `--background` setup stays offline. `--hooks`, `--wait` and `--clone-deps` without other installs run. |
| `cleanup --kind worktrees` | No `ls-remote` for tags and no forge evidence. |
| `doctor` | Skips the `gh`/`glab` login checks. |
| `task`, `sessions`, `ps`, `secrets`, `wait`, `worktree list/port/restore` | Local already. `wait` and the worktree hooks run your commands, which agt does not restrict. |

## Branch

`agt branch check` runs push and merge checks and prints one JSON report.

```sh
agt branch check [BRANCH] [--checks pushed,landable] [--remote NAME|HOST/REPO] [--base BRANCH]
```

`check` runs both checks by default. `--checks pushed` or `--checks landable` selects one.
Its `checks` object holds each check's `status` and `report`, or `error` when it fails
(for a single selected check too). Every selected check runs even when one fails. The exit status
prioritizes errors (1), then conflicts (5), then an unpushed branch (4), otherwise success (0).
`--remote` applies to the pushed check: a git remote name or a tracker as `host/repo`; without it the
tracker is chosen as `agt pr` does (the tracker of `origin`, else the only one; several trackers and
no `origin` is an error in the check's report that lists the `--remote` choices) and its git remote
is compared, `origin` when no tracker names one. `--base` applies to the landable check. `--offline` refuses the pushed check (see [Offline](#offline)).

`BRANCH` defaults to the current branch. The `pushed` check asks the remote for the commit of
`refs/heads/<branch>` and fetches it when needed. It then compares it with the local tip: `state` is `equal`, `ahead`, `behind`,
`diverged` or `missing` (not on the remote), with `ahead` and `behind` counts. `uncommitted`
counts the changed paths of the worktree that has the branch checked out (null when none does).
When an open PR/MR of the branch exists in the repository of that tracker (none when the repository has no usable remote), `pr` holds its `number`,
`url`, `head`, `head_matches` (its head equals the local tip) and `pipeline` (`sha` and `exists`: a
check run, status or pipeline exists for the PR/MR head). When only the check or pipeline query
fails, the PR/MR fields stay, `pipeline.exists` is null and a warning names the cause. When the
forge lookup fails (`gh` or `glab` missing or not logged in), `pr` is null, a warning on stderr names the cause, and the exit
code follows the git state alone. Status 0 only when `state` is `equal` and
any PR/MR head matches; 4 otherwise.

The `landable` check compares the branch with `--base`, which defaults to the newest default base among
every remote's live default branch and the local one (the choice `agt worktree create` makes); under `--offline` the local one alone.
It reports `behind` and `ahead` counts, `conflicts` (the paths `git merge-tree --write-tree`
cannot merge) and `already_in_target` (commits of the branch whose patch the target has, from
`git cherry`). Status 0 without conflicts, 5 with conflicts.

## CI

`agt ci` waits for the checks of PRs, MRs, commits and Actions runs.
It can also wait for PRs and MRs to merge or close, and watch a PR or MR for the changes listed below.
It also lists failed checks and failing specs, reads one job's log and retries jobs.

```sh
agt ci wait TARGET... [--job NAME... | --merged] [--timeout TIME] [--interval TIME] [--max-interval TIME] [--remote NAME|HOST/REPO]
agt ci watch TARGET... [--on KIND,...] [--until WHEN,...] [--timeout TIME] [--interval TIME] [--max-interval TIME] [--remote NAME|HOST/REPO]
agt ci failures <TARGET> [--limit N] [--remote NAME|HOST/REPO]
agt ci log <JOB> [--tail N] [--match REGEX [--context N]] [--remote NAME|HOST/REPO]
agt ci retry <TARGET> [--failed | --all-jobs] [--remote NAME|HOST/REPO] [--dry-run]
```

`wait` takes one or more targets: GitHub `OWNER/REPO#PR[@SHA]`, GitLab `GROUP/PROJECT!IID[@SHA]`,
a PR or MR URL, a bare number, `#PR` or `!IID` in the current repository (the tracker `agt pr` picks: `--remote <name|host/repo>`, else the
tracker of `origin`, else the only one; several trackers and no `origin` fail and list the `--remote`
choices; no tracker at all is an error), and a
GitLab pipeline (`pipeline:ID` in the current repository, or its URL).
A bare number is a PR or MR, never a pipeline.

`log` and `retry` act only on jobs, so a bare number there is a job.
This is the one exception to "a bare number is a PR or MR".
`job:ID` names the same job, and `retry` also takes `pipeline:ID` on GitLab.

A commit is a target, so you can follow a push without a PR:

- `OWNER/REPO@SHA` waits on the checks and statuses of that commit on GitHub.
- `GROUP/PROJECT@SHA` waits on the pipelines of that commit on GitLab.
- `@SHA` waits on the commit in the current repository's tracker (GitHub, GitLab or Forgejo).

`@HEAD` names the commit checked out in the current repository. It follows any target: `#42@HEAD`, `OWNER/REPO@HEAD` or `@HEAD`.

A path of three or more parts is GitLab.
A path of two parts uses the forge of the current repository's tracker for it. Without one, it is GitHub.
A commit with no checks is pending for the first 120 seconds of the wait. After that it is blocked.
On GitLab the wait judges the newest pipeline of each ref and source.
Older superseded pipelines do not count.

A GitHub Actions run URL waits on that run's jobs and takes no `@SHA`.
The URL is `https://github.com/OWNER/REPO/actions/runs/N`.
Only `/job/ID` or `/jobs/ID`, `/attempts/N`, a slash, a query or a fragment may follow.
A run that has not completed stays pending while its jobs so far passed.
A failed job ends the wait.

Without `@SHA` on a PR, MR or pipeline the head read by the first
poll is pinned, and a later head is a change. `@SHA` or `@HEAD` on a PR or MR target is for right after a
push. The target stays pending (`waiting_for_pipeline`) until the head is on that commit. On GitLab,
a pipeline (or merged-results pipeline) must also be on that commit. `@SHA` may be abbreviated to 7 or more hex
digits, any case; it matches the head it is a prefix of and is pinned to that full SHA. A shorter
`@SHA` must equal the head, since it could also prefix the old head and pass the wrong commit.

GitHub targets read the PR and its checks in one GraphQL query. They watch only required checks when any are required; otherwise they watch all reported checks. When none are marked required, REST reads also identify missing required checks. Configured contexts must appear on checks GitHub marks required for this PR. A matching optional name cannot substitute for another app’s required check. When that query says the required checks passed, they also read the contexts the base branch requires over REST (its rulesets, 100 per page, and the protection `GET repos/{repo}/branches/{branch}` reports, which needs no administration access); a required context that has not reported yet keeps the target `checks_pending` and is listed in `missingChecks`, with `idle` saying whether no check in the rollup is running. A required job that starts late (a gate that waits for the other jobs) is given time: once the rollup has been idle with a context still missing for 120 seconds in a row, the target is `required_checks_missing` (needs action, exit 1) with `missingChecks`, instead of waiting out `--timeout`. Any check running again restarts those 120 seconds. The two reads are independent: a context either one lists still holds the target back when the other is refused. If a read is refused (403, 404 or "resource not accessible") and no listed context is missing, the passed state stands and carries `requiredContexts: "unreadable"`; any other failure of a read, such as a 5xx, a rate limit or a timeout, is retried like the rest of the poll. GitLab targets read the
MR, its head pipeline and the pipeline's jobs, on `GITLAB_HOST` or `glab config get host`.
Every call goes through the forge layer (`gh` or `glab`, replaced by `AGT_GH_BIN` and
`AGT_GLAB_BIN`). A timeout, a 5xx, a rate limit or a failed spawn is retried with the normal backoff and becomes a `query_error` after 5 in a row for a target; authentication and permission errors fail at once. Stdout gets one JSON event per line, each with `occurred_at`: `initial` and `change` per target when its
state first appears or changes, then one `final` event with every result and the failed jobs or
checks of each under `failed`. A result's `reason` is, for instance, `merged`,
`required_checks_passed`, `checks_pending`, `check_failed`, `check_cancelled`,
`manual_action_required`, `required_checks_missing`, `merge_conflict`, `head_changed`, `closed` or `query_error`. Defaults: 3600 seconds, a
15 second interval doubling up to 120 seconds. A GitHub head whose status check rollup holds no checks at all is `checks_pending` during the first 120 seconds of the wait (right after a push the checks may not exist yet) and `no_required_checks` after; a rollup that has checks but none required waits for all checks and passes or fails from their results. Exit status: 0 all targets passed or merged, 1 a
target needs action (failed, canceled, skipped or manual, merge conflict, head changed, closed), 2 usage, 3 timeout, 6 query or runtime error, 130 or 143 after SIGINT or SIGTERM. If a reader closes stdout (`| head -1`), the wait stops at its next event.
It polls no more and prints no error. It exits 0, as it has no result yet.
A pipe that closes at the `final` event keeps the exit status above.

An open PR or MR that conflicts with its base branch ends the wait as `merge_conflict` (exit 1), whatever its
checks do, also with `--job` and `--merged`. Its `checks` and `failed` stay in the event. A conflict of a head
other than the pinned one does not count. Commits, pipelines and Actions runs have no conflict.
A host works out conflicts after a push. Until it has, checks that passed show as `mergeability_pending`
(`pending`). After 120 seconds without an answer the target passes.
Forgejo and Gitea report `mergeable: false` for a conflict, during that check, after a failed check and for every
draft. So there a conflict is two such polls in a row with the same head and base commits, and a draft never
shows one.

`--job NAME` (repeatable, never split on commas, exact and case-sensitive) waits only for the jobs of that name, for every target: on GitHub any check of the head, required or not, on Forgejo the statuses of the head, by exact context name, and on GitLab the jobs of the head pipeline, whose own status is ignored. All named jobs must pass (`required_checks_passed`); a failed one is `check_failed` or `check_cancelled` and is listed under `failed`. A named job that has not appeared is `checks_pending` with `missingChecks` while checks run (GitHub and Forgejo: until no check or status of the head has been pending for 120 seconds; GitLab: until the pipeline stops running, including when it waits on a manual job), then `job_not_found` (exit 1). A named GitLab job that has not started when the pipeline is blocked, for instance behind a manual job, gives the pipeline's reason (`manual_action_required`, `check_failed`) at once. A named job that failed counts even when GitLab allows it to fail. A skipped job passes on GitHub and Forgejo (`skipping`) but needs action on GitLab (`unknown_check_state`). Without `--job` nothing changes.

`--merged` waits for each PR or MR to merge or close, whatever its checks do.
A merged target is complete. A closed one needs action and stops the wait (exit 1).
A target that cannot be read stops it as above.
So does an unknown PR or MR state (exit 1).
A merge conflict stops it too (exit 1).
Other states, such as `check_failed`, show as `pending` with their own reason.
No head is pinned: a push or rebase before the merge does not end the wait.
On GitLab it reads the pipeline's own status, not its jobs.
GitLab can hide jobs from users who can see the MR.
The `final` event's reason is `merged` once every target merged.
`--merged` takes only PRs and MRs without `@SHA`.
It cannot combine with `--job` (exit 2).

`watch` prints an event for each change of a PR or MR that is listed below. `wait` prints one result.
It takes the PR and MR targets of `wait`, with no `@SHA`, commit, pipeline or Actions run (exit 2).

Each poll reads the PR or MR and its checks (the state `wait` prints, with no `--job`). It reads
comments and reviews only when a kind that prints or ends the watch needs them. It compares what it read
with the poll before. What happened before the first poll is not replayed.
No head is pinned, so a push is an event, not the end of the watch.

Stdout gets one JSON event per line.
Each event has `occurred_at`, the time it was printed.
The kinds are:

- `initial` gives each target's snapshot, with `kind` `snapshot`. It has the state, draft flag, head, base,
  title, labels, requested reviewers, `conflicting`, checks status and reason, and the counts of comments
  and reviews.
- `change` is one difference.
- `final` gives the reason and where each target ended: `state`, `head`, `checks`, or `detail` for a read
  that failed.

A `change` has the `target`, a `kind` and the fields of that kind:

| kind | reported when | fields |
|---|---|---|
| `comment` | a comment is new or its body was edited | `id`, `thread` (`general`, `review_thread`, `discussion`), `url`, `author`, `body`, `path`, `edited` |
| `review` | a review is submitted, changes its state, or disappears; a review with no body counts, and on GitLab an approval is a review | `id`, `url`, `author`, `state` (the host's, `removed` once gone), `body`; a `removed` review has only `id`, `author` and `state` |
| `checks` | the checks changed or finished | the state `wait` prints (`status`, `reason`, `checks`, ...) |
| `push` | the head moved | `from`, `to`, `forced` |
| `base` | the base branch, or the base commit the host reports, changed | `from` and `to`, each with `branch` and `sha` |
| `state` | the PR was closed, reopened, merged, marked draft or marked ready | `change` |
| `conflict` | the PR gained or lost a merge conflict | `conflicting` |
| `labels` | labels were added or removed | `added`, `removed` |
| `title` | the title changed | `from`, `to` |
| `body` | the description changed | `from`, `to` |
| `reviewers` | review requests were added or removed | `added`, `removed` |

A value the host does not report is `null`, and a read that leaves a value out is not a change.
`conflicting` is `null` until the host has worked it out. On GitHub and GitLab `conflict` comes with the first answer.

On Forgejo a conflict is two polls in a row that say so, as for `agt ci wait`, and a draft shows `conflicting`
as `null`. So `--until conflict` on a Forgejo draft runs to the timeout. A Forgejo review request is not a review.

Comments are the human ones. GitLab system notes ("added 1 commit") are not comments. The user's own
GitLab draft notes are not read. Deleted comments are not reported. An edit is a changed body.
A GitLab note is tracked by its note id, so it stays the same comment when a reply turns it into a
discussion. On GitHub and Forgejo a comment that moves to another thread is not tracked.

`--on KIND,...` (also repeatable) limits the `change` events printed to those kinds; the default is all of
them. `initial` and `final` always print. When no kind that prints or ends the watch needs comments or
reviews, a poll does not read them. When no kind that prints or ends the watch is `checks`, and no
`--until` is `checks_done`, a GitLab poll reads the pipeline status only, not its jobs.

`--until WHEN,...` (also repeatable) says when the watch of a target ends. The default is `merged`.
`merged` is a merge. `closed` is a close or a merge. A kind (`comment`, `review`, `checks`, `push`,
`base`, `state`, `conflict`, `labels`, `title`, `body`, `reviewers`) ends it at the first event of that kind.

`checks_done` is every check finished, passed or not, with none still running. The checks reasons that
count are `required_checks_passed`, `required_checks_missing`, `check_failed`, `check_cancelled`,
`manual_action_required` and `unknown_check_state`. `no_required_checks` counts on two polls of the same
head in a row, since right after a push no check may have started.

`--until` looks at every event, printed or not. For `merged`, `closed` and `checks_done` it looks at the
first poll too. With several targets each must meet it, and a target that did stops being polled. The
`final` event's reason is `matched` once every target did.

Exit status: 0 every target met `--until` (or a reader closed stdout), 1 a PR or MR closed or merged before
it met `--until` (the `final` reason is `closed` or `merged`), 6 query error (the reason is
`query_error`; a failed read is retried like those of `wait`, 5 in a row), 3 timeout, 130 or 143 after SIGINT
or SIGTERM. The `--timeout` and `--interval` defaults are in [Waiting commands](#waiting-commands); `--max-interval` is 120 seconds.

`push` carries `forced`: `true` when the host says the head was force-pushed, `false` when it says it was
not, and `null` when it cannot tell. GitHub reads the PR's force-push events (a force-push with a push before
it and another after it, between two polls, may read as `false`), GitLab asks whether the old head is an
ancestor of the new one (`null` when the old commit is not in the project, as with some forks), and Forgejo
reads the `pull_push` entries of the PR's timeline (`null` when no entry lists the new head). The read is made only when the head changed. A read
that fails warns on stderr and leaves `forced` null; it does not stop the watch.

A poll makes the reads of `wait` plus the conversation reads:

- GitHub: the review threads, the reviews and the issue comments (three queries).
- GitLab: the MR, its discussions and its approvals.
- Forgejo: the reviews, their inline comments and the issue comments.

The GitHub checks query also asks for the title, description, draft flag, mergeability, base commit,
labels and review requests.

Compared with the removed `agt watch`, query-failure events no longer carry `command`, `exitCode` or `signal` (only `detail`), a deadline exits 3 instead of 124, usage errors exit 2 instead of 64, and a target needing action exits 1 instead of 2.

`failures` takes an MR (`123`, `!123`, `group/project!123` or an MR URL).
Without a project it uses the current repository, or the tracker `--remote` names.
It lists the failed and retried jobs of the head pipeline.
It also lists the failing specs in their logs (Playwright, WebdriverIO, Karma, Jest).
Each spec gets a verdict: `new`, `pre-existing`, `flaky`, `pending` or `unclear`.
It counts how often the spec failed in the last `--limit` (10) finished default-branch pipelines.

`failures` also takes a PR.
A GitHub PR is `OWNER/REPO#PR`, `#PR` or a PR URL.
A Forgejo PR is `#PR` or a PR URL.
A PR lists the failed and cancelled checks with id, name, state and link.
The summary line counts both; there are no verdicts, and `--limit` is ignored.
An Actions run URL or a commit is not a `failures` target.

On GitHub a PR also lists the failing specs in logs of failed Actions jobs.
A cancelled job's log is not read.
On Forgejo a PR lists the failing steps of failed Actions jobs when the server exposes the Actions jobs API.
The id of a GitHub check is the job id that `log` and `retry` take.

`log <JOB> [JOB_INDEX]` prints the last `--tail` (200) lines of one job's log.
It removes terminal escape sequences and other control characters.
It keeps tabs and newlines, and turns a lone carriage return into a line break.

With `--match REGEX` it searches the whole log and prints only the matching lines.
`--context N` adds the N lines before and after each match.
The lines look like those of `grep -n`: `12:match`, `13-context`, and `--` between groups.

Case matters unless the pattern starts with `(?i)`.
GitHub starts each line with a timestamp, and GitLab can too. On such a line `^` does not reach the message.

`--tail` then limits the found lines. Stderr says when it leaves some out, or when no line matches.
Both cases exit 0.

`<JOB>` is one of:

- a GitLab job URL (`https://HOST/GROUP/PROJECT/-/jobs/N`)
- a GitHub Actions job URL (`.../actions/runs/N/job/M` or `.../actions/runs/N/jobs/M`)
- a Forgejo/Gitea Actions job URL (`.../actions/runs/N/jobs/M`) or relative link (`/OWNER/REPO/actions/runs/N/jobs/M`)
- a Forgejo/Gitea run number and 0-based job index (`RUN/JOB_INDEX` or `RUN JOB_INDEX`)
- a job id in the current repository's tracker (as for `wait`, `--remote` picks it)

An unknown job exits 6, and a run is not a job. A URL of another shape exits 2 and lists the accepted shapes.

`retry <TARGET>` prints JSON that names what was retried.
The target is one of:

- a GitLab job URL, which starts that job again
- a GitHub Actions job URL (`/job/M` or `/jobs/M`), which reruns that job
- a GitHub Actions run URL, which reruns the failed jobs of that run (`--all-jobs` reruns every job)
- a GitLab pipeline URL, which retries the failed or canceled jobs of that pipeline
- a Forgejo/Gitea Actions job URL, relative link or `RUN/JOB_INDEX`, which reruns that job and the jobs that depend on it
- a Forgejo/Gitea Actions run URL (`.../actions/runs/N`), which reruns the whole run
- a job id, as for `log`

agt maps a Forgejo web run number to its API run id first.
Forgejo cannot rerun only the failed jobs of a run, so `--failed` is refused there and the default reruns the run.
A job rerun tries `POST .../actions/jobs/{job_id}/rerun` first (Forgejo).
On a 404 it tries Gitea's `POST .../actions/runs/{run}/jobs/{job_id}/rerun`, where `{run}` is the run's API id.
If every route answers 404, agt exits 6: the host has no rerun API.
Forgejo and Gitea releases before the rerun API was added lack it.

`--failed` names the default for a run or pipeline. `--all-jobs` reruns every job of a GitHub run;
GitLab can only retry failed or canceled jobs, so `--all-jobs` on a pipeline is refused.
`--all` is the old name of `--all-jobs`. Both flags are refused for a job.

`retry` writes to the host.
Before any call it is refused offline.
It is also refused when `push = "off"` was set explicitly for the tracker.
The writes of `agt pr` follow the same rule.
An Actions URL with a longer path is no target. It exits 2 and sends nothing.

## Forgejo and Gitea

Forgejo and Gitea are one forge to agt (`forgejo`; `gitea` in `hosts.json` means the same). Every
call is a `tea api` request (`AGT_TEA_BIN` replaces `tea`), so `tea` must be installed and logged in
to the host with `tea login add`. agt picks the login for a host from `tea logins list` and never
reads tea's configuration file. `codeberg.org` is known without a lookup; any other host is found
through `hosts.json` or a tea login. Without a login a call fails with `tea has no login for <host>`.
Reviews, issues, `agt pr`, `agt ci wait`, `agt branch check`, `agt cleanup` and `agt doctor` work as
on GitHub and GitLab, with these differences:

- Keys start with `fg-` (`fg-<number>` for a review target, `fg-t`, `fg-r` and `fg-c` for imported
  threads, reviews and comments, `fg-<host>-<owner>-<repo>` for an issue tracker).
- There is no thread object. In-diff comments on one file and line are one thread, rooted at the
  first. The API has no call to reply to or resolve a thread, so a reply is posted as a general comment
  that quotes the thread, and a local resolve stays local: `publish` lists it under `skipped` with
  `Forgejo cannot resolve threads; cleared locally`. A resolve made on the host syncs. The next
  `sync` reopens a thread resolved only locally.
- `agt pr` marks a draft with the `WIP: ` title prefix. Titles starting with `WIP:` or `[WIP]`,
  in any case, are drafts, also in `agt status`. The PR does not say whether auto-merge is
  on, so `auto_merge` is `"unknown"`. `merge --auto` schedules the merge with
  `merge_when_checks_succeed`; `auto-merge off` cancels the schedule (a 404 means none was set)
  and `auto-merge on` schedules it again with the method `merge --auto` recorded, `merge` by default.
- `agt cleanup` lets only the repository's own PRs make a branch `open` or `closed`: they are found
  among the open PRs first, then among every state; a fork's PR of the same name, or one whose head
  repository is gone, is ignored. On
  GitHub and GitLab a same-named fork PR still counts.
- `agt ci wait` reads the combined commit status of the PR head, or of a commit given as `@SHA`. Every status counts, a `warning` or `skipped` one as `skipping` (it passes); there is no
  required-check logic. Name the PR as `#<number>`; an Actions run URL is refused.
  `agt ci failures` lists the failed statuses of a PR and the failing steps of failed Actions jobs.
  `agt ci log` reads Forgejo/Gitea job logs via `/api/v1/repos/{owner}/{repo}/actions/jobs/{job_id}/logs`. `agt ci retry` reruns a job through `POST .../actions/jobs/{job_id}/rerun` (Gitea: `.../actions/runs/{run}/jobs/{job_id}/rerun`) and a run through `POST .../actions/runs/{run_id}/rerun`.
- Issues have no parent or child: `--parent` stays local and `issue push` skips it. Labels are set by name.
- The lists the API pages (pull requests, reviews, issues, labels, commit statuses) are read page by page
  (`limit` and `page`) until a short page; the page size is 50. The comments of an issue or PR and
  the comments of a review take no paging parameters, so one request reads all of them.
- `tea api` exits 0 whatever the host answered, so agt passes `-i` and reads the `HTTP/1.1 <status>`
  line tea prints to stderr: a status of 400 or more is an error that carries the status (a 404 on
  `auto-merge off` means no schedule). `tea` 0.12.0 is the first release with `tea api`
  and 0.13.0 the first with `-d`, which agt needs to send a request body; `agt doctor` warns about
  an older one.
- A tea login with a port (`https://git.example.com:3000`) serves a remote on that host name; a
  login on the exact host is preferred.

unverified: the JSON shapes (`tea logins list --output json`, the REST routes) come from tea's source
and the Forgejo API description. No test ran a real `tea` or Forgejo host; the test fake `tea`
(see [Testing](#testing)) answers as that source says tea does.

## PR

`agt pr` is one GitHub/GitLab/Forgejo-neutral command for the PR/MR of the current repository.
The forge comes from the tracker of the `origin` remote.
`--remote <name|host/repo>` or a PR/MR URL names another tracker; see [Issues](#issues).
`gh`, `glab` or `tea` (`AGT_GH_BIN`, `AGT_GLAB_BIN`, `AGT_TEA_BIN`) must be installed and logged in.

A forge call that fails with HTTP 401 or a missing login ends with the exact login command.
That is `gh auth login --hostname HOST`, `glab auth login --hostname HOST` or `tea login add --url https://HOST`.
A call whose tool is missing says where to install it.
`agt issue`, `agt review` and `agt ci` do the same.

These are refused when `push` was set to `off` for the tracker:
`create`, `update`, `close`, `reopen`, `comment`, `ready`, `merge`, `auto-merge` and `upload`.
`--local` works on local branches with no forge.
It is global, never automatic, and cannot combine with `--remote`; see [Local PRs](#local-prs).
Output is JSON.

```sh
agt pr [--remote R | --local] view [<n>|<url>] [--branch B]
agt pr list [--mine | --author USER] [--label L] [--branch B] [--state open|merged|closed|all] [--limit N]
agt pr create --title T [--body B|-] [--base BRANCH] [--draft] [--dry-run]
agt pr edit <n> [--title T] [--body B|-] [--base BRANCH] [--add-label L] [--remove-label L] [--draft[=false]] [--dry-run]
agt pr close <n> [--dry-run]
agt pr reopen <n> [--dry-run]
agt pr comment <n> --body TEXT|- [--dry-run]
agt pr ready <n> [--dry-run]
agt pr merge <n> --sha HEAD [--method merge|squash|rebase] [--auto] [--dry-run]
agt pr auto-merge off|on <n> [--sha HEAD] [--dry-run]
agt pr upload <file>... [--dry-run]
```

`--body -` on `create` and `edit` reads the body from stdin.

`list` prints `{count, prs}`.
`--state closed` lists PRs/MRs closed without a merge.
`--author USER` keeps the PRs/MRs that login opened, and `--mine` is the signed-in user.
A login has no whitespace, so a value with a space exits 2.

`--label L` keeps those that carry every label named, comma separated or repeated.
Matching ignores ASCII case for logins and labels.

Both filters go to the host.
So `list` returns up to `--limit` (default 100) PRs/MRs that match.
They are the newest that match, however old.
GitHub uses its search (`author:` and `label:`).
GitLab uses the `author_username` and `labels` query parameters.

Forgejo has no such query, so agt reads every page and keeps the matches.
`--limit` then counts the rows kept.

`close` closes a PR/MR without merging it, and `reopen` opens it again.
Each prints the PR/MR afterwards and leaves one already in that state as it is.
Each refuses a merged one (exit 6).

`comment` posts `--body` (`-` reads stdin) and prints `{number, url, commented}`.
A blank body exits 2.

`ready` marks a draft as ready for review, as `edit --draft=false` does.
It leaves a PR/MR that is no draft as it is.
All four take `--dry-run` and are refused when `push` is `off`, like `edit`.

They use GitHub's pulls and issues routes, and GitLab's `state_event` and notes.
Forgejo uses its pulls and issues routes.
With `--local` they are refused.
A local PR is the branch, and nothing stores a state or comment for it.

`show` without a number reads the PR/MR of `--branch` or the current branch (an open one first,
else the newest) and prints `number`, `url`, `title`, `state` (`open`, `merged`, `closed`),
`draft`, `head_branch`, `base_branch`, `head_sha`, `author`, `labels`, `auto_merge` (`on`, `off`, or `unknown` where the forge does not say, as on Forgejo)
with `auto_merge_method`, `queue` (the merge queue or train state, `null` when not
queued), `mergeable` (`mergeable`, `conflicting`, `blocked` or `unknown` while the forge computes it), the forge's own `merge_state` and `conflicts` (`false` for a Forgejo draft, which does not say whether it conflicts). `list` prints an array of the same rows
(newest first, at most `--limit`). `create` fails, printing the existing one, when the branch has an
open PR/MR. `merge` fails unless the PR/MR is open, not a draft and its head starts with `--sha`
(at least 7 characters), then sends the full head to the forge's own guard (GitHub `sha`, GitLab
`sha`); `--auto` merges when checks pass (GitHub needs `--method` unless auto-merge was on, and merges a
PR that can merge now at once, as gh does, unless its base branch requires a merge queue, where
auto-merge queues it; GitLab cannot rebase, and refuses `--method merge` on an MR with squash on, which GitLab would squash).

GitHub may report the merge state as `unknown` right after checks finish.
If it is `unknown` and the base has no merge queue, agt reads the PR again.
It reads up to five times, two seconds apart, 15 seconds in all.
`auto-merge on` does the same.

If it is still `unknown`, agt asks for auto-merge.
When GitHub refuses, agt adds to the error that the merge state was not computed.

Plain `merge` without `--auto` queues a PR whose base requires a merge queue.
It needs `--method` unless auto-merge is already on.

GitLab sends `auto_merge` and `merge_when_pipeline_succeeds` together.
A host before 17.11 then never merges at once.
`auto-merge off` calls `cancel_auto_merge`.
When the host answers 404, it calls `cancel_merge_when_pipeline_succeeds`.

`edit --draft` converts to a draft and `--draft=false` marks it ready for review. Branch lookups (`show`, `create`) ignore PRs/MRs from forks. `list --mine` asks the forge for your own PRs/MRs, so older ones are found.

`create` without `--base` needs a resolvable default branch, else pass `--base`. It never deletes the branch.

`edit --base` retargets the PR/MR and refuses a merged one before changing anything. GitHub and Forgejo send the base in its own request first. A refused base leaves the other fields unchanged.

`auto-merge off` records the method it disables in `$XDG_STATE_HOME/agents/pr/auto-merge.json`
(keyed by host, repository and number) and reads the state back; `auto-merge on` re-enables it with
the recorded method at the current head (or `--sha`); when the checks had already passed and the forge merges at once, it reports `merged: true`. A PR/MR in a merge queue or train is refused.
`upload` hosts each image (png, jpg, jpeg, gif, webp or svg) on the forge and prints an array of
`file`, `url` and `markdown`; paste the Markdown into the `--body` of `create` or `edit`. It checks
every file (exists, regular, not empty, image type by its name; a symlink counts by its own name) before the first upload, and when a later upload
fails it prints the finished ones before failing. The image belongs to the repository, not to a
PR/MR. GitHub (github.com only) takes the upload through its undocumented `user-attachments`
endpoint, which accepts a user token but not an app or installation token; GitLab uses the
project's Markdown uploads API through `glab api --form` (a glab release that has it) and returns
its own relative Markdown, with `url` made absolute from `full_path`.

Forgejo has no repository-level upload (it attaches files only to an existing issue or comment), so `upload` is refused there
before any call.

### Local PRs

`agt pr --local` treats a local branch as a PR against the local default branch. That is the first of these local branches: the one `origin/HEAD` names, `main`, `master`, `init.defaultBranch`.

It reads local refs. No remote is contacted, and nothing is pushed or sent to a forge. It skips tracker selection, the `--offline` refusal and the `push` write gate.

`--local` is never chosen for you, and it cannot be combined with `--remote`. A PR is addressed by its branch name. `show` takes the current branch unless a name or `--branch` gives one.

`list` shows open branches. `--state merged` or `--state all` changes that, and `--branch` limits it to one. `list --mine` keeps the branches whose tip author is `git config user.name`. It fails when that name is unset.

The `number` and `url` fields are `null`. `state` is `open` until the branch is an ancestor of the default branch. Then it is `merged`.

- `show`, `list`, `merge` and `auto-merge` work. `create`, `edit` and `upload` fail with a message. A branch stores no title, body, label or image.
- `merge <branch> --sha <head-sha>` moves the default branch to the branch tip. It creates no commit. Without `--method` it is a fast-forward only.

  `--method rebase` rebases the branch onto the default branch first and then fast-forwards. `--method merge` and `--method squash` fail.

  `git merge --ff-only` moves the default branch in the work tree that has it. Local changes are kept and never overwritten, ignored files included. When no work tree has it, a ref update moves it. The move is refused, with the reason and the command to retry, when:

  - the default branch is checked out in more than one work tree;
  - its work tree is missing (`git worktree prune`);
  - git is bisecting or rebasing it elsewhere;
  - the repository is bare;
  - a submodule pointer moves.

  The retry names `--method rebase` once the default branch has moved past the branch.

  The branch must not be checked out in more than one work tree. No rebase, merge, cherry-pick, revert or bisect may be under way in its work tree. A rebase the user started is never touched.

  `rebase` needs the branch checked out in exactly one clean work tree. No submodule pointer may move.

  No ignored file may sit where the rebase would write. That covers any path a branch commit writes. It also covers a file written where a directory holds ignored files. The same goes for a directory written where an ignored file is.

  It runs `git rebase` with hooks and user configuration as they are. Only autostash and `rebase.updateRefs` are forced off. A conflict is final: the rebase is aborted and the branch stays as it was. A rebase that stops without conflicts reports git's error and is aborted the same way.

  With `rebase`, the default branch's work tree must allow the fast-forward too. No rebase, merge, cherry-pick, revert or bisect may be under way there. No local change, untracked or ignored file may sit at a path the branch changes. Otherwise the merge is refused before the rebase starts.

  With `rebase`, a commit made on the branch during the merge stops it before landing.

  Closing keywords (`Fixes local-ab12cd`) are read from every commit message of the branch.
- `merge --auto` and `auto-merge on` record an intent in `$XDG_STATE_HOME/agents/pr/local-auto-merge.json`. The intent holds the branch, head sha, method and waiter id. It is keyed by the git common directory and the branch.

  Both poll every `--interval` (5 seconds), up to `--timeout` (270 seconds). They wait until all gates pass at the head. Then the branch lands. The gates are:
  1. checks: an `agt check run` pass is recorded for the head's tree. Its log is still there;
  2. review: the branch has a review at the head. No commit since the base is unreviewed. No blocking finding is open;
  3. approval: an approval is recorded at exactly the head (`agt review publish --approve`).
     Without a pull request tracker, the approval is recorded; the publish then fails saying so.
     That is enough for this gate;
  4. lands: the branch is ahead of the default branch. With `--method rebase`, the rebase preconditions hold instead.

  A gate that still fails after the wait exits 3. The JSON of the PR goes to stdout and each failing gate to stderr. The intent stays, so a rerun, or `auto-merge on`, waits again.

  After the gates passed, a failure is final and exits 6. Examples are a rebase conflict and a refused update.

  A newer call for the same branch replaces the older one. The older one stops with an error. `auto-merge off` clears the intent and stops the waiter. A waiter whose branch a plain `merge` landed reports the merge and exits 0.

  Moving the branch off the recorded sha clears the intent. So does plain `merge`.

  A lock per key keeps two calls from merging at once. It is the `.flock` file next to the document. The wait goes through the same clock as `agt wait`, so `AGT_NOW` makes it instant.

Failures print the error line and exit 6.

## Sessions

`agt sessions` reports on Claude Code transcripts (`~/.claude*/projects`)
and Codex rollouts (`~/.codex/sessions`, `~/.codex/archived_sessions`). Reports are text
tables at a terminal.
Piped, or with `--json`, `report` prints JSON.
The cost section is indented JSON with `rows`, `unpriced` and `fast_calls`.
See [Output and errors](#output-and-errors) for several sections.
`--format table` forces the tables.

```sh
agt sessions report [--sections cost,time,tools,cache-gaps,errors,denials,friction,agents,hooks] [--by agent,model] [--gap TIME]
                    [--json] [--tsv [--width N]] [FILE...]
agt sessions search [QUERY] [--session ID] [--limit N] [--file FILE] [--rebuild]
agt sessions show SESSION
agt sessions coverage
```

`report` prints the first seven sections by default (`agents` and `hooks` only when selected), or the selected sections in the given order. One
selected section prints without its heading, so `--sections cost --json` is the JSON alone, indented even when piped. It
discovers transcripts once and parses each transcript once for the selected reports.
`cost` is USD by `--by` group (`agent`, `model`, `project`, `session`, `file`, `harness`; one
session's cost is `--by session`, per-agent totals `--by agent`); `FILE...` prices those
transcript or stream-json files instead of the roots.

The tokens and USD of a stream-json file come from its `result` records. Claude Code writes one at the
end of each turn. Replies after the last one keep their own usage, whose output tokens are too low.

`time` splits wall-clock time by the same
`--by` groups: the time before each model response (`model`; a Codex response ends at its last
item), before each tool result (`tools`, which includes permission prompts) and before each of your
messages or answers to `AskUserQuestion` and `ExitPlanMode` (`you`; a wait over 30 minutes is idle
and left out). Time before an injected message, such as a task notification, a reminder or a
compaction summary, counts nowhere. `active` is model plus tools. Its `Slowest tools` table times each tool
from its call to its result, keyed as in `tools` (`Bash:git`, `Read:skills/rules`, `mcp:slack`),
with `failed` (error results other than permission denials, which `denials` lists) and `est tok`
(input and result tokens, estimated at four characters per token). `Slowest runs` lists single tool
calls, longest first, with their start, whether they failed, their estimated tokens, agent, session
and command (60 characters). A shell command's key skips leading `cd DIR &&`, `export`, `VAR=value`,
`env`, `time`, `nohup`, `command` and `timeout N` steps that a command follows and a `for` or `while` loop's head, and
adds the subcommand of `git`, `cargo`, `npm`, `mise`, `gh` and similar tools: `Bash:git status`.
Subagent time also counts in the main agent's `Agent` tool time. `tools` counts tool calls and the share of
cost their results carry. `--gap` sets the idle time of the cache-gaps section (a plain number is minutes). `errors` lists
tool errors and `denials` permission denials. `friction` lists interrupts, corrections, short
replies and repeated prompts; `--tsv` prints every user message instead, text cut to `--width`
(300). `--json` applies to the cost section and `--tsv` to the friction section.

`agents` reports sub-agent spawns for each harness, from the parent's `Agent` or `Task` call
(Claude Code) or `spawn_agent` call (Codex). Its first table groups spawns by agent type (Claude
`subagent_type`, Codex `agent_type`, else `general-purpose` or `default`) with the estimated tokens
of the prompts sent (total, average, largest) and of the results that came back to the parent
(a Claude spawn's tool result plus the `task-notification` of a background one; a Codex child's
`agent_message` or `subagent_notification`). Codex stores spawn prompts and replies encrypted, so
those are estimated from their size and Codex prompts are not compared line by line. `overlap`
counts the files that a parent and one of its sub-agents in the same session both read, with the
tokens the repeat reads cost (every read of the file but the largest) and the top files, as home-relative paths with
the reads on each side. It counts `Read` calls and shell reads of one absolute or `~/` file by
`cat`, `head`, `tail`, `sed` or `rg`/`grep`; a pipeline, a relative path or several files are not
counted. The last table lists prompt lines, trimmed and with whitespace collapsed, of at least 40
characters that occur in 3 or more spawn prompts, with their prompt count and total tokens, cut
to 120 characters. A Codex spawn that an older rollout makes from an `exec` script is counted from
the child rollouts that name the parent thread, with no prompt size. `hooks` lists Claude Code hook
outputs by event and command. Its rows count recorded outputs, not runs: a hook that prints
nothing leaves no record to count. The `outputs` column is how many were recorded; `to model` is how
many gave the model text, with the estimated tokens of that text (average, largest, total). Only
output that reaches the model counts: `hook_success` content of `SessionStart`,
`UserPromptSubmit`, `Setup` and `SubagentStart`, `hook_additional_context`,
`hook_blocking_error`, a blocking `PreToolUse` hook's `tool_result` text (`PreToolUse:<Tool> hook
error: [command]: ...`) and a `Stop` hook's feedback (`Stop hook feedback:` user text, listed under that name rather than a command); cancelled
hooks, non-blocking errors, system messages and the output of tool hooks do not. A hook output
copied into a resumed session counts once. The cadence column says how often the event fires: per
prompt, per tool call, per turn (`Stop`), per sub-agent, per start, per compact, else per event.
Codex rollouts record no hook output, so Codex gets one line saying so. Neither section prints
file contents or hook output.

`report` takes `--days N` (30) or `--since YYYY-MM-DD`, `--project TEXT`, `--scratch`
(scratch and probe projects are skipped otherwise), `--root DIR` (repeatable), `--limit N` (25 rows per table) and
`--harness all|claude|codex`.
A transcript last changed before the start date is not read. A root named with `--root` can hold either harness; a file whose
first line is a Codex `session_meta` is read as Codex.

Prices are built in (`src/sessions/model-prices.json`). An optional prices file replaces the rates of
each model it lists. It is `$XDG_CONFIG_HOME/agt/model-prices.json`, or the file `AGT_PRICES` names.

A model is looked up in the file first, so `claude-sonnet-4` there beats the built-in
`claude-sonnet-4-6`. The built-in table is used only when the file has no match. A built-in name also
covers dated names, such as `claude-opus-5-6-20260101`. It does not cover another version.

A cost that a stream-json file states wins over both. The rates then only split it by token type. A
model with zero rates still costs zero. A model in neither source is reported as unpriced, unless its
file states a cost.

The file is read once per report. A missing default file is fine. A missing `AGT_PRICES` file is an
error. So is an unreadable or invalid file.

The prices file is a JSON object with a `models` object that maps a model name to its rates in
USD per million tokens: `input`, `write_5m` and `write_1h` (cache writes with a 5-minute or
1-hour lifetime), `read` (cache reads) and `output`. A model name matches a transcript's model
when it equals it or is a prefix of it that ends before a `-`; the longest match wins. A model
may add `fast_multiplier`, which scales every rate for responses billed at `"speed": "fast"`,
and `over`, an object with a `prompt_tokens` threshold and its own rates that replace the
model's when the prompt (input plus cache tokens) exceeds it:

```json
{"models": {"claude-sonnet-4": {"input": 3, "write_5m": 3.75, "write_1h": 6, "read": 0.3,
  "output": 15, "over": {"prompt_tokens": 200000, "input": 6, "write_5m": 7.5, "write_1h": 12,
  "read": 0.6, "output": 22.5}}}}
```

Codex rollouts are read as Claude Code records: each billed `token_count` is one call, with
`input_tokens` net of cached tokens. A forked rollout's replay of its parent, everything before the
fork's first `thread_settings_applied` event, is left to the parent. Shell calls (`exec`, `exec_command`, `shell`)
count as `Bash`. An output starting `Script failed` or `aborted by user`, holding ` failed: `, with
a `Process exited with code N` or `Exit code: N` header line other than 0, or an `exec` script
result whose `exit_code` is not 0 is an error, read as Claude Code's `Exit code N`. Injected `AGENTS.md` and
`<environment_context>` text is not a user message, and `codex exec` prompts are left out of
`friction` as `claude -p` ones are. In `cache-gaps` a Codex cache miss shows as uncached input,
priced at the input rate. A session is labelled by the last 8 characters of its thread id (UUIDv7
ids start with a timestamp); a subagent rollout is grouped under its role and its parent's
session. Without `--root`, reports and `search` read the same directories: Codex's `sessions` and
`archived_sessions`, and each Claude Code profile's `projects`, `archive` and `archives` (links
followed). Reports therefore also count transcripts kept in the `archive` directories, whose
harness is read off each file's first line; `search` additionally reads the prompt history files.

`search` finds sessions and what was typed in them, with a private index
of the human turns in Codex and Claude transcripts, prompt history files and
`--file` in `agents/tasks/session-index/` (version 6): `manifest.json` and one file per source under
`shards/`. A run rewrites only the shards of changed sources. An older `index.json` is removed,
and its sources are scanned again. Every run first updates the
index incrementally; `--rebuild`, a rewritten file or another index version scans again. `sessions coverage`
prints the coverage as JSON (`updated_at`, the counts of files,
turns and unreadable sources). `sessions show SESSION` prints the session's
sources and turn count and fails when the session is not found.
`search --session ID` with no query and `search --query TEXT` are the old forms of those commands.

A query prints `{count, results}`.
It holds up to `--limit` user turns that contain it (1 to 1000, default 20).
The query is the argument. Matches are case-insensitive, newest first, with the turns around
each. The coverage is one JSON line on stderr.

Epoch times and date strings print as RFC 3339 UTC with seconds under `created_at`. Epoch times are seconds or
milliseconds, as a number or a string of digits. Other values print as the transcript
wrote them.

A subagent's own user turns are not indexed, since its parent sent them. This covers Claude Code
`isSidechain` records and Codex `subagent` rollouts. Turns it inherits from its parent are still
indexed.

`--session` limits the search to that session, whose transcripts are found wherever they are. A
search without it leaves out inherited turns, which a fork replays from its parent (marked
`inherited`).

There is no limit on files or bytes: a run reads every transcript, and the coverage has no
scan or byte limit fields.

## Ps

`agt ps [--format json|table] [--limit N] [--watch ...]` lists the agents running now, one row each, busy first and then longest in
their status. A Claude Code session is a record in `~/.claude*/sessions/<pid>.json` (and
`$CLAUDE_CONFIG_DIR/sessions`) whose pid runs with a matching `procStart`; a stale record or a reused
pid is not listed. A row has `pid`, `name`, `kind`, `status` as Claude Code wrote it (`busy`, `idle`,
`shell` or `waiting`), `status_secs` (how long in that status), `waiting_for` (the text Claude Code
records with `waiting`, such as `dialog open`), `cwd`, `repository` (the main checkout), `branch`,
`worktree` (the linked worktree holding `cwd`, else `null`), `session`, and from the session's
transcripts `model` and `context_tokens` of the last call of the main agent and `usd` spent so far,
subagents included. Their transcripts are read through a private cache under
`$XDG_CACHE_HOME/agents/transcript-calls`, so a run parses only new bytes.
`agt cleanup --kind files` deletes entries untouched for 30 days. `usd` is `null` when neither price source lists any of the
session's models. It is also `null` when the file cannot be read. One warning goes to stderr, and the
agents are still listed. `unpriced_calls` counts calls to models neither source lists. The table shows `unpriced` then, and `12.34+` for a
partial sum. `--json` prints `{"agents": [...]}`.

Running `codex` processes are listed too, with `harness: "codex"` and no name or kind. Codex
writes no live record, so the session is the newest rollout in `~/.codex/sessions` whose
`session_meta` `cwd` equals the process's working directory and that changed after the process
started. A subagent's rollout does not count. When no rollout matches, several `codex` processes
share the directory, or the platform cannot read the process's directory, `session` is `null` and
`note` says why. A matched session is `busy` when the last `task_started` event in the end of its
rollout has no later `task_complete` or `turn_aborted`, else `idle`; `status_secs` counts from
that event's timestamp (only the file's last 256 KiB is read).

`agt ps --watch [--until CHANGE] [--timeout TIME] [--interval TIME]` polls every `--interval` (default 5s).
It prints one JSON line per event for Claude Code sessions.
It has no time limit unless `--until` or `--timeout` is given.
Then it stops after `--timeout` (270s unless given) and exits 3.

The first line is `{"event": "initial", "occurred_at", "count", "agents"}`.
A `change` line is `{"event": "change", "kind", "occurred_at", "pid", "agent"}`, with `agent` the row.
`kind` is `blocked`, `cleared` or `ended`.
`blocked` means the session has been `waiting` for 60 seconds, once per waiting stretch.

`cleared` means a blocked session left `waiting`, with `reason` `answered`.
It also means a new waiting stretch replaced it, with `reason` `new_prompt`.
`ended` means its process is gone.

`--until` takes those kinds, comma separated or repeated.
It stops with exit 0 at the first change that matches.

The last line is `{"event": "final", "reason", "occurred_at", "count", "agents"}`.
Its `reason` is `matched` or `timeout`.
A session still running but missing from one poll keeps its state.
It is not reported `ended`.

## Worktrees

`agt worktree` creates git worktrees on the newest default base, installs their dependencies,
gives each a dev-server port, lists them, removes one after backing it up, sweeps away landed work, and restores a backup.
Output is JSON.

```sh
agt worktree create BRANCH [--from C] [--path P] [--prepare] [--no-hooks] [--background]
agt worktree create NAME --detach C [--path P] [--prepare] [--no-hooks] [--background]  # no branch, e.g. a review
agt worktree prepare [BRANCH|PATH] [--clone-deps]  # install dependencies from the lockfiles
agt worktree prepare --hooks [BRANCH|PATH]  # rerun only the create hooks, no installs (after a failed one)
agt worktree prepare --wait [BRANCH|PATH] [--timeout TIME] [--interval TIME]  # wait for the background setup `create --background` started
agt worktree port [BRANCH|PATH] [--env]    # a stable dev-server port
agt worktree list [--all-repos] [--merged] [--dirty] [--limit N]  # this repository's linked worktrees, or every repository under the roots; --merged keeps those whose HEAD is in the default branch, --dirty those with modified or untracked files
agt worktree delete BRANCH|PATH [--yes] [--no-hooks] [--force] [--stop-daemons]  # without --yes: print the plan, change nothing; untracked files or a HEAD on no branch (outside an ignored path) block it unless --force, which drops them (no backup keeps them)
agt cleanup --kind worktrees [--all-repos] [--yes] [--offline] [--dirty] [--recent] [--stop-daemons] [--worktree NAME-OR-PATH]...  # remove landed worktrees, delete landed branches
agt worktree trust [BRANCH|PATH]        # trust the repository's [worktree.hooks]
agt worktree trust remove [BRANCH|PATH] [--yes]  # forget that trust; a plan without --yes
agt worktree trust list [--limit N]       # trusted files and whether each still matches
agt worktree restore ID [--path P]          # recreate the worktree and its uncommitted files
agt worktree backups list [--limit N]     # list backups
agt worktree backups show ID              # one backup; --full lists file_modes and deleted
agt worktree backups delete ID [--yes]  # delete the backup's file, even if unreadable (an older backup: its ref and directory)
```

Hooks run shell commands around a worktree's life. Set them globally in `$XDG_CONFIG_HOME/agt/config.toml`; the main checkout's `.config/agt.toml` overrides each key (`create`, `remove`) as a whole:

```toml
[worktree.hooks]
create = ["npm run build"]   # after `create` makes a new worktree (not a reused one)
remove = ["docker compose down"]  # before `delete --yes` or `cleanup --yes` backs the worktree up
```

Each entry runs as `sh -c <entry>` in the worktree root, one after another, stopping at the first failure; stdin is empty and the output goes to a log under `$XDG_CACHE_HOME/agents/output/`. The environment has `AGT_HOOK` (`create` or `remove`), `AGT_WORKTREE`, `AGT_MAIN_CHECKOUT`, `AGT_BRANCH` (empty when detached) and `PORT`: a `create` hook records the worktree's port first (as `agt worktree port` does), a `remove` hook gets the port only when one is already recorded. `create` reports them under `hooks` (`create`: the steps with `command`, `exit`, `ok`, `duration_ms`, `log`; `ok`) and exits 6 when one fails; `--no-hooks` skips them. A failing `remove` hook is an error: nothing is backed up or removed. The removal checks run again after the `remove` hooks, so work a hook leaves behind (a nested repository that git does not ignore, say) still blocks the removal. The `delete` plan (no `--yes`) lists the commands under `hooks`; `delete --no-hooks` skips them and `agt cleanup --kind worktrees` always runs them.

Repository hooks are gated like `mise trust`: the global hooks always run, but `[worktree.hooks]` in a repository's `.config/agt.toml` run only while that file is trusted. `agt worktree trust [PATH]` (PATH is any checkout, default the current directory) records the main checkout's file with the SHA-256 of its exact bytes in `$XDG_STATE_HOME/agents/worktrees/trust.json` and prints `file`, `sha256`, and the `create` and `remove` commands it trusts; it fails when the file is missing or has no `[worktree.hooks]`. Trust is keyed on the canonical main checkout joined with the literal `.config/agt.toml`; when `.config` or `.config/agt.toml` is a symlink its hooks are untrusted (reported with a `reason`) and `trust` refuses. Any edit untrusts the file. `--remove` forgets it; `--list` prints every trusted file with its hash and `current` (`true`, `false` or `missing`). Trust covers only hooks; other repository keys apply untrusted. An untrusted file's hooks are skipped (the global hooks alone apply, per key) without failing, and the result reports `hooks.untrusted` with `file`, the skipped `create` and `remove` commands, and `next` (a note to ask the user to review the commands, with the quoted trust command), or `reason` when the file cannot be trusted: on `create` (also the background child's report), on `remove` (the plan's `hooks` is `{"remove": [commands], "untrusted": {...}}`, `untrusted` only when present) and on `agt cleanup --kind worktrees` plan rows (`hooks.error` when the config or trust file cannot be read; the plan continues).

`agt worktree prepare --hooks [BRANCH|PATH]` runs only the create hooks (no install steps) in the foreground (a failed or timed-out create hook cannot be rerun by `create`, which reuses the worktree); the report is `{path, hooks, ok}`, and it exits 6 when a step failed. An inherited `PORT` is removed from every step; a `remove` hook sees `PORT` only from a recorded port. The hook config is validated before `create` makes the worktree. A second `create --background` while a setup is running starts no child and reports the running one with `background.already_running: true`. While it runs, `prepare`, `prepare --hooks` and `create --prepare` in that worktree fail and point to `prepare --wait`, so no install or hook runs twice at once.

`create --background` returns at once: `--prepare` and the create hooks run in a detached process, and the output has `background` with its `pid`, the `status` file and the `log` (`background.started: false` when there is nothing to run). The status file `agt-setup.json` is in the worktree's own git directory, so it goes with the worktree. `agt worktree prepare --wait [PATH] [--timeout TIME]` (default 270) waits until the setup is done, prints the stored report and exits 6 when it failed, or exits 3 when `--timeout` passes first. It is an error when the worktree has no background setup or the setup process died without finishing. `--wait` cannot be combined with `--clone-deps`.

`list` prints per worktree its `path`, `branch` (or `detached`), `head`, `locked`, counts of `modified` tracked, `untracked` files and `ignored` paths that are not disposable (removal deletes them; no backup keeps them), `ahead` and `behind` the default branch, and `merged` (HEAD is an ancestor of it) (a worktree on a branch with no commit yet has `unborn: true` and `null` for those three), and `agents`: the live Claude Code sessions whose working directory is inside it, each with `pid`, `name`, `status` and `session` (the sessions `agt ps` lists). The default branch is the one `refs/remotes/origin/HEAD` names, else `main`, else `master`. `--all-repos` scans the roots in `$XDG_CONFIG_HOME/agt/config.toml` (a repository it cannot read becomes an entry of `warnings` and the rest are still listed, as `agt cleanup --kind worktrees --all-repos` does); globs and `~` are allowed, and the default is the layout `agt cleanup` assumes:

```toml
[worktree]
roots = ["~/Projects/*/*", "~/projects/*/*"]
```

`delete` refuses a worktree with untracked, non-ignored files (a file the operating system recreates, like `.DS_Store`, aside) unless `--force` is passed. No backup keeps them, so `--force` deletes them with the worktree. The plan and the result list them as `untracked_lost`.

`delete` also refuses:

- the main checkout, a locked worktree, or a path that is not a linked worktree;
- a worktree that holds the current directory;
- a worktree where a live Claude Code session other than the calling one runs. A session counts
  when `~/.claude*/sessions/<pid>.json` has a `cwd` inside the worktree, a running pid and a
  matching `procStart`. A record whose pid is an ancestor of agt, or the `CLAUDE_PID` in agt's
  environment, is the calling session and is ignored;
- a worktree where any running process other than agt and its ancestors has its current
  directory. agt reads it with native process APIs on macOS and `/proc/*/cwd` on Linux. It skips an
  unreadable process, but an enumeration failure refuses removal. The refusal names the pid and
  command of every such process, once each. A pid that has exited since the process table was read
  does not count. A live process agt cannot read shows as `(not readable)`. The calling session's
  own processes never block. They are every descendant of an ancestor of agt that has a live session
  record, or of `CLAUDE_PID`. They are listed under `warnings` as pid and command so you can stop
  task servers, and `cleanup` lists them in the repository's `warnings`;
- a worktree with a directory agt cannot read, write or search. Git stops at the first directory it
  cannot empty, after deleting part of the worktree and its registration. The error names the
  directory and the `chmod -R u+rwX` that clears it;
- a worktree whose removal would delete work that nothing else holds.

The rule is that `delete` deletes only what the backup holds, another clone holds, or `--force` was told to drop; anything else refuses, naming the repository and the reason. Ignored files that no build or install recreates go too (`ignored_lost`). So do the commits of a HEAD on no branch at an ignored path. `git worktree remove --force` deletes every submodule clone under the worktree's git directory (`.git/worktrees/<id>/modules/`, initialized or not, whatever `git submodule status` says) and every `.git` under the worktree, so each of those repositories must hold nothing unique: the stash refuses; every other ref except the remote-tracking ones (branches, tags, notes, anything else) and its HEAD must lead only to commits that a remote-tracking branch of that repository or the main checkout's clone of the same submodule has (decided by commits, in one `rev-list` per repository, however many tags there are), and a tag whose commits nothing else has is still held when `git ls-remote --tags` (10 s limit, or `AGT_LS_REMOTE_TIMEOUT` seconds; no prompt of any kind: `GIT_TERMINAL_PROMPT=0`, askpass helpers disabled, ssh with `BatchMode=yes` and `ConnectTimeout=5` added to your own ssh command, chosen as git does: `GIT_SSH_COMMAND`, then the repository's `core.sshCommand` (read even when a leftover clone's recorded work tree is gone), then `GIT_SSH` (a program path, quoted), git in its own process group that is killed with ssh at the deadline and when agt gets SIGINT, SIGTERM or SIGHUP (one agt was started to ignore, as under `nohup`, stays ignored), as are the `gh` and `glab` calls of an auto-sync; the `agt cleanup` report and `agt cleanup --kind worktrees --offline` never ask, so such a worktree is simply not listed) shows the remote advertising that tag at the same object; offline or on failure it refuses, naming the tag, it must have no linked worktrees of its own, no uncommitted or untracked files (whatever `status.showUntrackedFiles` says; only an untracked `.DS_Store`, `Thumbs.db` or `desktop.ini` is let through, as at the top level), and no rebase, merge, cherry-pick or bisect in progress. A submodule that is not at the commit the worktree records refuses too. The worktree itself refuses with a `refs/worktree/*` or `refs/bisect/*` ref, with a rebase, merge, cherry-pick, revert or bisect in progress, with a path that has both a staged and an unstaged change (the backup keeps only the working file), and with files in a submodule directory that is not initialized (git lists none of them; the directories are the gitlinks of the index, in the worktree and in each submodule, whatever `.gitmodules` says; only `.DS_Store`, `Thumbs.db` and `desktop.ini` there never refuse, since nothing there is ignored and a `build/` may hold real work). A nested git repository that no `.gitmodules` registers (a directory with its own `.git` at any depth, also inside submodules) refuses, naming each path: a backup would keep only a gitlink, so move or push it first. A clone under `.cache/agents/scratch` never refuses as nested; that directory goes with the worktree. A linked worktree there is judged like any other. One that git ignores, or that lies in an ignored directory, never refuses (a registered submodule is always checked): a backup holds nothing ignored, and the removal deletes it. A linked worktree of the repository inside an ignored directory goes the same way, and git deregisters it first; one that is locked, has uncommitted changes, or sits on a commit no branch holds refuses, in the plan too. A path whose name is not valid UTF-8 is never treated as ignored. Commits that only a reflog holds are not protected. A leftover clone under the worktree's git directory is checked in its own work tree only while that path still belongs to it. The backup also keeps the worktree's own `info/sparse-checkout` and `config.worktree`, and `restore` puts them back, removes either one the backup does not have, and, when the config (the saved one, or the shared one where an old-style sparse checkout is set) turns the sparse checkout on, reapplies it (`sparse_checkout: true` in its output; an old backup's copied ignored files come back after the reapply, so one in a directory outside the cone stays; a deletion of a file outside the cone comes back staged, since the reapply would otherwise hide it and the next commit would keep the file, while one inside the cone stays unstaged; a disabled one, or a backup with no saved files, restores as a full checkout, silently, even from a sparse main checkout); if that fails it restores a full checkout and warns, naming the saved files. `agt cleanup`'s manual report lists none of these worktrees either. With `--yes` it first snapshots, then runs `git worktree remove --force` (which removes the worktree's own admin directory; other worktrees' metadata is never pruned). A failed backup leaves no archive; its `.partial` file is removed. It never deletes the branch.

`delete` also refuses a HEAD on no local or remote branch unless the worktree's path is ignored. `--force` lifts that check anywhere. A backup keeps files, not commits.

`agt cleanup --kind worktrees` finds work that already landed in the default branch and removes it: in the current repository, or with `--all-repos` in every repository under the roots. Its report is the `worktrees` field of the cleanup report. Without `--yes` it prints the plan (`plan: true`; per repository `remove`, `delete`, `kept` and `warnings`, each candidate with its `verdict`, `evidence` and the exact `action`) and deletes nothing. It saves the plan and fetches PR heads into the object store. With `--yes` the lists are `removed` (`path`, backup `id` and `backup` file), `deleted` (`branch`, `tip`, `verdict`, `evidence`, `restore`: the `git branch <name> <tip>` that brings it back), `kept` (`branch` or `path`, `verdict`, `reason`) (a `closed` row also carries the PR/MR's `head` sha, `title` and `closed_at`, read from the forge lookup) and `warnings`. `--worktree <branch-or-path>` (repeatable, with or without `--yes`) limits the pass to the named rows: a name is a local branch or a worktree path, a worktree row and its branch go together, and unnamed rows are never judged or touched. Each named row is judged exactly as the plan judges it, so it is acted on only while it still qualifies; one that does not is listed under the repository's `skipped` (the `kept` row, with its reason, in place of `kept`), and a name that matches no row (protected, unknown or gone) is listed in `worktrees.skipped` with a reason. It never touches the default branch, `main`, `master` or `develop` by name, the main checkout's branch, the current branch or the worktree holding the current directory, and it never deletes a remote branch, pushes, closes a PR, resets or discards files.

A branch gets a verdict, strongest evidence first. `merged`: its tip is an ancestor of the local default branch; it is deleted with `git branch -d`, so git can still refuse. Otherwise, unless `--offline` or the repository has no tracker that serves pull requests (every git remote on a known GitHub, GitLab or Forgejo host is one under the default `[sync] remotes = "all"`; `pull = "off"` drops one), the PRs/MRs for that source branch are listed on every such tracker (GitHub GraphQL through `gh`, GitLab REST through `glab`, Forgejo REST through `tea`; every page, and on Forgejo the open PRs first, then every state only when none of them is the repository's own). A PR merged on any one tracker lands the branch, even when another tracker has a PR open for it; when none landed it, an open PR on any tracker gives `open` (on one tracker an open PR wins over that tracker's older merged PRs; kept); a PR closed without merging gives `closed` (kept unless the `matched` check below holds, with its number and URL). A merged PR counts only when it merged into the default branch, its source branch is the local branch, it is from the same repository (not a fork), its head commit is local (else `refs/pull/<n>/head` or `refs/merge-requests/<iid>/head` is fetched from the tracker's git remote and must equal the head SHA) and the local tip is the PR head or an ancestor of it: `squash-merged`, deleted with `git branch -D` after re-reading the tip, and the tip is reported. A tip past or beside the merged head is `diverged` (kept unless the `matched` check below holds, `diverged from merged PR #<n>`). A failed forge call, a head SHA mismatch or anything unexpected is `unknown` (kept), and no evidence is `unmerged` (kept unless the `matched` check below holds). Only `agt cleanup --kind worktrees` then goes on to commit facts, since a rebase or a squash merge changes commit ids; an `open` or `unknown` verdict keeps the branch. The verdict is `matched` when the branch has no merge commit past its merge base with the default branch and merging it into the default branch changes nothing. Each of its commits there also needs a commit on the default branch with the same author email, subject and changed paths, each used once. It is deleted with `git branch -D`, and the tip is reported. A later edit of the same lines on the default branch makes the merge conflict. The branch then keeps its verdict. Each forge host is found as `agt review` finds it, including its `hosts.json`.

`--stop-daemons` (on `delete` and on `cleanup --kind worktrees`) stops the per-directory daemons that
run in the worktree, so they do not block it. A daemon is a process of the calling user whose
program is `eslint_d` or `prettierd`. agt reads the program from the first element of its command
line, which the daemons set as their process title. What its arguments or directory contain does
not matter.

Each daemon gets SIGTERM, then SIGKILL if it is still running after 10 seconds. Each signal goes
only to the process that was listed. Nothing else is stopped (npm, watchers, Xcode helpers, agent
sessions). A worktree with any other blocker is left as it is, with no daemon stopped.

Without `--yes` the plan lists the daemons under `stop` (on `cleanup`, in the row to remove). With
`--yes` the result lists them under `stopped`. `stopped` lists only the daemons that stopped. One
that could not be stopped warns on stderr with its cause.

A refusal that names a daemon marks each blocker `[stoppable]` or `[blocking]`, or
`[stoppable with --stop-daemons]` when the flag was not given. After the daemons stop, the processes
are checked again. Any process still there keeps the worktree, and a daemon that survived or
started again is marked `[still running after it was stopped]`.

A linked worktree whose branch is `merged`, `squash-merged` or `matched`, or whose detached HEAD is in the default branch, is removed first, as `delete --yes` does (`--dirty` stands for `delete --force` for untracked files: it deletes untracked files with the worktree, since no snapshot keeps them; snapshot backup, then `git worktree remove --force` once), and then its branch is deleted. It is kept when it is locked, missing, holds a submodule or a nested git repository `delete` would refuse, has a live Claude Code session in it (as `delete`), or any process with its current directory inside it (native process APIs on macOS, `/proc/*/cwd` on Linux; unreadable individual processes are skipped, but a failed process enumeration keeps the worktree and reports the reason). It is kept as `recent` when anything in it changed in the last 3 days (its HEAD commit time, the mtime of its git dir's `HEAD`, `index` or `logs/HEAD`, or of any tracked or untracked non-ignored file), so a worktree just made by `create` survives, unless `--recent` is passed. It is also kept as `dirty` when it has modified tracked files or untracked files, unless `--dirty` is passed: tracked edits are then backed up, and untracked files (any non-ignored one except OS junk, disposable-looking `build/`, `vendor/` and `*.log` paths included) are deleted with the worktree. An untracked file a remove hook writes keeps the worktree too. Ignored files never keep a worktree: they go with it, and each `delete` row lists them as `ignored_lost`. A kept worktree keeps its branch, and each `caches` row below applies to it. Each `delete` row also lists `ignored_lost` and `untracked_lost` (cut to 100 entries), as `delete` does. With `--yes`, stderr announces each step as it starts (`agt: removing <path> (<verdict>)`, `agt: deleting branch <branch>`); stdout keeps the JSON report.

The backup uses a temporary index to save tracked files with their working-tree edits.
It reads files on disk even when the index marks them skip-worktree or assume-unchanged.
Their edits count toward the backup's changed-file total. A missing sparse file keeps its index entry.
The backup can include files outside sparse patterns. Git before 2.35 cannot add them to the temporary index.
On those versions, `delete` refuses the worktree. The backup leaves out Git commits and refs.

The backup leaves out untracked files. `delete` refuses untracked files outside the ignore rules unless you pass `--force`.
`agt cleanup` keeps the worktree if it finds those files. With `--dirty`, it drops them and reports them as `untracked_lost`.

To free disk space, `caches` lists each other inactive linked worktree per repository. Inactive means nothing in it changed in the last 3 days (`--recent` does not lift this) and no process (other than the calling session's own) or live Claude Code session is in it, and it is not locked, missing, unborn or the current directory. A cache folder that holds a linked worktree is left alone. Each row names the ignored dependency and build-cache directories in it (`node_modules/`, `target/`, `dist/`, `build/`, `vendor/`, `.venv/`, `.next/`, `__pycache__/` and the like; only whole ignored directories) and their `bytes`. `--yes` deletes those directories only; the worktree, its branch, its tracked and untracked files and its other ignored files stay. `--worktree` limits the rows.

A tracked file missing on disk, as in a sparse checkout, is saved from the index when changed. Otherwise HEAD keeps it. The archive keeps file modes and symlinks, and restore sets modes independently of the current umask. Ignored files are never backed up: removal deletes them. The plan and the result list under `ignored_lost` the ignored paths, in the worktree and its submodules, that no build or install recreates (`.env*`, credentials, notes), naming a directory only when nothing in it is disposable (a directory holding a `CACHEDIR.TAG` with its standard signature counts as disposable; paths in a submodule are judged relative to it); disposable paths are left out of that list: `node_modules/`, `.venv/`, `vendor/`, `target/`, `dist/`, `build/`, `coverage/`, regenerable caches (`__pycache__/`, `.pytest_cache/`, `.mypy_cache/`, `.ruff_cache/`, `.next/`, `.gradle/`, `.turbo/`, `.parcel-cache/`, `.tox/`, `.hypothesis/`, `.svelte-kit/`, `.terraform/`, `htmlcov/`, `*.egg-info/`), `*.log`, `*.tsbuildinfo`, `.coverage*`, `.eslintcache`, `.DS_Store`, `Thumbs.db`, `desktop.ini`, editor swap files and `.cache/agents/scratch/`.

A backup is one gzip-compressed tar file: `$XDG_STATE_HOME/agents/backups/<repo>/<YYYYMMDD-HHMM>-worktree-<name>.tar.gz`. It is written under a hidden `.partial` name and renamed when complete.

Its first entry is `backup.json`. That holds the id, repository, worktree path, branch, head and created time. It also holds `skipped` (ignored paths left out) and `copied` (empty). `deleted` lists the tracked paths the worktree had deleted, if any. The `worktree-git/` entries hold the worktree's sparse-checkout files. The `files/` entries hold every saved file.

Backups from agt 0.41 and older are directories holding `backup.json`. They also have a snapshot commit, a pinned `refs/agt/backups/<id>` ref and regular file modes. From agt 0.20.0 and older they hold copied ignored files under `files/`. agt still lists, restores and deletes them.

The id is the file name without `.tar.gz`, or the directory name.

The `<name>` is the worktree's directory name with every run of characters a git ref refuses (space, `~`, `^`, `:`, `..`, a `.lock` ending) replaced by `-`, and a `-2`, `-3`, ... suffix keeps the id unique across the backups of every repository. `delete` refuses a worktree on a branch with no commit yet (`git worktree add --orphan`): a backup needs a commit to restore on. Backups are never pruned automatically.

`agt worktree backups list` prints `{count, backups}` and lists each backup with `file_mode_count` (0 for an archive, which keeps modes itself) and `deleted_count` in place of `file_modes` and `deleted`, and a `backup` path (an older backup lists `dir` and `ref`). `agt worktree backups ID` keeps `file_modes` and `deleted`.

`restore` recreates the worktree at its original path (or `--path`) and refuses an existing path. It checks out the original branch when it exists and is not checked out elsewhere. It detaches at the backup's HEAD if the branch is checked out elsewhere. It also detaches if its tip moved off HEAD. The warning then names the tip it has now, so newer commits never show up as reverted changes. It recreates the branch at HEAD when it is gone.

It then deletes the paths in `deleted`, unpacks `files/` over the checkout and sets each file's saved mode. A path that leaves the worktree, or runs through a symlink, is an error. Modified and deleted files stay unstaged, and files that were staged as new come back untracked. A deletion outside a sparse checkout's patterns comes back staged, since git cannot hold it unstaged there.

When HEAD is no longer in the repository, or the repository is gone, restore unpacks the files into a plain directory and warns. At the original path `claude --continue` finds the old session.

`agt worktree create <branch> [--from COMMIT-ISH] [--path P] [--prepare]` puts a branch in
a worktree at `<main checkout>/.worktrees/<branch>` (slashes make subdirectories) or at `--path`,
and prints JSON. The main checkout is the first entry of `git worktree list`; when it is bare,
`--path` is required. A branch that a worktree already has checked out returns that worktree
(`reused: true`); another existing branch gets a worktree without moving. A branch that exists only as `origin/<branch>` (no local branch, no `--from`) gets a local branch tracking it, checked out in the worktree (`tracking` names the upstream). When neither a local branch nor `origin/<branch>` exists, `create` first asks `origin` (`git ls-remote --exit-code`, whose exit code 2 means no such branch, so git's message language does not matter) and then fetches that one branch (`git fetch origin +refs/heads/<branch>:refs/remotes/origin/<branch>`), so a branch pushed after the last fetch is found; if `origin` has no such branch the new branch starts as below, and any other fetch failure (offline, authentication) is an error naming the branch that suggests `--from`, instead of a silent new branch. A new branch starts at
`--from`, or at the newest default base: for each remote, its live default
(`git ls-remote --symref <remote> HEAD`) is fetched and its commit recorded at once, and the local
default branch (`origin/HEAD`'s, else `main`, `master` or `init.defaultBranch`) joins them. The candidate that
contains all the others wins; when they diverge, origin's fetched default is used and
`base.diverged` is true. `base.candidates` lists every candidate with its commit. Choosing
moves no remote-tracking branch, and a remote that cannot be queried or fetched is an
error naming it. A `.gitmodules` file triggers `git submodule update --init --recursive`.

`--detach COMMIT-ISH` (not with `--from`) checks out that commit with no branch at
`.worktrees/<NAME>` or `--path`; the commit must already be local, so fetch a pull request's head
first. `branch` is `null`, no branch is created, the local default stays where it is, and create
hooks see an empty `AGT_BRANCH`. A detached worktree already at that path and commit is reused;
one on a branch, at another commit, or whose directory is gone is refused, with the
`git switch --detach` command that moves a clean one.

After a new branch starts at the newest default base (not with `--from`), `create` fast-forwards
the local default branch to the fetched default of its upstream (`branch.<name>.remote` and
`.merge`, else `origin`'s branch of the same name), and `local_default` reports it: `branch`,
`from`, `upstream`, `to`, `behind` or `ahead`, and `status`. The upstream's remote-tracking
branch (`refs/remotes/<remote>/<branch>`), when it exists and is an ancestor of the fetched
commit, moves up to it as a fetch would, so `git status` does not count the new commits as
unpushed; this is best effort, and while another git process holds that ref's lock it stays.
`updated` means the local default moved: by
`git merge --ff-only --no-overwrite-ignore --no-autostash` in the worktree that has it checked
out (`path`), which keeps local changes the merge does not touch and never stashes, else by
`git fetch . <commit>:refs/heads/<name>`, which git refuses for a branch being rebased or
bisected. `current` means it already matched, and `ahead` that it holds commits its upstream
lacks; neither moves it. `skipped` leaves it where it was, with the `reason`: its upstream is
not a fetched remote default, it diverged, the worktree that has it checked out no longer
exists (`git worktree prune` drops that entry), a submodule pointer changes in a checked-out
branch (a merge would leave the submodule at its old commit), or git refused, as it does when the merge
would overwrite a local change or an ignored file. A refusal also gives `retry`, the command to
run once that is resolved. Every `skipped` adds `local <name> not updated: <reason>` to
`warnings`, which is otherwise empty; it never fails `create`. Without remotes or a local default
branch there is no `local_default`.

When Git reports the main repository as bare, the local default update is skipped.
A bare listing can hide an existing checkout, so neither its path nor its missing index
proves a branch-only update is safe. The new worktree still uses the selected tip, including
for genuine bare repositories. If this repository has a main checkout, check `core.bare`.

`agt worktree prepare [BRANCH|PATH] [--clone-deps]` installs dependencies in a worktree (default: the
current one). It runs `mise install` first when `mise.toml`, `.mise.toml` or `.tool-versions`
exists and `mise` is on PATH, then one install per lockfile in the root: `package-lock.json`
`npm ci`; `pnpm-lock.yaml` `pnpm install --frozen-lockfile`; `yarn.lock` `yarn install --immutable`
(Yarn 2+: a `.yarnrc.yml` or a `packageManager` field of `yarn@2` or later) else
`yarn install --frozen-lockfile`; `bun.lock`/`bun.lockb` `bun install --frozen-lockfile`;
`uv.lock` `uv sync --frozen`; `poetry.lock` `poetry install`; `Cargo.lock` `cargo fetch --locked`;
`go.sum` `go mod download`. Each step reports its command, `exit`, `duration_ms` and `log`
(under `$XDG_CACHE_HOME/agents/output/`); the exit status is 6 when a step fails. Dependency
directories are never symlinked. When a node install (`npm`, `pnpm`, `yarn` or `bun`) fails, its lockfile is byte-identical to the
main checkout's and the main checkout has a `node_modules`, the step and the report carry
`clone_available: true`; no other install offers a clone, because a clone copies only
`node_modules`. `--clone-deps` copies every `node_modules` of the main checkout (nested ones too)
through native recursive copying instead of the node installs. It preserves symlinks and permissions,
uses copy-on-write cloning when supported, and falls back to copying file contents. It
then runs `npm run prepare --if-present` when there is a `package-lock.json`; the other installs
(`uv`, `poetry`, `cargo`, `go`) still run and are reported, so `ok` is false when any step fails.
It reports `deps_from: "clone"`.

`agt worktree port [BRANCH|PATH] [--env]` gives a worktree a stable TCP port for its dev server. The
first call picks a free port between 10000 and 32767 (below the OS ephemeral ranges) and records
it in `$XDG_STATE_HOME/agents/worktrees/ports.json` under a lock, keyed by the worktree's absolute
path; later calls return it. A port recorded for another worktree is never handed out, and
entries whose path no longer exists are dropped on every write. `--env` prints `PORT=<n>`.

## Secrets

`agt secrets [PATH...] [--staged] [--format json|text]` looks for leaked credentials without ever printing
them. It reads the files `git ls-files -co --exclude-standard` lists (tracked and unignored), or
only the staged blobs with `--staged`, limited to `PATH`s when given, and skips binary files.
At a terminal (`--format text`), output is `path:line rule` per hit.
Piped, and with `--json`, it is `{count, findings}` with rows of `{path, line, rule}`.
`--limit N` prints at most N hits; the exit status still counts all of them.
The matched text is never printed, not even in errors.
Rules (one table in `src/secrets/rules.rs`):
`github-token`, `gitlab-token`, `slack-token`, `aws-key-id`, `private-key`, `jwt` and
`generic-assignment` (`key`, `token`, `secret` or `password` set to a quoted value of 8 or more characters, or a bare 16+ character token ending the line as in `.env`, `export` and YAML lines; neither
may be a placeholder, `$VAR`, `${VAR}`, an env var name or `changeme`).
A line containing `agt-secrets: allow` is skipped.
Exit status: 0 clean, 1 on any match, 6 on an error (reported as the error line).
A `PATH` that does not exist is such an error.
With `--staged`, so is one that is not on disk, in the index or in the staged diff.
Files that disappear after listing are skipped. Other filesystem inspection or read errors
fail the scan with exit status 6 and identify the path.

## Check

`agt check run --name NAME [--force] -- COMMAND [ARGS...]` never reruns a test or lint command on
code it already passed on. With a clean work tree (untracked files that are not git-ignored count
as dirty whatever `status.showUntrackedFiles` says, and so do submodule changes) the key is the `HEAD` tree (`git rev-parse HEAD^{tree}`), `NAME`, the directory below
the repository root and the exact argv, so an empty commit or a rebase that changes no content
hits and a rebase onto a moved base misses. A recorded pass prints `{"cached": true, "name", "key",
"tree", "command", "ran_at", "log"}` and exits 0 without running anything. Otherwise the command
runs with inherited stdin, its stdout and stderr go to agt's stderr and to
`$XDG_CACHE_HOME/agents/output/check-NAME-*.log` (pruned by `agt cleanup`'s `output` rule), and
stdout holds only the JSON summary, printed last: `cached` (false), `name`, `key`, `dirty`,
`recorded`, `reason`, `warnings`, `command`, `exit`, `ran_at`, `duration_ms`, `log`. The exit status is the command's
(128 plus the signal when it was killed). Only exit 0 is recorded, as one document per key in the
main checkout's `.agt/checks/`, shared by linked worktrees; failures are never cached. The pass
is recorded only if the work tree is still clean and `HEAD` still has the same tree after the
run; otherwise `recorded` is false and `reason` says why (else `reason` is null). A dirty
work tree always runs and records nothing (`key` is null). `--force` runs even on a hit and
records the new pass. The store opens only when there is a key; where it cannot open (a bare
repository with worktrees has no main checkout) the command runs uncached and `warnings` says
so. Once the command exits agt waits at most half a second for its remaining output, so a
background process that keeps the pipes open cannot hang it; after that agt stops reading, and a descendant that keeps writing may get EPIPE or SIGPIPE.
`agt cleanup --kind checks` removes entries, and their lock files, that ran 7 days or more ago,
the retention of the output logs. A hit whose log file no longer exists (for example after `agt cleanup --kind files`) is a miss and the command reruns. A cache entry that cannot be read (also with `--force`) is deleted, so the run records a fresh pass in its place; one written by a newer agt (a higher `version`) is kept and the run is not recorded. Neither an entry that cannot be read or deleted nor a store that cannot be written fails the command: the entry counts as a miss or `recorded` is false, and `warnings` says why.

`agt check list [--name NAME] [--limit N]` prints `{count, checks, warnings}`, newest pass first.
Each check has `key`, `name`, `tree`, `dir`, `command`, `ran_at`, `duration_ms`, `log` and `log_exists`.
`agt check status [--name NAME]` prints the `HEAD` `tree`, `dirty`, `passed`, `count` and `checks`.
`passed` is true when a pass for that tree is recorded.
Its log must still exist.
`agt check clear [--name NAME] [--head]` prints a plan and changes nothing without `--yes`.
`--head` limits it to the passes of the current `HEAD` tree.
With `--yes` it deletes the listed passes.
It adds `removed`, and `busy` for keys whose lock another agt held.

## Wait

`agt wait [--timeout TIME] [--interval TIME] CONDITION` checks `CONDITION` every `--interval` (5s).
It stops when the condition holds or after `--timeout` (270s). Agents run it in
the background so they wake within the prompt cache's five minutes to look at a long job. Give exactly one
condition; the file and process ones are checked in agt, without starting a shell:

- `--exists PATH`: the path exists (`agt wait --exists out/done`).
- `--nonempty PATH`: PATH is a regular file (symlinks followed) with at least one byte, not a
  directory (`agt wait --nonempty run.log`).
- `--match REGEX --file PATH`: the regex matches the file's whole text, read as one string. `^` and
  `$` match at each line start and end, and `$` also before `\r\n`. A pattern can span lines, and
  an empty file matches `^$`. A missing or unreadable file does not match. Neither does a path that
  is not a regular file, such as a named pipe, device or directory
  (`agt wait --match '^exit ' --file run.log`). `--file` is accepted only with `--match`.
- `--gone PID`: no process has that id (`kill` fails with ESRCH, no such process). A zombie, which
  has exited and waits to be reaped, also counts as gone. PID must be 1 or more. A process agt
  cannot signal or inspect, such as one of another user, counts as running
  (`agt wait --gone 4242`).
- `--gone-matching REGEX`: no running process of this user has a command line matching the
  expression; processes of other users are not seen. agt, its parent processes and other
  `agt wait` processes never count (`agt wait --gone-matching 'cargo build'`). If agt cannot list
  processes it warns once on stderr with the cause and keeps waiting until `--timeout`.
- `-- CHECK [ARGS...]`: the command succeeds, its output discarded (`agt wait -- test -d dist`).
  A `--` with no command after it is a usage error.

With no condition, `agt wait --timeout N` sleeps `N` seconds and exits 0 (`agt wait: slept Ns`).
Exit status: 0 the condition held (`agt wait: done after Ns`), 3 `--timeout` passed first
(`agt wait: condition not met after Ns`), 2 usage (more than one condition, `--match` without `--file` or the reverse, a PID below 1,
a bad expression).
The deadline includes checks and pauses between checks. An overdue check and its children
are terminated; a check finishing after the deadline cannot report success.

## Completions

`agt completions SHELL` prints a completion script to stdout and exits 0. It supports `bash`,
`zsh`, `fish`, `elvish` or `powershell`. It is generated from the command definitions. It lists
every command, subcommand and flag of the installed version. It needs no repository and no
network. An unknown shell exits 2 with the accepted names. Load it from the shell's startup file,
for example `source <(agt completions zsh)` in zsh. Or write it where the shell looks for
completions. Regenerate it after upgrading agt.

The `bash`, `zsh` and `fish` scripts also complete live values.
`agt completions --list KIND` prints them, one per line: `branches`, `worktrees` (linked worktree branches), `issues`, `tasks`, `backups` or `targets` (stored review targets).
It reads local state only and makes no forge call.

The scripts use it for the first argument of these commands:

- `branch check`
- `worktree prepare|port|delete|trust|restore`
- `worktree backups show|delete`
- `issue show|edit|close|reopen|comment|link|delete`
- `task show|edit|delete`

They also use it for the value of `--target` on `review`, `qa` and `status`.
`worktree trust` offers its subcommands beside the branches.
A flag or its value typed before that argument counts as a word.
So complete the argument first.

## Schema

`agt schema [COMMAND]` prints the JSON shape of a command.
A script need not guess `--pick` paths.
`agt schema pr list` prints `{command, output, fields}`.
Each field has a `path` and a `type`.
A field that short output drops or cuts also has `needs_full`, `dropped` or `cut`.

A path joins keys with dots, and `*` maps an array, as in `prs.*.number`.

A type is `string`, `number`, `boolean`, `array` or `object`.
`string|null` allows several types.
A path ending in `?` is left out in some cases, such as `plan?`.
That key is only in a run without `--yes`.

`output` is `json` for one document, and `text` for text.
It is `lines` for one document per line, as `ci wait` and `ci watch` print.
A list command has `count` and its plural key.
The fields of each row are below that key.

A path ending in `.**` says the keys below its parent are a stored record.
Those keys are not listed.
Review comments, remotes and authors are such records.
`agt schema` alone lists every command, and an unknown command exits 2.

It needs no repository and no network.
The table lives in `src/schema.rs`.
A test compares every key path of the main commands with it.

## Doctor

`agt doctor [--format json|table]` reports whether this host and repository are set up for agt, one row per
check (name, `ok`/`warn`/`fail`, detail, fix hint), as a table at a terminal or, piped and with `--json`,
`{"status", "checks": [...]}`. It writes nothing without `--fix --yes`, reads no credentials (a forge
login is only the exit status and account name of `gh auth status` / `glab auth status`, or the account `tea logins list` names) and
makes no forge write. Checks: `git` (>= 2.38), `gh`, `glab`, `tea` (>= 0.13.0, the first with `tea api -d`, which agt needs for request bodies; older is a warning), `mise` and their versions; the
login for the origin forge (a fail when missing) and for the other installed forge CLIs (a
warning); the running agt version against the one `mise ls --current` pins for
`github:brandonocasey/agt` (older: warn, `mise install`; when `mise ls` fails, the detail is its first stderr line containing `ERROR`, else its last line and the fix is
`mise trust` or "fix the mise error above"); the global git ignore covering
`.worktrees/`, `/.agt/` and `/.cache/agents/scratch/`; the state and config directories and both config
files parsing; a `repository` row shows git's message when git rejects the repository, such as an unparsable config; no row appears outside a repository or without git, which the `git` row reports; and, inside a repository, the origin, the default branch and stray agt lock
files. Outside a repository the ignore check reads the global excludes file itself.
A line that names a probe path or a parent directory counts. A later `!` line re-includes it.
Patterns are compared literally, with no globs.
A line with no slash but a trailing one matches a name at any depth.
A line with another slash matches from the root.
A trailing slash limits a line to directories.

A `shell completion` row warns when the login shell (`$SHELL`) loads no completions.
The row is ok when a bash or fish completion file exists.
It is also ok when a bash or zsh startup file contains `agt completions`.

An `old keys in global config` or `repo config` row warns and lists every removed key.
The config row beside it fails and names only the first.

The scratch-ignore and mise-pin checks are agt conventions, not requirements of git or
mise: a missing `/.cache/agents/scratch/` ignore is a warning, and the version is compared only
when mise pins `github:brandonocasey/agt` (no pin is ok). All subprocesses share a
30-second budget. Exit status: 0 all ok or only warnings, 1 any fail.

`agt doctor --fix` prints what it would change and changes nothing.
`--fix --dry-run` says the same, and `--dry-run` alone is a usage error.
`--fix --yes` makes the changes, then runs the checks again.

It changes only two things.
It appends the missing lines to the global git ignore.
That file is `core.excludesFile`, else `$XDG_CONFIG_HOME/git/ignore`.

It writes the completion script for the shell in `$SHELL`.
The bash path is `$XDG_DATA_HOME/bash-completion/completions/agt`.
The fish path is `$XDG_CONFIG_HOME/fish/completions/agt.fish`.

An existing completion file is never replaced, and zsh gets a hint only.

The report adds `fixes`, each with `check`, `action` and `path`.
Once applied, a fix also has `done`, and `error` when it failed.
A plan also has `plan: true` and `next`.

A plan exits 0 whatever the rows say.
After `--yes`, a fix that could not write exits 6.
Otherwise the exit status is that of the checks run again.

## Issues

`agt issue` manages local issues without configuration, credentials or a remote.
`create` produces a local issue. Notes and local links stay private.
GitHub/GitLab mirrors and remote publication are optional.

Global configuration lives in `$XDG_CONFIG_HOME/agt/config.toml` (`~/.config` when unset).
The main checkout's `.config/agt.toml` overrides fields, except that it cannot lower a `push` mode;
arrays replace inherited arrays. Linked worktrees read the main checkout's configuration.
No configuration file is required. Unknown keys and invalid values name their file and key.

```toml
[sync]                      # defaults for issues and pull requests
pull = "manual"             # manual | auto (pulling is always allowed on a command)
push = "off"                # off | manual | auto
max_age_secs = 300          # minimum age before an automatic pull
remotes = "all"             # all | origin | none: which git remotes become trackers

[issues]                    # overrides [sync] for issues
push = "manual"

[pull_requests]             # overrides [sync] for reviews and `agt pr`
pull = "auto"

[[tracker]]                 # shared by issues and pull requests (the default)
host = "github.com"
repo = "owner/repo"         # GitLab: the full project path
push = "auto"               # this tracker, both kinds
issues = { scope = "assigned" }   # issues only: scope (involved | assigned | all), since_days

[[tracker]]                 # issues only
forge = "gitlab"            # github, gitlab or forgejo; only for a host agt cannot identify
host = "gitlab.example.com"
repo = "team/tickets"
pull_requests = false

[[tracker]]                 # drop a remote that became a tracker for pull requests
host = "github.com"
repo = "upstream-org/agt"
pull_requests = false
```

One `[[tracker]]` list serves issues and pull requests. "Pull requests" means review sync and
publish, and the writes of `agt pr`.

Trackers come first from the git remotes. `[sync] remotes` chooses which: `all` (the
default) every remote (`origin`, `upstream`, then the rest by name), `origin` only `origin`,
`none` only the configured entries. Only a remote whose URL names a repository on a
known host becomes a tracker. Known hosts are GitHub, GitLab and Forgejo hosts. A `[[tracker]]` at the same host and
repository (ASCII case ignored) overrides the fields of that tracker; any other entry adds one.
`enabled = false` drops a tracker, and `issues = false` or `pull_requests = false` drops it for that
kind. `issues` and `pull_requests` can also be a table that overrides `pull` and `push` for that
kind; for issues also `scope` and `since_days`. `forge` is needed only for a host agt cannot
identify. `remote` names the git remote of an entry (filled in for remotes) and lets `--remote`
select it.

Each tracker has a `pull` and a `push` mode per kind, from the first of these that sets it: the
kind table of the tracker, the tracker, `[issues]` or `[pull_requests]`, `[sync]`, then the
defaults `pull = "manual"` and `push = "off"`.

| Mode | Meaning |
| --- | --- |
| `off` | `push` only, and its default. Nothing is sent; explicit commands keep work local and say which key to set. |
| `manual` | Only explicit commands reach the forge. This is the `pull` default. |
| `auto` | Explicit commands, plus automatic stale reads (`pull`) and automatic sending after a change (`push`). |

`pull` has no `off`: pulling is always allowed on an explicit command, and `pull = "off"` is a
configuration error naming the key.

`agt issue sync` and `agt review sync` always pull, then push the local changes of every tracker
whose `push` is `manual` or `auto`, with the same sending code and safety rules as `issue push`
and `review publish` (a review of someone else's PR/MR is never published). With the default
`push = "off"` they only pull, and the report says the push was kept local. `issue push` and
`review publish` only push. `issue sync` pulls every issue tracker, each with its own `scope`
(default `involved`). `review sync` without `--pr` refreshes only the reviews already in the
local store, on whichever tracker each belongs to (`--remote` limits it to one), and never
imports a new PR/MR; `--pr <n|url>` starts a local review of one, as `review run` on a branch can.

Only an explicit `push = "off"` refuses `agt ci retry`.
It also refuses `agt pr create`, `edit`, `merge`, `auto-merge` and `upload`.
Unset, they stay allowed. `agt pr --local` is never refused by it, as it writes nothing remote.
Reads of any command are never refused by `push`.
`review publish`, `qa publish` and `issue push` need `manual` or `auto`: with `off`, or unset,
they keep everything local, exit 0 and print why on stderr, naming the key. Their `--dry-run`
previews still work.

Commands that act on one PR/MR choose the tracker in this order: `--remote <name|host/repo>`,
the repository of the PR/MR URL given, the tracker a synced review target stores, the tracker
of `origin`, the only tracker. A review target already synced with a PR/MR keeps it: `--remote`
must name that PR/MR's repository or one on the same host with the same project name (a fork or its parent; the stored PR/MR is used either way), or the
command fails, and a PR/MR URL with a `--remote` for
another repository also fails. When several remain and none is `origin`, the command fails and
lists the `--remote` choices. An `origin` on a host only a `gh`, `glab` or `tea` login identifies
(GitHub Enterprise, a self-hosted GitLab or Forgejo), with no `[[tracker]]` for it, still counts as the
tracker of `origin` and wins over the other trackers. `agt ci` and `agt branch check` choose their tracker
the same way and take `--remote`. `agt cleanup` instead asks every pull request tracker, plus such an `origin`, for the PRs/MRs of a branch, and a PR/MR merged on any of them counts as landed. `--tracker` on `agt issue` selects an issue
destination by key or `owner/repo`; `issue sync` pulls every issue tracker; automatic issue work uses only the tracker of `origin` unless `--tracker` is given. With several issue trackers (a fork's `origin` and `upstream`, by default), `issue push` sends a new local issue only with `--tracker`; without it, it fails and sends nothing.

The repository's `.config/agt.toml` can raise a `push` mode but never lower the global one:
where both files set the same `push`, the higher of `off`, `manual`, `auto` wins. A
`[[tracker]]` in the repository file whose host and repository match no remote of that
repository is ignored, with a warning.

These old keys were removed. A file with one fails. The error names the file, the key, and what
to do with its value. `issue create` without a tracker filter and `worktree list` do not read the
configuration, so they still run. `issue list`, `issue show` and `issue status` still show local
data and warn when they read it. `issue status` then shows the push flag stored at the last sync.
`worktree list --all-repos` fails with the error.

- `[forge] post = true`: `[sync] push = "manual"`, or `"auto"` if `[sync] auto_push = true` was
  also set. `post = false`: remove it, since `push` is off by default.
- `[sync] auto_push = true`: `[sync] push = "auto"` if `[forge] post = true` was set; without it
  `auto_push` did nothing, so remove it. `auto_push = false`: remove it.
- `[sync] auto_pull = true`: `[sync] pull = "auto"`. `auto_pull = false`: remove it, since `pull`
  is `manual` by default.
- `[[issues.tracker]]`: use `[[tracker]]` with `pull_requests = false` for issues only. Leave
  `pull_requests = false` out where the repository is a git remote whose pull requests you use.
  Move `scope` and `since_days` into `issues = { ... }`. Write `push = false` as
  `issues = { push = "off" }`.

`involved` includes issues you created, are assigned or (GitHub and Forgejo) are mentioned in.
GitLab has no mentions filter. Credentials come from `gh`, `glab` and `tea`.
Issues live under `<main-checkout>/.agt/issues/<tracker>/<number-or-local-id>.json`.
Remote tracker keys are `gh-<host>-<owner>-<repo>`, `gl-<host>-<group>-<project>` or `fg-<host>-<owner>-<repo>`.
Local issues use the local tracker. `--tracker` accepts a key, `owner/repo` or the name of a git remote, and `--remote` is the same flag;
issue references accept `owner/repo#12`, `#12`, `12` or `local-xxxxxx`.
Different destinations sharing a tracker key cause an identity collision error.
The collided tracker remains unchanged, and no request reaches its forge.
Host and repository comparisons ignore ASCII case; existing tracker keys stay unchanged.

### Auto-sync of issues

Reads (`list`, `show`, `status`) stay local unless a tracker's issue `pull` is `auto`.
Enabled pulls refresh applicable trackers when unsynced
or at least `max_age_secs` old. Failures back off for that interval and print
`agt: sync skipped (<reason>); showing local data`. Local output and exit status remain intact.

With `push = "auto"` for the tracker, mutations with a remote representation send only
the changed issue after saving it. Unpublished ancestors are sent first when needed.
Related local queues follow their parent into the selected tracker, without being sent.
Other untouched issues remain local. Notes and local links never trigger publication or get sent.
Automatic failures preserve queued changes. Private data is never included in remote bodies.

Automatic reads fetch and merge new or updated listed issues, including their hierarchy.
They also refresh hierarchy for at most ten cached remote issues per tracker, including
unchanged listed issues. A persisted numeric cursor rotates through that combined cache on stale reads;
each successful lookup (including unavailable issues) saves progress before the next request.
A completed sweep resets the cursor. Explicit `sync` refreshes the entire cache and clears it.
Automatic work has a 15-second aggregate limit. Explicit `sync` and `push`
opt into remote access independently of automatic settings. `--offline` and
`AGT_OFFLINE=1` block automatic and explicit issue network operations.

| Command | What it does |
| --- | --- |
| `sync` | Lists what changed since the last watermark (five minutes of overlap), fetches those issues with their comments and the PRs/MRs the host links, merges them in. Refreshes hierarchy for every stored remote issue, even outside the changed listing; unchanged issue fields are skipped. Forgejo has no hierarchy: sync only checks each stored issue still exists. `hierarchy_refreshed` stays 0. Reports `listed`, `new`, `updated`, `unchanged`, `claimed`, `conflicts`, `hierarchy_refreshed`, `unavailable` per tracker. |
| `list [--state open\|closed\|all] [--label L]... [--assignee A]... [--author A] [--pending] [--parent KEY] [--text T] [--pr <n\|url>] [--branch B] [--title T]` | Summaries; `pending` is whether anything is queued for the issue. `--state` defaults to `open`, or to `all` when `--text`, `--pr`, `--branch`, `--title` or `--parent` is given. `--parent` selects direct children. `--text` is a case-insensitive match over title, body, comments and notes; `matched` says where. `--pr`, `--branch` and `--title` look issues up: issues linked to a PR/MR; issues named by a number in the branch (`12-fix`, `feat/12-x`, `issue-12`, `gh-12`) or a PR/MR branch the host reported or `link --branch` recorded; issues a `#12`, `owner/repo#12` or issue URL in the title names. `via` says which; an issue that matches any of the three lookups is kept. All filters combine with AND. `--label` and `--assignee` take commas and repeats, and an issue needs every value. |
| `show <key>` | The issue, its `parent`, direct `sub_issues` keys, comments, links, notes, what is queued (`queued`), conflicts and errors. |
| `status` | Per tracker: counts, issues with queued changes, conflicts, errors, `push` and the last sync. |
| `link <key> --pr\|--branch <value>` | A local link, never sent. With `--pr <n\|url> --comment` it also queues a comment `Linked: <url>`, once per PR/MR. GitHub shows the mention on the PR's timeline, not the issue's; a later `sync` links the PR to the issue only when the PR says `Fixes #n`. GitLab lists the MR as related. |

Queued writes (`<text>` is read from stdin when it is `-`):

| Command | Queues |
| --- | --- |
| `comment <key> <text> [--private]` | A comment; `--body <text>` is the same as the positional text. With `--private` it is kept as a note on the issue instead, never queued and never sent. |
| `create --title T [--body B] [--parent KEY] [--add-label L]... [--add-assignee A]...` | A local issue under a `local-` key. `--tracker` selects a remote destination. `--label` and `--assignee` are accepted for `--add-label` and `--add-assignee`. Label and assignee flags take commas and repeats; see the list rule above. |
| `edit <key> [--parent KEY\|--remove-parent] [--title T] [--body B] [--state open\|closed [--reason completed\|not-planned]] [--add-label L]... [--remove-label L]... [--add-assignee A]... [--remove-assignee A]...` | Any of these in one change; at least one is required. A reason is GitHub only. GitLab takes one assignee here; removals apply first, so one call can swap it. |
| `close <key> [--reason completed\|not-planned]` | The same as `edit <key> --state closed`. |
| `reopen <key>` | The same as `edit <key> --state open`. |

### Sub-issues

`create --parent KEY` creates a child in its parent's tracker.
`edit KEY --parent PARENT` sets or replaces its parent;
`edit KEY --remove-parent` detaches it. These flags are mutually exclusive.
Parent and child must belong to the same tracker for these writes.
Missing parents, self-links, and cycles are rejected before saving.
`list --parent KEY` returns direct children, including closed children unless `--state` says otherwise.
`show` reports the parent key and direct `sub_issues` keys.
Children outside the sync scope appear as keys; their full records need a broader tracker scope.
Remote cross-project relationships are displayed and can be detached.

Local hierarchies can nest. GitHub publishes them through its native sub-issue API.
GitLab uses Issue → Task: a new child is created as a native Task.
For an existing GitLab Issue, convert it to a Task on GitLab, then run `agt issue sync`
before assigning a parent. agt never converts an existing Issue implicitly.
GitLab Tasks cannot have children here.
Nested links remain queued when publishing a local tree to GitLab.
Remote servers must support the native hierarchy APIs.

Parent relationships are queued and sync with other writable issue data.
Private notes and local PR/branch links remain private.
Unpublished ancestors are created before children; a failed parent create leaves its children queued.
Original local keys still resolve after publication.
Unavailable stored issues keep their cached records and appear in sync's `unavailable` list.
Push defers their queued edits and child creates while continuing other issues.
An explicit parent edit after a conflict replaces that saved parent choice.
Parent changes use three-way merging, conflicts, `push --force`, and `delete` like other scalar fields.
A lost parent-update response is reconciled against the remote relationship before retrying.
A dry run shows available requests; linking a new child waits for its create response's number.
Cleanup keeps issues carrying hierarchy and parents referenced by stored children.

`delete <key>` (old name `discard`) prints a plan, with the same fields under `discard`, until you pass `--yes`. With `--yes` it drops every queued, unpushed change of one issue and never calls a host. A
`local-` issue that was never pushed is removed with its queued comments and private notes. For
an issue on a tracker it drops the queued edits (fields reset to the synced copy), the queued
comments, and any conflicts and send errors for them; the synced copy, links and private notes
stay. It prints `key`, `tracker` and `discarded` (`issue`, `comments`, and for a tracker issue
`edits`, the fields reset; for a local issue `notes`). An unknown key, or an issue with nothing
queued, is an error; so is any discard while another agt holds the tracker's push lock (a push is
running). With that lock held, a create or comment still marked as being sent is stale, left by
a push that failed or was killed, so it is discarded too and listed in `discarded.possibly_sent`
(`create`, or the comment id): the host may already have received it, and `agt issue sync` shows
whether it landed. A document written by a newer agt is refused with a hint to upgrade agt.
A never-pushed parent with children cannot be discarded; detach or reparent its children first.
Other issues are untouched.

`push [--dry-run] [--force]` sends the queue, per issue in this order: create, then
one update with changed issue fields, then a parent update, then each comment. `--dry-run` lists every write (`writes`) and reads only;
with `--full` each write has the exact `gh`/`glab` argument list and body.
Each tracker appears once, including any local issues destined for it. With local issues
and several destinations, previews also require `--tracker`. A real run lists each issue
once under `sent`, retaining its first operation's `kind` and create/claim `number`.
Its `operations` array lists every successful create, claim, update, parent change or comment,
in order; failures remain under `failed`. A tracker with `push = "off"` is skipped, or an error when named with
`--tracker`. An issue with nothing queued costs no call.

Before sending, `push` re-fetches the issue and merges three ways against the last
synced copy (`base`). A field only you changed is sent, one only the host changed is
taken. A title, body, state or parent both sides changed to different values is a conflict:
the host's value wins, `push` reports it under `conflicts` (and `status` shows it),
and `push --force` sends your value on top. Labels and assignees merge as additions
and removals. After a send `base` moves to what was sent, so a second `push` sends
nothing.

A comment is marked `posting` with an attempt id before it is sent, and carries a
hidden `<!-- agent-review id=<id> attempt=<attempt> -->` marker. If the response is
lost, the next `sync` or `push` finds the comment by that marker and records it
instead of sending it again. A create works the same way (the marker is in the body;
`sync` or `push` then gives the local issue its number). A send the host refuses (a
4xx other than a timeout or rate limit) puts the comment back in the queue with the
error kept under `errors`; any other failure leaves it marked as possibly sent. A
failure does not make `push` exit non-zero: it is listed under `failed`. A create with no answer, whether the call failed, its response could not be read, or the process died mid-call, is not sent again for two minutes after the later of its send and its last error, since the hosts list a new issue late and a search right after proves nothing; `push` reports it under `deferred`, and a later push claims it or sends it again.

## Testing

`AGT_GH_BIN`, `AGT_GLAB_BIN` and `AGT_TEA_BIN` replace the `gh`, `glab` and `tea`
executables; tests point the first two at `test/fixtures/fake-forge.sh`, which replays
canned responses and fails on any other call, and the third at `test/fixtures/fake-tea.sh`, which answers `tea logins list` and hands every other call to the same script, which behaves as `tea api -i` does: it exits 0 and prints `HTTP/1.1 <status>` to stderr, `404 Not Found` and the like for a `<key>.status` file, and serves a list without a `page` parameter whole. `test/fixtures/fake-steps.sh` replays numbered steps in call order for `agt ci wait`, and `test/fixtures/ci/*.json` hold the responses and the output for `agt ci failures`. `AGT_NOW=<unix seconds>` replaces the current time. It exists only so
tests can check age pruning and sync age; do not set it otherwise. `AGT_SYNC_CAP_MS` replaces the 15 seconds an auto-sync may take, for the same
reason. Default issue/review tests assert local operation; automatic-sync tests opt in explicitly. `AGT_OFFLINE=1` (`Env::offline`) also blocks explicit remote calls. Tests use temporary
`HOME`, `XDG_STATE_HOME`, `XDG_CONFIG_HOME` and git repositories with
`GIT_CONFIG_GLOBAL`/`GIT_CONFIG_NOSYSTEM`. See [AGENTS.md](../AGENTS.md#checks) for the required checks.
