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

Read [docs/architecture.md](docs/architecture.md) before you add, move or split a module, or when
you do not know which module owns something. It maps the main modules of `src/`. Update it in the same change.

- Foundations (`src/core`, `src/store`, `src/git`, `src/forge`) never import a domain module, and
  domain modules never import each other. `test/integration/layering.rs` scans `src/` and fails on
  the offending line.
- Every top-level module of `src/` MUST be classified in that test as a foundation, a domain or an
  exception (`cleanup`, `cli`, `main`). Add new domains as sibling modules.
- A new command adds an entry to the table in `src/schema.rs`; a unit test fails without one.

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

Run `agt-release <version>` in this checkout. It does the steps below and leaves the new pin uncommitted.
A second run continues where the first one stopped. When a check failed by chance, first restart it with
`gh run rerun <run-id> --failed`. When `main` needs a fix, tag the fixed commit by hand, then run the script again.
Raising minimum versions stays a manual step. The script is `home/private_dot_local/bin/executable_agt-release`
in the chezmoi source of the dotfiles. The settings of Claude Code and Codex ask the user before an agent runs it.

By hand: bump `version` in `Cargo.toml`, land it on `main`, wait for its `ci` run on `main` to pass, then push a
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
