# Architecture

A map of the main modules of `src/`: what each owns and where a change belongs.

## Layers

`src/core`, `src/store`, `src/git.rs` and `src/forge` are foundations. Every other top-level module
is a domain, except `cleanup`, `cli` and `main`. Foundations never import a domain module, and
domain modules never import each other. `test/integration/layering.rs` scans `src/` and fails on
the offending line; it classifies every top-level module as a foundation, a domain or an exception.

`src/cleanup` may import every domain's `prune` module, plus `worktree::cleanup` for its opt-in
`worktrees` kind. `src/cli` may import every domain.

## Foundations

### `src/core`

- Errors, clock and output. `clock.rs` also holds the sleeps between checks: `sleep`, which tests skip
  with `AGT_NOW`, and `sleep_unless`, which stays real and can be cancelled.
- `cwd.rs`: the directory agt started in, once `-C` has moved it.
- `json_keys.rs`: the snake_case keys `agt task` and `agt sessions search` print.
- `config.rs`: the configuration loader `agt schema` and `agt config` read.
- `waiting.rs`: the `--timeout` and `--interval` options and per-command defaults of every command
  that waits (exit 3 on timeout).
- `transcripts`: the one reader of Claude Code and Codex transcripts. It covers discovery, session
  lookup, records, turns and token usage. The `agt sessions` reports and index share it. `cache.rs`
  is the per-transcript cost cache in `agents/transcript-calls`, which `agt ps` reads and
  `agt cleanup` sweeps.
- `local.rs`: flock file locks, atomic private-file writes, and the state, config and cache
  directories that `src/task` and the session index use. The lock is a `.lock` file next to a store
  document, and a `.flock` file for task, session-index, port, trust and auto-merge documents.
  Older agt versions used directories at the `.lock` names, so they never see the `.flock` files.
- `harness.rs`: the agent-harness conventions agt recognises (scratch, Claude Code and Codex
  directories, transcript project patterns).
- `process.rs`: subprocess input and output capture, deadlines and process-group cleanup, shared by
  Git and forge calls. It also runs user-supplied commands: `status` for `agt wait`, worktree steps
  and hooks, and `tee` for `agt check`.
- `agents.rs`: running processes, `codex` ones with their directory, and live Claude Code session
  records. `agt ps` and `src/cleanup/procs.rs` use it. Worktree removal uses its checked native
  cwd enumeration.

### `src/store`

Locked documents and the persisted `model`.

### `src/git`

- `fast_forward.rs`: the fast-forward of a local branch, shared by `src/pr/local.rs` and `src/worktree`.
- `base.rs`: the base selection `agt branch` and `agt worktree create` share.

### `src/forge`

- Services, transports, anchors and markers.
- `landed.rs`: the read-only PR/MR lookup behind cleanup's forge evidence, with its `Lookup` trait
  and factory. `landed/` has one implementation per forge.
- `select.rs`: picks the tracker for one PR/MR.
- `auto.rs`: the shared auto-sync policy and the deadline of automatic calls.
- `github/ci.rs`, `gitlab/ci.rs`, `forgejo/ci.rs`: the reads behind `agt ci`.
- `transport/cli.rs`: `Cli::with_login_hint` and `Cli::spawn_failed` hold the login and install hints.

## Domains

- `src/review`: `agt review` and `agt status` (`commands/report.rs`). `commands/qa.rs` is `agt qa`,
  which keeps QA runs in the review target beside its threads. `commands/packet.rs` is
  `agt review packet`, which opens no store. `packet/rules.rs` finds the rule files.
  `git/diff.rs` produces the diffs.
- `src/issue`: `agt issue`.
- `src/task`: `agt task` (task records in `agents/tasks`).
- `src/sessions`: `agt sessions` (transcript reports and the session index) and `agt ps`.
  - The index lives in `agents/tasks/session-index` as a manifest and one shard per source file.
  - `live.rs` is `agt ps`: the table, Codex busy or idle from the rollout's tail, and the `--watch`
    event loop. The loop sleeps through `core/clock`, so tests run it at once under `AGT_NOW`.
