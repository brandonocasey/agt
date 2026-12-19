//! `agt doctor`: rows, fix hints and exit status, with fake gh/glab/mise and an isolated repo.

use serde_json::Value;

use crate::support::forge::forgejo;
use crate::support::process::wait_until;
use crate::support::{Env, OutputText, executable};

const AUTH: [&str; 4] = ["auth", "status", "--hostname", "github.com"];

/// A repository with a commit and a GitHub origin, and a fake mise that pins agt to `pin`.
fn setup(pin: &str) -> Env {
    let env = Env::new();
    env.write("README.md", "hello\n");
    env.commit_all("init");
    env.git(&[
        "remote",
        "add",
        "origin",
        "https://user:secret@github.com/o/r.git",
    ]);
    let mise = env.path("mise");
    let listing =
        format!(r#"{{"github:brandonocasey/agt":[{{"version":"{pin}","active":true}}]}}"#);
    executable(&mise, format!("#!/bin/sh\necho '{listing}'\n"));
    env
}

/// Exit code and the JSON report of `agt doctor --json`.
fn doctor(env: &Env) -> (Option<i32>, Value) {
    doctor_in(env, &env.repo)
}

/// The same, started in `dir`.
fn doctor_in(env: &Env, dir: &std::path::Path) -> (Option<i32>, Value) {
    let output = env
        .bin(dir)
        .env("AGT_MISE_BIN", env.path("mise"))
        .args(["doctor", "--json"])
        .output()
        .expect("agt runs");
    let report = serde_json::from_slice(&output.stdout).expect("JSON report");
    (output.status.code(), report)
}

fn row<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("no row {name}: {report}"))
}

#[test]
fn a_logged_in_repo_with_only_warnings_exits_0() {
    let env = setup("99.0.0");
    env.respond(&AUTH, "Logged in to github.com account octo (keyring)");
    let (code, report) = doctor(&env);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(report["status"], "warn");
    let auth = row(&report, "auth github.com");
    assert_eq!(auth["status"], "ok");
    assert_eq!(auth["detail"], "gh as octo");
    let version = row(&report, "agt version");
    assert_eq!(version["status"], "warn");
    assert_eq!(version["fix"], "mise install");
    let ignore = row(&report, "git ignore");
    assert_eq!(ignore["status"], "warn");
    assert!(ignore["fix"].as_str().unwrap().contains(".worktrees/"));
    assert_eq!(row(&report, "origin")["detail"], "github.com/o/r");
    assert_eq!(row(&report, "default branch")["status"], "ok");
    assert!(!report.to_string().contains("secret"));
}

#[test]
fn an_unignored_agt_directory_is_a_warning() {
    let env = setup("0.0.1");
    let global = env.path("gitignore");
    std::fs::write(&global, ".worktrees/\n/.cache/agents/scratch/\n").unwrap();
    let (_, report) = doctor(&env);
    let ignore = row(&report, "git ignore");
    assert_eq!(ignore["status"], "warn", "{report}");
    assert_eq!(ignore["detail"], "not ignored: /.agt/");
    env.write(
        ".gitignore",
        ".worktrees/\n/.agt/\n/.cache/agents/scratch/\n",
    );
    let (_, report) = doctor(&env);
    assert_eq!(row(&report, "git ignore")["status"], "ok", "{report}");
}

/// The git ignore row of `agt doctor` run outside any repository. `lines` is the excludes file.
fn ignore_row_outside_a_repository(lines: &str) -> Value {
    let env = setup("0.0.1");
    std::fs::write(env.path("gitignore"), lines).unwrap();
    let outside = env.path("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let (_, report) = doctor_in(&env, &outside);
    row(&report, "git ignore").clone()
}

#[test]
fn a_repository_whose_config_git_cannot_parse_gets_a_row_with_gits_message() {
    let env = setup("0.0.1");
    let config = env.repo.join(".git").join("config");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("[core\n");
    std::fs::write(&config, text).unwrap();
    let (_, report) = doctor(&env);
    let repository = row(&report, "repository");
    assert_eq!(repository["status"], "warn", "{report}");
    assert!(
        repository["detail"]
            .as_str()
            .unwrap()
            .contains("bad config line"),
        "{repository}"
    );
}

#[test]
fn outside_a_repository_doctor_has_no_repository_row() {
    let env = setup("0.0.1");
    let outside = env.path("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let (_, report) = doctor_in(&env, &outside);
    assert!(
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["name"] != "repository"),
        "{report}"
    );
}

#[test]
fn with_git_missing_doctor_has_no_repository_row_inside_or_outside_a_repository() {
    let env = setup("0.0.1");
    let outside = env.path("outside");
    let no_tools = env.path("no-tools");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&no_tools).unwrap();
    for dir in [&env.repo, &outside] {
        let output = env
            .bin(dir)
            .env("AGT_MISE_BIN", env.path("mise"))
            .env("PATH", &no_tools)
            .args(["doctor", "--json"])
            .output()
            .expect("agt runs");
        let report: Value = serde_json::from_slice(&output.stdout).expect("JSON report");
        assert_eq!(row(&report, "git")["status"], "fail", "{report}");
        assert!(
            report["checks"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["name"] != "repository"),
            "{}: {report}",
            dir.display()
        );
    }
}

