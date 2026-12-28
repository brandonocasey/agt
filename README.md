# agt

**Keep coding work organized across agents, sessions, and branches.**

`agt` is a command-line toolkit for people working with coding agents.
It keeps review findings, issues, and task records outside the chat.
It also manages Git worktrees and reports agent activity, costs, and CI results.

Use it from your terminal, scripts, Claude Code, Codex, or another coding agent.
You or your agent do the coding and reviewing; `agt` records and coordinates that work.

[Get started](docs/getting-started.md) · [Command reference](docs/reference.md)

## Why use it?

Coding work often outlasts a chat session.
A reviewer finds a problem, another agent fixes it, and a later session checks it.
Meanwhile, branches, worktrees, and background jobs accumulate.

`agt` gives that work a record you can inspect and reuse:

- **Continue a review later.** Keep findings, replies, decisions, and fixes together.
- **See what still needs review.** Track reviewed changes across commits, rebases, and squashes.
- **Work on several tasks.** Give each branch its own checkout, dependencies, and development port.
- **Find earlier work.** Search past prompts and inspect running Claude Code and Codex sessions.
- **Control what gets shared.** Keep issues and reviews local, with optional GitHub, GitLab or Forgejo/Gitea sync.

You can adopt one command without setting up the rest.
Local issues and reviews need a Git repository, but no hosted project or login.

## What it offers

### Reviews that survive the chat