- `src/wait.rs`: `agt wait`.
- `src/schema.rs`: `agt schema`, one table of every command's JSON.
- `src/config.rs`: `agt config`.
- `src/secrets`: `agt secrets` (the scan; its one rule table is `rules.rs`).
- `src/doctor`: `agt doctor`, host and repository setup checks. It is read-only unless `--fix --yes`
  is given. It imports only foundations. Its subprocesses go through `forge::transport::Cli::probe`
  under one deadline.
- `src/check`: `agt check`. `run` caches a command's pass per git tree in `.agt/checks/`. `run.rs`
  copies the command's output to stderr and a log. `prune.rs` is what `agt cleanup` uses to drop old entries.
- `src/branch`: `agt branch` (`check` runs the selected `pushed` and `landable` checks).

### `src/worktree`

`agt worktree`: create, prepare, port, list, delete, restore, and the sweep of landed work behind
`agt cleanup --kind worktrees`.

- `archive.rs`: `delete` keeps a snapshot backup as one `.tar.gz`. `backup.rs` lists the archives and
  the directories older agt versions made.
- `hooks.rs`: runs the `[worktree.hooks]` commands.
- `setup.rs`: the detached background setup behind `create --background` and `prepare --wait`.
- `trust.rs`: `agt worktree trust`, the gate on repository hooks, recorded in `agents/worktrees/trust.json`.
- `prune.rs`: the offline candidate check `agt cleanup` lists.
- Ports live in `agents/worktrees/ports.json`.

### `src/ci`

`agt ci`.

- `wait` waits for the checks of PRs, MRs, pipelines, commits and Actions runs. With `--merged` it
  waits for a PR or MR to merge or close.
- `watch.rs`: `watch`, which reports any change of a PR or MR.
  - `snapshot.rs`: what a poll read.
  - `events.rs`: the diff between two snapshots, and the event kinds.
- `poller.rs`: the loop `wait` and `watch` share (threaded reads, retries, event lines, signals).
- `provider.rs`: the `Provider` trait for what `agt ci` asks a forge, and its one factory.
  `provider/` has one implementation per forge, with that forge's poll, logs and retries.
- `poll.rs`: what one poll of a target returns, and the parts of it every forge shares.
- `failures.rs` (an MR) and `pull_failures.rs` (a GitHub or Forgejo PR): `agt ci failures`.
- `job.rs`: `log` and `retry` for one job or run.

### `src/pr`

`agt pr`.

- `provider.rs`: the one `Provider` trait (view, list, of_branch, create, update, set_open, comment,
  uploader, merge, enable_auto, disable_auto, capabilities).
- `mod.rs`: the one factory and the flow that names no forge.
- `github.rs`, `gitlab.rs`, `forgejo.rs`: implement the trait over `src/forge` transports.
  `remote.rs` holds what they share: the tracker and the write gate.
- `lifecycle.rs`: `close`, `reopen`, `comment` and `ready`.
- `upload.rs`: the file checks.
- `memo.rs`: the paused auto-merge methods in `agents/pr/auto-merge.json`.
- `local.rs`: the provider behind the global `--local` flag, a local branch against the local default
  branch, from local refs only.
  - `local/rebase.rs`: the rebase merge method.
  - `local/auto.rs`: the auto-merge wait: intent, 5 second polls for 270 seconds through
    `core/clock`, exit 3 on timeout.
  - `intent.rs`: the intents and paused methods in `agents/pr/local-auto-merge.json` under a per-key flock.
  - `gates.rs`: the `Gates` trait for the check, review and approval gates. `src/cli.rs` implements it
    from `check::passed_at` and `review::branch_review`, because `pr` may not import those domains.

## Exceptions

- `src/cleanup`: `agt cleanup`. It deletes across all namespaces, cache files and orphan processes.
- `src/cli/status.rs`: adds the PR, CI, pushed and landable fields to `agt status` through the other
  domains' commands.
- `src/cli/review_setup.rs`: `agt review setup`. It gathers the range, store target, PR/MR facts, CI
  jobs, linked issues and packet. It calls the review, PR, CI and issue domains, which may not import
  each other.
- `src/cli/complete.rs`: the live-value hooks of the shell completion scripts
  (`agt completions --list KIND`). `src/cli.rs` makes the scripts from the clap tree.