#[test]
fn outside_a_repository_a_parent_directory_line_ignores_the_scratch_path() {
    let ignore = ignore_row_outside_a_repository(".worktrees/\n/.agt/\n/.cache/agents/\n");
    assert_eq!(ignore["status"], "ok", "{ignore}");
    let ignore = ignore_row_outside_a_repository(".worktrees/\n/.agt/\n/.cache/agents/scratch/\n");
    assert_eq!(ignore["status"], "ok", "{ignore}");
}

#[test]
fn outside_a_repository_an_uncovered_path_still_warns() {
    let ignore = ignore_row_outside_a_repository(".worktrees/\n/.agt/\n");
    assert_eq!(ignore["status"], "warn", "{ignore}");
    assert_eq!(ignore["detail"], "not ignored: /.cache/agents/scratch/");
    // A line for a sibling directory or a longer path covers nothing.
    let ignore = ignore_row_outside_a_repository(
        ".worktrees/\n/.agt/\n/.cache/other/\n/.cache/agents/scratch/probe/deeper/\n",
    );
    assert_eq!(ignore["status"], "warn", "{ignore}");
}

#[test]
fn outside_a_repository_a_later_negation_reincludes_the_path() {
    let ignore =
        ignore_row_outside_a_repository(".worktrees/\n/.agt/\n/.cache/agents/\n!/.cache/agents/\n");
    assert_eq!(ignore["status"], "warn", "{ignore}");
    let ignore =
        ignore_row_outside_a_repository(".worktrees/\n!.worktrees/\n/.agt/\n/.cache/agents/\n");
    assert_eq!(ignore["detail"], "not ignored: .worktrees/", "{ignore}");
    // An earlier negation is overridden by the later ignore line.
    let ignore =
        ignore_row_outside_a_repository("!/.cache/agents/\n.worktrees/\n/.agt/\n/.cache/agents/\n");
    assert_eq!(ignore["status"], "ok", "{ignore}");
}

#[test]
fn missing_auth_for_the_origin_forge_fails_with_exit_1() {
    let env = setup("0.0.1");
    let (code, report) = doctor(&env);
    assert_eq!(code, Some(1), "{report}");
    let auth = row(&report, "auth github.com");
    assert_eq!(auth["status"], "fail");
    assert_eq!(auth["fix"], "gh auth login --hostname github.com");
    assert_eq!(row(&report, "agt version")["status"], "ok");
}

#[test]
fn a_broken_repo_config_fails_and_names_the_file() {
    let env = setup("0.0.1");
    env.respond(&AUTH, "Logged in to github.com account octo (keyring)");
    env.write_repo_config("[sync]\nauto_pul = true\n");
    let (code, report) = doctor(&env);
    assert_eq!(code, Some(1), "{report}");
    let config = row(&report, "repo config");
    assert_eq!(config["status"], "fail");
    assert!(config["detail"].as_str().unwrap().contains("agt.toml"));
}

#[test]
fn a_removed_key_only_in_the_global_file_fails_only_the_global_row() {
    let env = setup("0.0.1");
    env.respond(&AUTH, "Logged in to github.com account octo (keyring)");
    env.write_config("[sync]\nauto_pull = true\n");
    env.write_repo_config("[sync]\nremotes = \"all\"\n");
    let (code, report) = doctor(&env);
    assert_eq!(code, Some(1), "{report}");
    let global = row(&report, "global config");
    assert_eq!(global["status"], "fail", "{report}");
    assert!(
        global["detail"]
            .as_str()
            .unwrap()
            .contains("[sync] auto_pull")
    );
    let repo = row(&report, "repo config");
    assert_eq!(repo["status"], "ok", "{report}");
    assert!(repo["detail"].as_str().unwrap().contains("agt.toml parses"));
}

