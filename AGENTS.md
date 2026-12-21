# agt

Rust CLI (one binary, `agt`) whose `agt review` subcommand stores PR/MR-style review threads, runs and reviewer metadata per
repository in the main checkout's `.agt/reviews/`, shared by linked worktrees.
Issues live in `.agt/issues/`. Remote sync with GitHub, GitLab or Forgejo/Gitea (through `tea`) is opt-in.

## Checks

Run all three before committing:

```sh
mise run fmt
mise run clippy
mise run test
```

`cargo test` also works without nextest. `rust-version = "1.95"` is the floor; mise pins a newer toolchain.

`mise run install` installs the binary into `~/.cargo/bin`. Commands run as
`agt review <command>`, `agt qa <command>`, `agt status` (review and QA report; `src/review/commands/report.rs`), `agt issue <command>`, `agt cleanup`, `agt sessions <command>`, `agt ps`, `agt worktree <command>`, `agt branch <command>`, `agt completions <shell>` (`src/cli.rs`, from the clap tree), `agt wait`, `agt ci` (`wait`, `watch`, `failures`, `log`, `retry`), `agt secrets`, `agt pr` (`src/pr`, with `close`, `reopen`, `comment` and `ready` in `src/pr/lifecycle.rs`), `agt check` (`run`, `list`, `status`, `clear`), `agt doctor` (`--fix` writes only what `src/doctor/fixes.rs` lists), `agt config` (`show`, `check`; `src/config.rs`) and `agt schema` (`src/schema.rs`: one table of every command's JSON, and a unit test that fails for a command without an entry, so a new command adds one); the integration helper `Env::agt` prepends
`review` and `Env::issue*` (in `support/issue.rs`, with the fake issue tracker) prepend `issue`.

## Layout

`src/core` (errors, clock, output, `cwd.rs` for the directory agt started in once `-C` has moved it, `json_keys.rs` for the snake_case keys `agt task` and `agt sessions search` print), `src/store` (locked documents and the
persisted `model`), `src/git.rs` and `src/forge` (services, transports, anchors,
markers) are foundations. `src/review` and `src/issue` are domain modules; `agt qa`
(`src/review/commands/qa.rs`) belongs to the review domain and keeps QA runs in the review
target beside its threads. Foundations never
import a domain module and domain modules never import each other;
`test/integration/layering.rs` scans `src/` and fails on the offending line; every top-level module of `src/` must be classified there as a foundation, a domain or an exception (`cleanup`, `cli`, `main`), and `src/wait.rs` is a domain. `src/schema.rs` and `src/config.rs` are domains for `agt schema` and `agt config` (`core/config.rs` holds the loader they read). `src/core/waiting.rs` holds the `--timeout` and `--interval` options and per-command defaults of every command that waits (exit 3 on timeout). `src/cli/status.rs` adds the PR, CI, pushed and landable fields to `agt status` through the other domains' commands, and `src/cli/complete.rs` is the live-value hooks of the shell completion scripts (`agt completions --list KIND`); `src/cli` is a layering exception like `cleanup`. `src/task` is the `agt task` domain (task records in `agents/tasks`). `src/cleanup` is not a domain: it may import every domain's `prune` module, plus `worktree::cleanup` for its opt-in `worktrees` kind, and deletes across all namespaces, cache files and orphan processes. `src/sessions` is the `agt sessions` domain (transcript reports and the session index, which lives in `agents/tasks/session-index` as a manifest and one shard per source file) and `agt ps` (`live.rs`: the table, Codex busy/idle from the rollout's tail, and the `--watch` event loop, which sleeps through `core/clock` so tests run it at once under `AGT_NOW`) and `src/core/transcripts` is the one reader of Claude Code and Codex transcripts (discovery, session lookup, records, turns, and `cache.rs`, the per-transcript cost cache in `agents/transcript-calls` that `agt ps` reads and `agt cleanup` sweeps) that its reports and index share; `src/core/local.rs` holds the flock file locks (a `.lock` file next to a store document, a `.flock` file for task, session-index, port, trust and auto-merge documents, so older agt versions that used directories at the `.lock` names never see them), atomic private-file writes and the state, config and cache directories `src/task` and the index use. `src/core/harness.rs` names the agent-harness conventions (scratch, Claude Code and Codex directories, transcript project patterns) agt recognises. `src/core/process.rs` shares subprocess input/output capture, deadlines and process-group cleanup between Git and forge calls, and runs user-supplied commands (`status`) for `agt wait`, worktree steps and hooks. `src/worktree` is the `agt worktree` domain (create, prepare, port, list, delete with a snapshot backup kept as one `.tar.gz` (`archive.rs`; `backup.rs` lists the archives and the directories older agt versions made), the sweep of landed work behind `agt cleanup --kind worktrees`, restore; `hooks.rs` runs the `[worktree.hooks]` commands and `setup.rs` the detached background setup behind `create --background` and `prepare --wait`; ports live in `agents/worktrees/ports.json`; `trust.rs` is `agt worktree trust`, the gate on repository hooks, recorded in `agents/worktrees/trust.json`; `prune.rs` is the offline candidate check `agt cleanup` lists, `src/forge/landed.rs` the read-only PR/MR lookup behind cleanup's forge evidence); `src/core/agents.rs` reads running processes (and `codex` ones with their directory), including checked native cwd enumeration for worktree removal, and live Claude Code session records for it, for `agt ps` and for `src/cleanup/procs.rs`. `src/ci` is the `agt ci` domain (`wait` for the checks of PRs, MRs, pipelines, commits and Actions runs, or for a PR or MR to merge or close (`--merged`); `watch` for any change of a PR or MR, with `snapshot.rs` (what a poll read), `events.rs` (the diff between two snapshots and the event kinds) and `watch.rs`; `wait` and `watch` share the loop in `poller.rs` (threaded reads, retries, event lines, signals), and `poll.rs` is one read of a target's checks; `failures` for an MR (`failures.rs`) or a GitHub or Forgejo PR (`pull_failures.rs`), `log` and `retry` for one job or run (`job.rs`)); its forge reads live in `src/forge/github/ci.rs`, `src/forge/gitlab/ci.rs` and `src/forge/forgejo/ci.rs`. `src/secrets` is the `agt secrets` domain (the scan; its one rule table is `rules.rs`). `src/pr` is the `agt pr` domain: `provider.rs` is the one `Provider` trait (view, list, of_branch, create, update, set_open, comment, uploader, merge, enable_auto, disable_auto, capabilities) and `mod.rs` the one factory and the flow that names no forge; `github.rs`, `gitlab.rs` and `forgejo.rs` implement it over `src/forge` transports (`remote.rs` holds what they share: the tracker and the write gate; the login and install hints live in `Cli::with_login_hint` and `Cli::spawn_failed` in `src/forge/transport/cli.rs`), `upload.rs` is the file checks and `memo.rs` the paused auto-merge methods in `agents/pr/auto-merge.json`. `local.rs` is the provider behind the global `--local` flag (a local branch against the local default branch, from local refs only; `local/rebase.rs` the rebase merge method, `local/auto.rs` the auto-merge wait: intent, 5 second polls for 270 seconds through `core/clock`, exit 3 on timeout), `intent.rs` the intents and paused methods in `agents/pr/local-auto-merge.json` under a per-key flock, and `gates.rs` the `Gates` trait for the check, review and approval gates, which `src/cli.rs` implements from `check::passed_at` and `review::branch_review` because `pr` may not import those domains. The fast-forward of a local branch lives in `src/git/fast_forward.rs`, shared with `src/worktree`. `src/branch` is the `agt branch` domain (`check` runs the selected `pushed` and `landable` checks); the base selection it shares with `agt worktree create` lives in `src/git/base.rs`. `src/doctor` is the `agt doctor` domain (host and repository setup checks, read-only unless `--fix --yes` is given; it imports only foundations, and its subprocesses go through `forge::transport::Cli::probe` under one deadline). `src/check` is the `agt check` domain (`run` caches a command's pass per git tree in `.agt/checks/`; `run.rs` tees its output to stderr and a log, and `prune.rs` is what `agt cleanup` uses to drop old entries). Add new domains as sibling modules.

## Short output

Most commands print short output. The global `--full` (`src/cli.rs`, `core::output::full`) restores the long text.
A command needs no code for it when its long fields are paths of its JSON.
Add `.short(&[...])` rules (`Trim::Drop` or `Trim::Cut`) to its `src/schema.rs` entry.
`cli::run` applies them to the whole output, nested objects included, and marks `"trimmed": true`.
`agt schema` shows them as `needs_full`.
A command that prints lines or text applies the rules or reads `output::full()` itself.
`src/ci/watch.rs` calls `output::shorten` with the rules of `Kind::long_fields` (`src/ci/events.rs`), which `src/schema.rs` reads from `core::output`.
`src/worktree/backup.rs` reads `output::full()`.
The nested `status` of `review run end` and `qa run end` always leaves out the fields in `output::STATUS_SHORT` and `QA_STATUS_SHORT`, applied with `output::leave_out`.
`--dry-run` output and error text stay whole, except that the dry runs of `issue push` and `issue sync` leave out each write's `args` and `body`.
Most `show` commands stay whole, but `worktree backups show` is cut without `--full`: `file_modes` and `deleted` become counts.
A plan printed without `--yes` is cut like the result.

## Auto-sync

`agt issue` and `agt review` stay local by default. Global TOML configuration lives in
`$XDG_CONFIG_HOME/agt/config.toml`; the main checkout's `.config/agt.toml` overrides fields.
One `[[tracker]]` list (auto-filled from the git remotes picked by `[sync] remotes`, default `all`)
serves issues and pull requests (reviews and `agt pr`); an entry can be limited with
`issues = false` or `pull_requests = false`. `[sync]` sets `pull` (`manual | auto`; `off` is a config error) and `push` (`off | manual | auto`)
once; `[issues]`, `[pull_requests]` and each tracker (or its kind table) override them, in that
order of precedence. `pull = "auto"` enables stale reads (explicit commands always pull); `issue sync` and `review sync` pull, then push where `push` is `manual`/`auto` (`review sync` without `--pr` refreshes stored reviews only; `issue push`/`review publish` push only);  `push = "auto"` enables publication
of the changed issue or newly completed review run. Defaults: `pull = "manual"`, `push = "off"`:
work stays local and nothing is posted, automatic or explicit, until `push` is `manual` or `auto`
for the tracker; dry runs stay allowed. `agt pr` writes are refused only when `push` was set to `off`
explicitly. The repository file can raise a `push` mode, never lower the global one. The old
`[forge] post`, `[sync] auto_pull`/`auto_push` and `[[issues.tracker]]` keys are refused with an error
that names the file and the new key. `src/forge/select.rs` picks the tracker for one PR/MR (`--remote`, PR URL,
stored review, `origin`, the only one; a stored review wins and `--remote` may only confirm it); `agt ci` and `agt branch check` use it too (`--remote`), while
`agt cleanup` asks every pull request tracker for a branch's PR/MR (`forge::landed::Source`) and a PR merged on any counts as landed.

`src/forge/auto.rs` holds shared policy and the 15-second automatic-call deadline.
`src/issue/auto.rs` and `src/review/commands/auto.rs` choose the eligible records.
Automatic failures preserve local changes. Private notes/links never leave the machine.
Explicit remote commands opt in independently; `--offline` and `AGT_OFFLINE=1` block them too.
Tests must opt in when checking automatic behavior and isolate HOME/XDG/git/forge tools.

## Release

Bump `version` in `Cargo.toml`, land it on `main`, wait for its `ci` run on `main` to pass, then push a
`v<version>` tag; the release workflow refuses a commit without that run, and builds `agt-<tag>-<target>.tar.gz`, one `agt` file each. Hosts install the version pinned in
the dotfiles mise config (`home/dot_config/mise/config.toml` in the chezmoi
source), so bump that pin, together with any minimum-version raise below, in one dotfiles
commit. Minimums are per file: a skill or reference file (under
`home/dot_config/exact_agents/exact_skills/` in the chezmoi source) that relies on agt names
its minimum next to its link to the skill file `shared/agt.md`, so one skill can name several.
`shared/agt.md` names no minimum.

What these mean for agt: the pin decides which agt version every host runs, so a change on
`main` reaches hosts only after a release and a pin bump. A file's minimum version is the
oldest agt whose commands, flags and store schema (`VERSION` in `src/store/model.rs`) that
file relies on. When a release adds or changes one of them, raise the minimum in every file
that relies on it, and never to a version that is not yet tagged.

## Conventions

- Integration tests live in `test/integration/` (one test binary) and fixtures
  in `test/fixtures/`; unit tests stay in `#[cfg(test)]` modules.
- Tests MUST use a temporary `HOME`, `XDG_STATE_HOME`, `XDG_CONFIG_HOME` and git
  repository, and fake `gh`/`glab`/`tea` through `AGT_GH_BIN`, `AGT_GLAB_BIN` and
  `AGT_TEA_BIN`. They never touch real state or call a real forge.
- Build output goes to `target`.
- Git, `gh`, `glab` and `tea` run as subprocesses so behavior matches the command line.