`agt review` stores comments and findings against a branch or commit range.
Threads support file locations, replies, questions, and resolutions.
You can edit or delete your own comments.
Use `agt review edit|delete` or `agt qa edit|delete`.
`delete` prints a plan until you pass `--yes`; `--force` is a hidden alias.
Every destructive command does the same.
Commands that send a request to a forge take `--dry-run`.
[Confirm and preview](docs/reference.md#confirm-and-preview) lists them.
`publish` sends the change for a posted one.
Imported comments and ones being posted are refused.
Review records capture who reviewed which changes and what happened to each finding.
`agt review packet` writes the diffs, changed functions and matching `AGENTS.md` rules
to one file. Reviewers then skip gathering them.
`agt review setup` prints what a review needs to start. It reports the range, store target,
earlier reviews and CI jobs. With `--packet-dir` it writes the packet too.

A review can start before a pull request or merge request exists.
Later, you can import its discussions and publish local findings and summaries.
Coverage checks help identify changes that still need review after fixes or rebases.

`agt qa` records testing the same way: which checks ran, where, with what outcome and
evidence, and the bugs they found. Checks go stale when the content changes.
The QA summary comment on a PR/MR shows them beside the review summary.

[Review commands](docs/reference.md#commands) · [QA](docs/reference.md#qa) · [Coverage rules](docs/reference.md#reviewed-counting-and-pruning-rules)

### Issues and tasks you can pick up later

`agt issue` keeps a local backlog with comments, private notes, and links to related work.
It can also mirror GitHub, GitLab and Forgejo/Gitea issues and send queued updates.
Create sub-issues with `--parent`; GitLab children publish as native Tasks.
Private notes and local links stay on your machine.

`agt task` stores task records for work that spans sessions.
Issues and reviews belong to a repository; task records live in your user state directory.

[Issues](docs/reference.md#issues) · [Tasks](docs/reference.md#tasks)

### Separate workspaces for parallel work

A Git worktree gives a branch its own directory.
`agt worktree` creates these directories and can install dependencies and assign development ports.
Its reports show branch state, changed files, and active agents.
Removal saves a backup that you can restore later.

`agt branch` checks whether a branch matches its remote and whether merging would conflict.
`agt cleanup` previews stale records and other leftovers before deletion.
Removing landed worktrees requires selecting them explicitly.

[Worktrees](docs/reference.md#worktrees) · [Branch checks](docs/reference.md#branch) · [Cleanup](docs/reference.md#cleanup)

### Visibility into agent work

`agt ps` shows running Claude Code and Codex sessions, including status and working directory. `agt ps --watch` prints `initial`, `change` and `final` events.
`--until` or `--timeout` ends it.
`agt sessions` searches past prompts and reports token usage, tool errors, and permission denials.

Cost reports use transcript usage and built-in model prices. Your own prices file can override them.
Models without prices are marked as unpriced.

These reports help you find earlier decisions and understand where agent time and spending went.

[Running agents](docs/reference.md#ps) · [Session reports](docs/reference.md#sessions)

Output formats, error lines and exit statuses: [Output and errors](docs/reference.md#output-and-errors).

### Routine checks and GitHub/GitLab/Forgejo workflows

- `agt pr` shows, lists, creates, edits, closes, reopens, comments on and readies PRs/MRs.
  It also merges them and uploads images for their descriptions.
  With `--local`, `show`, `list`, `merge` and `merge --auto` work on local branches with no forge.
- `agt pr merge` fast-forwards, or rebases first with `--method rebase`. `merge --auto` waits up to 270 seconds, then exits 3 if a gate still fails.
- `agt ci` waits for checks, or for a PR or MR to merge or close. `agt ci watch` prints an event for each change of a PR or MR (comments, reviews, checks, pushes, rebases, close or merge). Its failure report lists the failed checks of a GitHub or Forgejo PR (with failing steps on Forgejo). For a GitLab MR it also compares failures against default-branch history. `ci log` prints or searches one job's log (GitLab, GitHub or Forgejo). `ci retry` reruns a job, or the failed jobs of a GitLab pipeline or GitHub run. It also reruns a whole Forgejo/Gitea run.
- `agt secrets` scans repository files for credential patterns without printing matched values.
- `agt config show` prints each setting and the file it came from; `agt config check` validates both config files.
- `agt status` shows review, QA, PR/MR, checks, pushed and landable state for the branch.
- `agt schema <command>` prints the JSON fields and types a command prints.
- `agt doctor` checks host tools and repository setup, with hints for problems it finds. `agt doctor --fix --yes` applies the safe ones.
- `agt check run` skips a test or lint run that passed on this tree.
  It records a pass only if the code did not change during the run.
  `check list`, `check status` and `check clear` (with `--yes`) show and drop the passes.
- `agt completions <bash|zsh|fish|elvish|powershell>` prints a shell completion script for every command and flag.
  It also completes live branches, worktrees, issue keys, task ids, backup ids and review targets.
  `agt completions --list KIND` prints them.
- `agt wait` waits up to a timeout for one condition:
  - a path exists, or a file is non-empty or matches a regex
  - a process is gone, or no running process of this user matches a command-line regex
  - a check succeeds

[Pull and merge requests](docs/reference.md#pr) · [CI](docs/reference.md#ci) · [Secrets](docs/reference.md#secrets)

[Doctor](docs/reference.md#doctor) · [Check](docs/reference.md#check) · [Wait](docs/reference.md#wait) · [Schema](docs/reference.md#schema)

## How it fits into your workflow

`agt` is one Rust binary that uses Git and the GitHub, GitLab and Forgejo/Gitea command-line tools.
Most commands return JSON for agents and scripts.
Activity and diagnostic commands also provide readable tables or text.
Every list prints `{count, <plural>: [...]}` and takes `--limit`.
A PR or MR argument takes a bare number.
`ci log` and `ci retry` read a bare number as a job.
Issue arguments read it as an issue number.
Old verbs such as `view` and `remove` still work.
[Lists, names and arguments](docs/reference.md#lists-names-and-arguments) lists the rules.

Issues and reviews stay local by default.
`agt issue sync` and `agt review sync` always pull (review sync only refreshes reviews already stored; `--pr` starts one), then push local changes only where `[sync] push` is `"manual"` or `"auto"`; the default `off` only pulls. `issue push` and `review publish` only push.
One `[[tracker]]` list, filled from all your git remotes (`[sync] remotes = "all"`; `"origin"` and `"none"` narrow it), serves issues and pull requests. `pull` (`manual`, `auto`) and `push` (`off`, `manual`, `auto`) modes are set once in `[sync]` and can be overridden for issues, for pull requests and for each tracker. The default is manual pulls and no pushes.

The global `-C, --directory <DIR>` flag runs a command as if agt started in `DIR`, like `git -C`.
It goes before or after the subcommand.
Relative path arguments are taken from `DIR`.
`agt worktree delete` and `agt cleanup --kind worktrees` protect the worktree agt started in.

Most commands print short output.
The global `--full` flag prints the long text whole; see [Short output](docs/reference.md#short-output-and---full).

`--offline` (also `AGT_OFFLINE=1`) is a global flag that blocks network access.
The reference lists each command's behavior.

- The issue and review commands stay local.
- `agt pr` (except `--local`), `agt ci` and the remote checks refuse to run.
- `agt branch check` and `agt worktree` skip the remote refresh.

Repository records live in the main checkout's `.agt/` directory, shared by linked worktrees.
Keep that directory out of Git; it contains your local review and issue data.
You choose when to share records through GitHub, GitLab or Forgejo/Gitea.

GitHub integration needs an authenticated `gh`; GitLab integration needs an authenticated `glab`; Forgejo and Gitea integration needs a logged-in `tea` ([details](docs/reference.md#forgejo-and-gitea)).
Session reports support Claude Code and Codex transcripts.
Release binaries cover Apple Silicon macOS and Linux on x64 or arm64.
Windows is not supported.

## Start here

Follow [Getting started](docs/getting-started.md) to install `agt` and try local issues and reviews.
Use the [command reference](docs/reference.md) for flags, storage, and detailed behavior, and [configuration and environment](docs/reference.md#configuration-and-environment) for config files and `AGT_*` variables.
For development checks and repository conventions, see [AGENTS.md](AGENTS.md).