#[test]
fn a_removed_key_in_the_repo_file_fails_the_repo_row_with_its_replacement() {
    let env = setup("0.0.1");
    env.respond(&AUTH, "Logged in to github.com account octo (keyring)");
    env.write_repo_config("[forge]\npost = false\n");
    let (_, report) = doctor(&env);
    let repo = row(&report, "repo config");
    assert_eq!(repo["status"], "fail", "{report}");
    let detail = repo["detail"].as_str().unwrap();
    assert!(detail.contains("agt.toml"), "{detail}");
    assert!(
        detail.contains("remove it; push is off by default"),
        "{detail}"
    );
    assert_eq!(row(&report, "global config")["status"], "ok", "{report}");
}

#[test]
fn the_table_lists_a_fix_under_each_failed_row() {
    let env = setup("0.0.1");
    let output = env
        .bin(&env.repo)
        .env("AGT_MISE_BIN", env.path("mise"))
        .args(["doctor", "--format", "table"])
        .output()
        .unwrap();
    let text = output.stdout_text();
    assert!(text.contains("fail  auth github.com"), "{text}");
    assert!(
        text.contains("fix: gh auth login --hostname github.com"),
        "{text}"
    );
}

#[test]
fn a_failing_mise_shows_its_error_and_a_matching_fix() {
    let env = setup("0.0.1");
    env.respond(&AUTH, "Logged in to github.com account octo (keyring)");
    let mise = env.path("mise");
    executable(
        &mise,
        "#!/bin/sh\necho 'mise ERROR Config files are not trusted' >&2\necho 'more' >&2\nexit 1\n",
    );
    let (_, report) = doctor(&env);
    let version = row(&report, "agt version");
    assert_eq!(version["status"], "warn");
    assert!(
        version["detail"]
            .as_str()
            .unwrap()
            .contains("mise ERROR Config files are not trusted"),
        "{version}"
    );
    assert!(!version["detail"].as_str().unwrap().contains("more"));
    assert_eq!(version["fix"], "mise trust");

    executable(
        &mise,
        "#!/bin/sh\necho 'mise WARN old config' >&2\necho 'mise ERROR real cause' >&2\necho 'trailer' >&2\nexit 1\n",
    );
    let (_, report) = doctor(&env);
    let detail = row(&report, "agt version")["detail"].to_string();
    assert!(
        detail.contains("real cause") && !detail.contains("WARN"),
        "{detail}"
    );

    executable(
        &mise,
        "#!/bin/sh\necho 'warming up' >&2\necho 'boom' >&2\nexit 1\n",
    );
    let (_, report) = doctor(&env);
    let detail = row(&report, "agt version")["detail"].to_string();
    assert!(
        detail.contains("boom") && !detail.contains("warming"),
        "{detail}"
    );

    executable(&mise, "#!/bin/sh\necho 'boom' >&2\nexit 1\n");
    let (_, report) = doctor(&env);
    assert_eq!(
        row(&report, "agt version")["fix"],
        "fix the mise error above"
    );
}

#[test]
fn an_origin_that_is_not_a_forge_warns_instead_of_failing() {
    let env = setup("0.0.1");
    env.git(&[
        "remote",
        "set-url",
        "origin",
        "https://git.example.invalid/o/r.git",
    ]);
    let (_, report) = doctor(&env);
    let auth = row(&report, "auth git.example.invalid");
    assert_eq!(auth["status"], "warn", "{report}");
    assert!(
        auth["detail"].as_str().unwrap().contains(
            "no gh, glab or tea login for git.example.invalid; forge features unavailable"
        )
    );
    assert_ne!(report["status"], "fail", "{report}");
    assert_eq!(row(&report, "auth tea")["fix"], "tea login add", "{report}");
}

