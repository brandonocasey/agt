use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::PoisonError;

use super::{Repo, text};
use crate::core::error::{Error, Result, ctx, fail};
use crate::core::process;

fn no_credential_prompts(command: &mut Command) {
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "false")
        .env("SSH_ASKPASS", "false")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GCM_INTERACTIVE", "never");
}

impl Repo {
    /// `git args` in the work tree, with the options every call shares.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("git");
        command
            .current_dir(&self.root)
            // `git status` and friends would otherwise refresh and rewrite the index of a
            // worktree that is only being read.
            // A user's `log.showSignature` would put signature text ahead of every parsed field.
            // Their `i18n.logOutputEncoding` would print text that is not UTF-8.
            .args([
                "--no-optional-locks",
                "-c",
                "core.quotepath=false",
                "-c",
                "log.showSignature=false",
                "-c",
                "i18n.logOutputEncoding=UTF-8",
            ])
            .args(args)
            .envs(self.env.iter().map(|(key, value)| (key, value)));
        if matches!(args, ["ls-remote" | "fetch" | "submodule", ..]) {
            no_credential_prompts(&mut command);
        }
        command
    }

    pub(super) fn exec(
        &self,
        args: &[&str],
        input: Option<Vec<u8>>,
        env: &[(&str, &Path)],
    ) -> Result<Output> {
        self.exec_paths(args, &[], input, env)
    }

    fn exec_paths(
        &self,
        args: &[&str],
        paths: &[PathBuf],
        input: Option<Vec<u8>>,
        env: &[(&str, &Path)],
    ) -> Result<Output> {
        let mut command = self.command(args);
        command.args(paths).envs(env.iter().copied());
        let captured = process::output(&mut command, input.as_deref(), None)
            .map_err(ctx(format!("run git {}", args.join(" "))))?;
        captured
            .input
            .map_err(ctx(format!("write to git {}", args.join(" "))))?;
        Ok(captured.output)
    }

    pub fn checked(
        &self,
        args: &[&str],
        input: Option<Vec<u8>>,
        env: &[(&str, &Path)],
    ) -> Result<Vec<u8>> {
        self.checked_paths(args, &[], input, env)
    }

    pub fn checked_paths(
        &self,
        args: &[&str],
        paths: &[PathBuf],
        input: Option<Vec<u8>>,
        env: &[(&str, &Path)],
    ) -> Result<Vec<u8>> {
        let output = self.exec_paths(args, paths, input, env)?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return fail(format!("git {} failed: {}", args.join(" "), stderr.trim()));
        }
        Ok(output.stdout)
    }

    /// Runs `git args` and returns its output, giving up after `seconds`. For commands that
    /// talk to a remote, which must not hang or ask anything: no credential prompt of any kind
    /// (git, ssh, askpass helpers, credential managers), ssh in batch mode with a connect
    /// timeout, and git in its own process group so that a timeout or a signal to agt kills ssh with it.
    pub fn git_within(&self, args: &[&str], seconds: u64) -> Result<Vec<u8>> {
        let ssh = self.batch_ssh_command(args);
        let mut command = self.command(args);
        no_credential_prompts(&mut command);
        command.env("GIT_SSH_COMMAND", ssh);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
        let captured = process::output(&mut command, None, Some(deadline)).map_err(|error| {
            if error.kind() == ErrorKind::TimedOut {
                Error::new(format!(
                    "git {} took longer than {seconds}s",
                    args.join(" ")
                ))
            } else {
                Error::new(format!("run git {}: {error}", args.join(" ")))
            }
        })?;
        if !captured.output.status.success() {
            return fail(format!("git {} failed", args.join(" ")));
        }
        Ok(captured.output.stdout)
    }

    /// The ssh command a remote check uses: the user's own (`GIT_SSH_COMMAND`, `core.sshCommand`,
    /// `GIT_SSH`, in git's order of precedence) with batch mode and a connect timeout added, or
    /// plain ssh with them. `GIT_SSH` is a program path git runs without a shell, so it is quoted.
    /// `core.sshCommand` is read with the `--git-dir` and `--work-tree` of `args`, as the command
    /// itself resolves the repository: a stray `core.worktree` would otherwise fail the read.
    fn batch_ssh_command(&self, args: &[&str]) -> String {
        let mut config: Vec<&str> = Vec::new();
        let mut rest = args.iter();
        while let Some(&flag) = rest.next() {
            match (flag, rest.clone().next()) {
                ("--git-dir" | "--work-tree", Some(&value)) => {
                    config.extend([flag, value]);
                    rest.next();
                }
                _ => break,
            }
        }
        config.extend(["config", "core.sshCommand"]);
        let nonempty = |value: Option<String>| value.filter(|command| !command.is_empty());
        let own = nonempty(std::env::var("GIT_SSH_COMMAND").ok())
            .or_else(|| nonempty(self.git_opt(&config).ok().flatten()))
            .or_else(|| {
                nonempty(std::env::var("GIT_SSH").ok())
                    .map(|program| format!("'{}'", program.replace('\'', "'\\''")))
            });
        format!(
            "{} -o BatchMode=yes -o ConnectTimeout=5",
            own.as_deref().unwrap_or("ssh")
        )
    }

    pub fn git(&self, args: &[&str]) -> Result<String> {
        text(self.checked(args, None, &[])?)
    }

    /// Like [`Self::git`], for output that holds commit text. A commit can hold text that is not
    /// UTF-8, and its bad bytes become `\u{fffd}`.
    pub fn commit_text(&self, args: &[&str]) -> Result<String> {
        let output = self.checked(args, None, &[])?;
        Ok(String::from_utf8_lossy(&output)
            .trim_end_matches('\n')
            .to_owned())
    }

    pub fn git_opt(&self, args: &[&str]) -> Result<Option<String>> {
        Ok(self.ask(args)?.0)
    }

    /// Like [`Self::git_opt`], with whether the answer is settled. Only exit 0, or exit 1 for a
    /// missing value, settles it.
    pub(super) fn ask(&self, args: &[&str]) -> Result<(Option<String>, bool)> {
        let output = self.exec(args, None, &[])?;
        if !output.status.success() {
            return Ok((None, output.status.code() == Some(1)));
        }
        let value = Some(text(output.stdout)?).filter(|value| !value.is_empty());
        Ok((value, true))
    }

    /// [`Self::git_opt`] for a fact about refs, kept if this `Repo` remembers them.
    pub(super) fn ref_fact(&self, args: &[&str]) -> Result<Option<String>> {
        self.remembered_ref_fact(args, || self.ask(args))
    }

    /// Returns the first kept answer, or else `read`'s. An answer is kept when this `Repo`
    /// remembers refs and it is settled.
    pub(super) fn remembered_ref_fact(
        &self,
        args: &[&str],
        read: impl FnOnce() -> Result<(Option<String>, bool)>,
    ) -> Result<Option<String>> {
        let Some(refs) = &self.refs else {
            return Ok(read()?.0);
        };
        let key = args.join("\0");
        let known = refs.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(value) = known.get(&key) {
            return Ok(value.clone());
        }
        drop(known);
        let (value, settled) = read()?;
        if settled {
            refs.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key, value.clone());
        }
        Ok(value)
    }

    /// When this `Repo` remembers refs, it reads HEAD's commit and branch in one call. It keeps
    /// both, so [`Repo::head`] and [`Repo::current_branch`] cost one git call together. An
    /// unborn HEAD keeps nothing: each of them then asks as usual.
    pub(super) fn remember_head(&self) -> Result<()> {
        let Some(refs) = &self.refs else {
            return Ok(());
        };
        let branch_args = ["symbolic-ref", "--quiet", "HEAD"];
        let commit_args = ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"];
        let branch_key = branch_args.join("\0");
        let commit_key = commit_args.join("\0");
        let kept = |key: &str| {
            refs.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains_key(key)
        };
        if kept(&branch_key) || kept(&commit_key) {
            return Ok(());
        }
        let output = self.exec(
            &["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"],
            None,
            &[],
        )?;
        if !output.status.success() {
            return Ok(());
        }
        let printed = text(output.stdout)?;
        let mut lines = printed.lines();
        if let (Some(commit), Some(symbolic), None) = (lines.next(), lines.next(), lines.next()) {
            let branch = Some(symbolic)
                .filter(|name| name.starts_with("refs/heads/"))
                .map(str::to_owned);
            // Git prints `HEAD` for the name of a detached HEAD, which has no branch.
            if branch.is_some() || symbolic == "HEAD" {
                let mut known = refs.lock().unwrap_or_else(PoisonError::into_inner);
                known.insert(branch_key, branch);
                known.insert(commit_key, Some(commit.to_owned()));
            }
        }
        Ok(())
    }

    /// The exit code of `git <args>` (`None` when a signal ended it) and its stderr, for the
    /// commands whose codes mean more than failure.
    pub fn probe(&self, args: &[&str]) -> Result<(Option<i32>, String)> {
        let output = self.exec(args, None, &[])?;
        Ok((
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ))
    }
}