#[test]
fn a_repo_without_a_default_branch_gets_a_plain_detail() {
    let env = Env::new();
    env.git(&["symbolic-ref", "HEAD", "refs/heads/trunk"]);
    env.write("a.txt", "a");
    env.commit_all("a");
    let (_, report) = doctor(&env);
    let branch = row(&report, "default branch");
    assert_eq!(branch["status"], "fail");
    assert_eq!(branch["detail"], "cannot find the default branch");
    assert_eq!(
        branch["fix"],
        "git remote set-head origin --auto, or create main"
    );
}

#[test]
fn offline_skips_the_login_checks() {
    let env = setup("99.0.0");
    let output = env
        .bin(&env.repo)
        .env("AGT_MISE_BIN", env.path("mise"))
        .args(["--offline", "doctor", "--json"])
        .output()
        .expect("agt runs");
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON report");
    assert_eq!(row(&report, "auth")["detail"], "skipped: offline");
    assert!(
        !env.forge_calls()
            .iter()
            .any(|call| call.contains("auth status")),
        "{:?}",
        env.forge_calls()
    );
}

/// Like [`setup`], with an origin on codeberg.org and a tea that prints its version.
fn forgejo_setup() -> Env {
    let env = setup("99.0.0");
    env.git(&[
        "remote",
        "set-url",
        "origin",
        "https://codeberg.org/o/r.git",
    ]);
    env.respond(&["--version"], "tea version 0.13.0");
    env
}

/// tea 0.11 has no `tea api`; 0.12 has it but no `-d`, which every request body goes through.
#[test]
fn a_tea_without_api_data_warns_with_the_minimum_version() {
    for old in ["0.11.1", "0.12.0"] {
        let env = forgejo_setup();
        forgejo::logins(&env);
        env.respond(&["--version"], &format!("tea version {old}"));
        let (_, report) = doctor(&env);
        let tea = row(&report, "tea");
        assert_eq!(tea["status"], "warn", "{report}");
        assert!(
            tea["detail"]
                .as_str()
                .unwrap()
                .contains(&format!("{old}, older than 0.13")),
            "{tea}"
        );
        assert!(tea["fix"].as_str().unwrap().contains("0.13"), "{tea}");
    }
}

#[test]
fn a_forgejo_origin_checks_the_tea_tool_and_its_login() {
    let env = forgejo_setup();
    forgejo::logins(&env);
    let (_, report) = doctor(&env);
    assert_eq!(row(&report, "tea")["status"], "ok", "{report}");
    assert_eq!(row(&report, "tea")["detail"], "0.13.0");
    let auth = row(&report, "auth codeberg.org");
    assert_eq!(auth["status"], "ok", "{report}");
    assert_eq!(auth["detail"], "tea as me");
    assert_eq!(row(&report, "origin")["detail"], "codeberg.org/o/r");
}

#[test]
fn a_forgejo_origin_without_a_tea_login_fails_with_the_login_command() {
    let env = forgejo_setup();
    let (code, report) = doctor(&env);
    assert_eq!(code, Some(1), "{report}");
    let auth = row(&report, "auth codeberg.org");
    assert_eq!(auth["status"], "fail");
    assert_eq!(auth["detail"], "tea: not logged in");
    assert_eq!(auth["fix"], "tea login add --url https://codeberg.org");
}

#[test]
fn a_missing_tea_warns_for_the_tool_and_fails_the_forgejo_origin_login() {
    let env = forgejo_setup();
    let output = env
        .bin(&env.repo)
        .env("AGT_MISE_BIN", env.path("mise"))
        .env("AGT_TEA_BIN", "/nonexistent/agt-test-tea")
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let tool = row(&report, "tea");
    assert_eq!(tool["status"], "warn", "{report}");
    assert!(
        tool["fix"]
            .as_str()
            .unwrap()
            .contains("https://gitea.com/gitea/tea")
    );
    assert_eq!(
        row(&report, "auth codeberg.org")["detail"],
        "tea: not installed"
    );
}

#[test]
fn a_self_hosted_origin_that_only_a_tea_login_names_is_checked_with_tea() {
    let env = forgejo_setup();
    env.git(&[
        "remote",
        "set-url",
        "origin",
        "https://git.example.invalid/o/r.git",
    ]);
    forgejo::logins_of(&env, &[("selfhost", "https://git.example.invalid")]);
    let (_, report) = doctor(&env);
    let auth = row(&report, "auth git.example.invalid");
    assert_eq!(auth["status"], "ok", "{report}");
    assert_eq!(auth["detail"], "tea as me");
}

#[test]
fn a_github_origin_reports_a_tea_that_is_not_logged_in_as_a_warning_only() {
    let env = setup("99.0.0");
    env.respond(&AUTH, "Logged in to github.com account octo (keyring)");
    let (_, report) = doctor(&env);
    let auth = row(&report, "auth tea");
    assert_eq!(auth["status"], "warn", "{report}");
    assert_eq!(auth["fix"], "tea login add");
    forgejo::logins(&env);
    let (_, report) = doctor(&env);
    assert_eq!(row(&report, "auth tea")["detail"], "logged in as me");
}

#[test]
fn offline_does_not_ask_tea_for_its_logins() {
    let env = forgejo_setup();
    let output = env
        .bin(&env.repo)
        .env("AGT_MISE_BIN", env.path("mise"))
        .args(["--offline", "doctor", "--json"])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(row(&report, "auth")["detail"], "skipped: offline");
    assert!(
        !env.forge_calls()
            .iter()
            .any(|call| call.contains("logins list")),
        "{:?}",
        env.forge_calls()
    );
}

#[test]
fn a_signal_to_doctor_kills_every_probe_still_waiting() {
    let env = setup("0.0.1");
    // Every gh call hangs, so the version and login probes wait at once.
    let tool = env.path("slow-gh.sh");
    let pids = env.path("slow-gh.pids");
    executable(
        &tool,
        format!(
            "#!/bin/sh\nsleep 60 &\necho $! >> '{}'\nwait\n",
            pids.display()
        ),
    );
    let recorded = || -> Vec<i32> {
        std::fs::read_to_string(&pids)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.parse().ok())
            .collect()
    };
    let mut agt = env
        .bin(&env.repo)
        .env("AGT_MISE_BIN", env.path("mise"))
        .env("AGT_GH_BIN", &tool)
        .arg("doctor")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let children = wait_until("fewer than two gh probes hang", || {
        Some(recorded()).filter(|pids| pids.len() == 2)
    });
    // SAFETY: plain kill(2) of the agt process this test started.
    unsafe { libc::kill(i32::try_from(agt.id()).unwrap(), libc::SIGINT) };
    let status = agt.wait().unwrap();
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(libc::SIGINT)
    );
    for child in children {
        // SAFETY: signal 0 only asks whether the process exists.
        wait_until("a gh child outlived agt", || {
            (unsafe { libc::kill(child, 0) } != 0).then_some(())
        });
    }
}

/// `agt doctor --json` with `args`, `SHELL` set to `shell`, in the isolated environment.
fn fix(env: &Env, shell: &str, args: &[&str]) -> (Option<i32>, Value) {
    let output = env
        .bin(&env.repo)
        .env("AGT_MISE_BIN", env.path("mise"))
        .env("SHELL", shell)
        .arg("doctor")
        .args(args)
        .arg("--json")
        .output()
        .expect("agt runs");
    let report = serde_json::from_slice(&output.stdout).expect("JSON report");
    (output.status.code(), report)
}

#[test]
fn fix_plans_without_yes_and_changes_nothing() {
    let env = setup("0.0.1");
    let global = env.path("gitignore");
    std::fs::write(&global, ".worktrees/\n").unwrap();
    env.git(&[
        "config",
        "--global",
        "core.excludesFile",
        &global.to_string_lossy(),
    ]);
    let fish = env.path("config/fish/completions/agt.fish");
    for flags in [&["--fix"][..], &["--fix", "--dry-run"]] {
        let (_, report) = fix(&env, "/usr/bin/fish", flags);
        assert_eq!(report["plan"], true, "{report}");
        assert!(report["next"].as_str().unwrap().contains("--yes"));
        let planned: Vec<&str> = report["fixes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|fix| fix["check"].as_str().unwrap())
            .collect();
        assert_eq!(planned, ["git ignore", "shell completion"], "{report}");
        assert!(report["fixes"][0].get("done").is_none());
    }
    assert_eq!(std::fs::read_to_string(&global).unwrap(), ".worktrees/\n");
    assert!(!fish.exists());
}

#[test]
fn fix_yes_adds_the_ignore_lines_and_writes_the_fish_script_once() {
    let env = setup("0.0.1");
    let global = env.path("gitignore");
    std::fs::write(&global, ".worktrees/").unwrap();
    env.git(&[
        "config",
        "--global",
        "core.excludesFile",
        &global.to_string_lossy(),
    ]);
    let fish = env.path("config/fish/completions/agt.fish");

    let (_, report) = fix(&env, "/usr/bin/fish", &["--fix", "--yes"]);
    assert!(report.get("plan").is_none(), "{report}");
    assert_eq!(report["fixes"][0]["done"], true, "{report}");
    assert_eq!(report["fixes"][1]["done"], true, "{report}");
    let ignore = std::fs::read_to_string(&global).unwrap();
    assert_eq!(ignore, ".worktrees/\n/.agt/\n/.cache/agents/scratch/\n");
    assert!(
        std::fs::read_to_string(&fish)
            .unwrap()
            .contains("__agt_live_at")
    );
    // The rows are read again after the fixes.
    assert_eq!(row(&report, "git ignore")["status"], "ok", "{report}");
    assert_eq!(row(&report, "shell completion")["status"], "ok", "{report}");

    let (_, again) = fix(&env, "/usr/bin/fish", &["--fix", "--yes"]);
    assert_eq!(again["fixes"].as_array().unwrap().len(), 0, "{again}");
    assert_eq!(std::fs::read_to_string(&global).unwrap(), ignore);
}

#[test]
fn a_fix_plan_exits_0_even_while_a_check_fails() {
    // Without a login the auth row fails, which alone exits 1.
    let env = setup("0.0.1");
    let (code, report) = fix(&env, "/usr/bin/fish", &["--fix"]);
    assert_eq!(
        row(&report, "auth github.com")["status"],
        "fail",
        "{report}"
    );
    assert_eq!(report["plan"], true, "{report}");
    assert_eq!(code, Some(0));
}

#[test]
fn a_fix_that_cannot_write_exits_6() {
    let env = setup("0.0.1");
    // A file where the fish directory should be makes the completion script unwritable.
    std::fs::create_dir_all(env.path("config")).unwrap();
    std::fs::write(env.path("config/fish"), "").unwrap();
    let (code, report) = fix(&env, "/usr/bin/fish", &["--fix", "--yes"]);
    let done: Vec<&Value> = report["fixes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|fix| &fix["done"])
        .collect();
    assert!(done.contains(&&Value::Bool(false)), "{report}");
    assert_eq!(code, Some(6), "{report}");
}

#[test]
fn a_completion_script_the_user_wrote_is_not_replaced_and_zsh_gets_a_hint_only() {
    let env = setup("0.0.1");
    let fish = env.path("config/fish/completions/agt.fish");
    std::fs::create_dir_all(fish.parent().unwrap()).unwrap();
    std::fs::write(&fish, "# mine\n").unwrap();
    let (_, report) = fix(&env, "/usr/bin/fish", &["--fix", "--yes"]);
    assert_eq!(row(&report, "shell completion")["status"], "ok", "{report}");
    assert_eq!(std::fs::read_to_string(&fish).unwrap(), "# mine\n");

    let (_, zsh) = fix(&env, "/bin/zsh", &["--fix"]);
    let completion = row(&zsh, "shell completion");
    assert_eq!(completion["status"], "warn", "{zsh}");
    assert!(
        completion["fix"]
            .as_str()
            .unwrap()
            .contains("source <(agt completions zsh)")
    );
    assert!(
        zsh["fixes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["check"] != "shell completion")
    );
    std::fs::write(env.path("home/.zshrc"), "source <(agt completions zsh)\n").unwrap();
    let (_, loaded) = fix(&env, "/bin/zsh", &[]);
    assert_eq!(row(&loaded, "shell completion")["status"], "ok", "{loaded}");
}

#[test]
fn old_config_keys_get_one_row_that_lists_them_all() {
    let env = setup("0.0.1");
    env.write_config("[forge]\npost = true\n[sync]\nauto_pull = true\n");
    let (_, report) = doctor(&env);
    let old = row(&report, "old keys in global config");
    assert_eq!(old["status"], "warn", "{report}");
    assert_eq!(old["detail"], "[forge] post, [sync] auto_pull");
    assert!(
        old["fix"]
            .as_str()
            .unwrap()
            .contains("[sync] pull = \"auto\"")
    );
}

#[test]
fn fix_needs_yes_only_with_fix() {
    let env = setup("0.0.1");
    let output = env
        .bin(&env.repo)
        .args(["doctor", "--yes"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}
