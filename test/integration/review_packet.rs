//! `agt review packet`: the diffs, function context and rules it writes.

use std::fs;
use std::os::unix::fs::symlink;

use serde_json::{Value, json};

use crate::support::Env;

/// Runs `agt review packet` and returns its JSON and the packet's text.
fn packet(env: &Env, args: &[&str]) -> (Value, String) {
    let out = env.path("packet.md");
    let mut all = vec!["packet", "--output", out.to_str().unwrap()];
    all.extend_from_slice(args);
    let result = env.run(&all);
    let text = fs::read_to_string(&out).unwrap();
    assert_eq!(result["bytes"], text.len());
    (result, text)
}

/// The text of the index entry ending in `name`, and the lines it points at.
fn section<'a>(text: &'a str, name: &str) -> (&'a str, String) {
    let entry = text
        .lines()
        .take_while(|line| *line != "## Rules")
        .find(|line| line.ends_with(&format!(": {name}")) || line.ends_with(&format!(" -> {name}")))
        .unwrap_or_else(|| panic!("no index entry for {name} in\n{text}"));
    let range = entry
        .split("lines ")
        .nth(1)
        .map(|rest| rest.split([':', ' ']).next().unwrap());
    let Some((first, last)) = range.and_then(|range| range.split_once('-')) else {
        return (entry, String::new());
    };
    let (first, last): (usize, usize) = (first.parse().unwrap(), last.parse().unwrap());
    let lines: Vec<&str> = text.lines().collect();
    let part = lines[first - 1..last].join("\n");
    assert!(part.starts_with(&format!("## Diff: {name}\n")), "{part}");
    assert!(part.ends_with("```"), "{part}");
    assert_eq!(lines[last], "", "{part}");
    (entry, part)
}

/// Methods long enough that three lines of context stop inside them.
fn methods(open: &str, method: &str, names: &[&str]) -> String {
    let mut source = format!("{open} {{\n");
    for name in names {
        source.push_str(&method.replace("NAME", name));
    }
    source + "}\n"
}

fn rust_source(names: &[&str]) -> String {
    methods(
        "impl Thing",
        "    fn NAME(&self) {\n        let NAME_start = 1;\n\n        let a = 2;\n        let b = 3;\n        let c = 4;\n        let d = 5;\n        let e = 6;\n        let f = 7;\n        let NAME_end = 8;\n    }\n\n",
        names,
    )
}

fn script_source(names: &[&str]) -> String {
    methods(
        "export class Thing",
        "  NAME(value: number): number {\n    const NAME_start = 1;\n\n    const a = 2;\n    const b = 3;\n    useEffect(() => {\n      const c = 4;\n    });\n    const d = 5;\n    const e = 6;\n    const f = 7;\n    const NAME_end = 8;\n  }\n\n",
        names,
    )
}

/// A base commit and a head commit that change the middle method of a Rust and a TypeScript
/// file below a nested rule file.
fn two_commits() -> Env {
    let env = Env::new();
    let names = ["first", "second", "third"];
    env.write("AGENTS.md", "Root rule.\n");
    env.write("src/CLAUDE.md", "Nested rule.\n");
    env.write("other/AGENTS.md", "Unrelated rule.\n");
    env.write("src/thing.rs", &rust_source(&names));
    env.write("src/thing.ts", &script_source(&names));
    env.commit_all("base");
    for path in ["src/thing.rs", "src/thing.ts"] {
        let old = fs::read_to_string(env.repo.join(path)).unwrap();
        let marker = old.find("second_start").unwrap();
        let at = marker + old[marker..].find("d = 5").unwrap();
        env.write(path, &format!("{}d = 50{}", &old[..at], &old[at + 5..]));
    }
    env.commit_all("feat: change second");
    env
}

#[test]
fn a_range_has_the_whole_changed_method_and_the_rules_above_the_changed_paths() {
    let env = two_commits();
    let (result, text) = packet(&env, &["HEAD~1..HEAD"]);
    let head = env.git(&["rev-parse", "HEAD"]);
    let base = env.git(&["rev-parse", "HEAD~1"]);
    assert_eq!(result["range"], json!({"base": base, "head": head}));
    assert_eq!(result["files"], 2);
    assert_eq!(result["reduced"], json!([]));
    assert_eq!(result["rules"], json!(["AGENTS.md", "src/CLAUDE.md"]));
    assert!(text.contains("feat: change second"));
    assert!(text.contains("does not limit what a reviewer may read"));
    assert!(text.contains("Nested rule.") && !text.contains("Unrelated rule."));
    for name in ["src/thing.rs", "src/thing.ts"] {
        let (entry, part) = section(&text, name);
        assert!(entry.starts_with("- M +1 -1, "), "{entry}");
        assert!(
            part.contains("second_start") && part.contains("second_end"),
            "{part}"
        );
        assert!(
            !part.contains("first_start") && !part.contains("third_end"),
            "{part}"
        );
    }
}

#[test]
fn user_git_config_does_not_change_the_packet() {
    let env = two_commits();
    let (_, plain) = packet(&env, &["HEAD~1..HEAD"]);
    let attributes = env.path("attributes");
    fs::write(&attributes, "* diff=noisy\n").unwrap();
    let mut config = fs::read_to_string(env.path("gitconfig")).unwrap();
    config.push_str(&format!(
        "[core]\n\tattributesFile = {}\n\tabbrev = 20\n[color]\n\tui = always\n[diff]\n\tnoprefix = true\n\tmnemonicPrefix = true\n\tcontext = 0\n\texternal = false\n[diff \"noisy\"]\n\ttextconv = false\n[diff \"rust\"]\n\txfuncname = ^nothing$\n",
        attributes.display()
    ));
    fs::write(env.path("gitconfig"), config).unwrap();
    let configured = packet(&env, &["HEAD~1..HEAD"]).1;
    for (plain, configured) in plain.lines().zip(configured.lines()) {
        assert_eq!(plain, configured);
    }
    assert_eq!(configured, plain);
}

#[test]
fn the_repository_attributes_win_over_the_packet_patterns() {
    let env = two_commits();
    env.write(
        ".git/info/attributes",
        "*.rs -diff\n*.ts linguist-generated\n",
    );
    let (result, text) = packet(&env, &["HEAD~1..HEAD"]);
    assert_eq!(
        result["reduced"],
        json!([
            {"path": "src/thing.rs", "reason": "binary file, or marked -diff"},
            {"path": "src/thing.ts", "reason": "generated: linguist-generated attribute"},
        ])
    );
    assert!(!text.contains("second_start"), "{text}");
}

#[test]
fn the_work_tree_diff_has_untracked_files_renames_and_the_work_tree_rules() {
    let env = Env::new();
    env.write("AGENTS.md", "Old rule.\n");
    env.write("docs/shared.md", "Imported rule.\n@../AGENTS.md\n");
    env.write("code.md", "Code span text.\n");
    env.write("kept/old.txt", "one\ntwo\nthree\nfour\n");
    env.write("kept/type.txt", "plain\n");
    env.commit_all("base");
    env.write(
        "AGENTS.md",
        "New rule.\n@docs/shared.md and @~/private.md, not `@code.md`\n",
    );
    symlink("AGENTS.md", env.repo.join("CLAUDE.md")).unwrap();
    env.git(&["mv", "kept/old.txt", "kept/new.txt"]);
    fs::remove_file(env.repo.join("kept/type.txt")).unwrap();
    symlink("new.txt", env.repo.join("kept/type.txt")).unwrap();
    env.write("fresh/a b \"c\".md", "untracked\n```\nstill inside\n");
    env.write(".gitignore", "secret\nfresh/CLAUDE.md\nkept/AGENTS.md\n");
    symlink("../secret", env.repo.join("kept/AGENTS.md")).unwrap();
    env.write("secret", "ignored text\n");
    env.write("fresh/CLAUDE.md", "Ignored local rule.\n");
    let status = env.git(&["status", "--porcelain"]);
    let objects = env.git(&["count-objects"]);

    let out = env.repo.join("packet.md");
    env.run(&["packet", "--output", out.to_str().unwrap()]);
    let first = fs::read_to_string(&out).unwrap();
    let result = env.run(&["packet", "--output", out.to_str().unwrap()]);
    let text = fs::read_to_string(&out).unwrap();
    fs::remove_file(&out).unwrap();

    // Nothing but the output file changes, and it is not part of the next packet.
    assert_eq!(env.git(&["status", "--porcelain"]), status);
    assert_eq!(env.git(&["count-objects"]), objects);
    assert!(text.contains("Not listed: the untracked output file, packet.md."));
    assert_eq!(
        first.matches("## Diff: ").count(),
        text.matches("## Diff: ").count()
    );

    assert_eq!(result["range"]["head"], Value::Null);
    assert_eq!(
        result["rules"],
        json!(["AGENTS.md", "docs/shared.md", "fresh/CLAUDE.md"])
    );
    assert!(text.contains("### AGENTS.md (also CLAUDE.md)\n"), "{text}");
    assert!(text.contains("Imported rule.") && text.contains("Ignored local rule."));
    assert!(text.contains("~/private.md: not read, it points outside the repository"));
    assert!(
        !text.contains("ignored text") && !text.contains("Code span text."),
        "{text}"
    );
    assert!(text.contains("kept/AGENTS.md: not read, it points to a file that git ignores"));
    let (entry, _) = section(&text, "kept/new.txt");
    assert!(entry.starts_with("- R +0 -0, ") && entry.ends_with("kept/old.txt -> kept/new.txt"));
    assert!(section(&text, "kept/type.txt").0.starts_with("- T "));
    let (_, part) = section(&text, "\"fresh/a b \\\"c\\\".md\"");
    assert!(
        part.contains("\n````diff\n") && part.ends_with("+still inside\n````"),
        "{part}"
    );
}

#[test]
fn rules_of_a_range_come_from_its_end_commit_and_never_from_outside() {
    let env = Env::new();
    fs::write(env.path("outside.md"), "Outside text.\n").unwrap();
    env.write("AGENTS.md", "Rule at the end commit.\n");
    fs::create_dir_all(env.repo.join("sub")).unwrap();
    symlink(env.path("outside.md"), env.repo.join("sub/AGENTS.md")).unwrap();
    symlink("../../outside.md", env.repo.join("sub/CLAUDE.md")).unwrap();
    env.write("sub/file", "a\n");
    // A link loop, and a chain of imports one longer than is followed.
    env.write("sub/.claude/CLAUDE.md", "@../d1.md\n");
    for depth in 1..=6 {
        let next = format!("Depth {depth}.\n@d{}.md\n", depth + 1);
        env.write(&format!("sub/d{depth}.md"), &next);
    }
    fs::create_dir_all(env.repo.join("sub/deep")).unwrap();
    symlink("CLAUDE.md", env.repo.join("sub/deep/AGENTS.md")).unwrap();
    symlink("AGENTS.md", env.repo.join("sub/deep/CLAUDE.md")).unwrap();
    env.write("sub/deep/file", "a\n");
    let base = env.commit_all("base");
    env.write("sub/file", "b\n");
    env.write("sub/deep/file", "b\n");
    let head = env.commit_all("change");
    env.write("AGENTS.md", "Rule added later.\n");
    env.commit_all("later");

    let (result, text) = packet(&env, &[&format!("{base}..{head}")]);
    let read = [
        "AGENTS.md",
        "sub/.claude/CLAUDE.md",
        "sub/d1.md",
        "sub/d2.md",
        "sub/d3.md",
        "sub/d4.md",
        "sub/d5.md",
    ];
    assert_eq!(result["rules"], json!(read));
    assert!(
        text.contains("sub/d6.md: not read, the imports are too deep"),
        "{text}"
    );
    assert!(text.contains("sub/deep/AGENTS.md: not read, its symlink target is not a file"));
    assert!(text.contains("Rule at the end commit."));
    assert!(!text.contains("Rule added later.") && !text.contains("Outside text."));
    for name in ["sub/AGENTS.md", "sub/CLAUDE.md"] {
        let note = format!("- {name}: not read, it points outside the repository");
        assert!(text.contains(&note), "{text}");
    }

    // The same symlinks in the work tree.
    env.write("sub/file", "c\n");
    let (result, text) = packet(&env, &[]);
    assert_eq!(result["rules"][0], "AGENTS.md");
    assert!(!text.contains("Outside text."), "{text}");
}

#[test]
fn a_symmetric_range_starts_at_the_merge_base() {
    let env = Env::new();
    env.write("a", "a\n");
    let base = env.commit_all("base");
    env.git(&["checkout", "-qb", "side"]);
    env.write("side", "s\n");
    env.commit_all("on side");
    env.git(&["checkout", "-q", "main"]);
    env.write("main", "m\n");
    env.commit_all("on main");

    let (result, text) = packet(&env, &["main...side"]);
    assert_eq!(result["range"]["base"], base.as_str());
    assert_eq!(result["files"], 1);
    assert!(text.contains("on side") && !text.contains("on main"));
    // Two dots compare the ends themselves; a side left out is HEAD.
    assert_eq!(packet(&env, &["side.."]).0["files"], 2);
}

#[test]
fn an_oversized_packet_shortens_then_drops_the_largest_files_and_marks_each() {
    let env = Env::new();
    let body = |changed: &str, count: usize| {
        let lines: String = (0..count)
            .map(|i| format!("    let v{i} = {i};\n"))
            .collect();
        format!("fn long() {{\n{lines}    {changed}\n{lines}}}\n")
    };
    env.write("big.rs", &body("old();", 200));
    env.write("small.rs", &body("old();", 20));
    env.commit_all("base");
    env.write("big.rs", &body("new();", 200));
    env.write("small.rs", &body("new();", 20));
    let (_, whole) = packet(&env, &[]);

    let limit = whole.len() - 100;
    let (result, text) = packet(&env, &["--max-bytes", &limit.to_string()]);
    assert!(text.len() <= limit);
    let shortened = "3 lines of context, not the whole function: over --max-bytes";
    assert_eq!(
        result["reduced"],
        json!([{"path": "big.rs", "reason": shortened}])
    );
    let (entry, part) = section(&text, "big.rs");
    assert!(
        entry.contains(shortened) && part.contains(shortened),
        "{part}"
    );
    assert!(
        part.contains("+    new();") && !part.contains("let v100 "),
        "{part}"
    );
    assert!(section(&text, "small.rs").1.contains("let v10 "));

    let (result, text) = packet(&env, &["--max-bytes", "900"]);
    assert!(text.len() <= 900, "{text}");
    let left_out = "diff left out: over --max-bytes";
    assert_eq!(
        result["reduced"][0],
        json!({"path": "big.rs", "reason": left_out})
    );
    let (entry, part) = section(&text, "big.rs");
    assert!(
        entry.contains("no section") && entry.contains(left_out),
        "{entry}"
    );
    assert_eq!(part, "");

    let (result, text) = packet(&env, &["--max-bytes", "0"]);
    assert_eq!(result["reduced"].as_array().unwrap().len(), 2);
    assert!(
        text.contains("Over --max-bytes with every diff left out"),
        "{text}"
    );
}

#[test]
fn binary_lock_and_minified_files_get_an_index_entry_with_the_reason() {
    let env = Env::new();
    env.write("base", "x\n");
    env.commit_all("base");
    env.write("image.bin", "a\0b\n");
    env.write("sub/Cargo.lock", "locked-text\n");
    env.write("app.min.js", "minified-text\n");
    fs::write(env.repo.join("latin1.txt"), b"caf\xe9\n").unwrap();
    let (result, text) = packet(&env, &[]);
    assert_eq!(
        result["reduced"],
        json!([
            {"path": "app.min.js", "reason": "generated: minified"},
            {"path": "image.bin", "reason": "binary file, or marked -diff"},
            {"path": "sub/Cargo.lock", "reason": "lock file"},
        ])
    );
    let latin = section(&text, "latin1.txt").1;
    assert!(latin.contains("not UTF-8 show as U+FFFD"), "{latin}");
    assert!(latin.contains("+caf\u{fffd}"), "{latin}");
    assert!(!text.contains("locked-text") && !text.contains("minified-text"));
    assert!(
        section(&text, "image.bin")
            .0
            .contains("A binary, no section")
    );
}

#[test]
fn a_path_that_is_not_utf8_is_escaped() {
    let env = Env::new();
    env.write("a", "a\n");
    env.commit_all("base");
    let blob = env.git(&["rev-parse", "HEAD:a"]);
    // macOS file systems refuse such a name, so it goes into the tree alone.
    let entry = [
        format!("100644 {blob}\tbad").into_bytes(),
        vec![0xff, b'\n'],
    ]
    .concat();
    let index = env
        .command("git", &env.repo)
        .args(["update-index", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            std::io::Write::write_all(&mut child.stdin.take().unwrap(), &entry)?;
            child.wait()
        })
        .unwrap();
    assert!(index.success());
    env.git(&["commit", "-qm", "odd name"]);
    let (_, text) = packet(&env, &["HEAD~1..HEAD"]);
    assert!(section(&text, "\"bad\\xff\"").1.contains("+a"));
}

#[test]
fn a_repository_without_commits_shows_every_file() {
    let env = Env::new();
    env.write("new", "n\n");
    let (result, text) = packet(&env, &[]);
    assert_eq!(result["range"], json!({"base": null, "head": null}));
    assert!(section(&text, "new").1.contains("+n"));
}

#[test]
fn a_bad_range_is_refused_and_writes_nothing() {
    let env = two_commits();
    let out = env.path("packet.md");
    let out = out.to_str().unwrap();
    for (args, message) in [
        (vec!["HEAD"], "is not a range"),
        (vec!["nope..HEAD"], "`nope` in `nope..HEAD` names no commit"),
        (
            vec!["--range", "HEAD~1..HEAD"],
            "takes its range as an argument",
        ),
    ] {
        let mut all = vec!["packet", "--output", out];
        all.extend(args);
        let output = env.exec(&all, None, &[]);
        assert_eq!(output.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(message), "{stderr}");
    }
    assert!(!env.path("packet.md").exists());
}

/// A function of `2 * count + 1` lines with one changed line in the middle.
fn long_function(changed: &str, count: usize) -> String {
    let lines: String = (0..count)
        .map(|i| format!("    let v{i} = {i};\n"))
        .collect();
    format!("fn long() {{\n{lines}    {changed}\n{lines}}}\n")
}

#[test]
fn a_diff_gets_its_function_back_when_leaving_out_a_larger_one_made_room() {
    let env = Env::new();
    env.write("long.rs", &long_function("old();", 200));
    env.commit_all("base");
    env.write("long.rs", &long_function("new();", 200));
    env.write("new.rs", &long_function("added();", 600));
    let (_, whole) = packet(&env, &[]);

    let limit = whole.len() - 12_000;
    let (result, text) = packet(&env, &["--max-bytes", &limit.to_string()]);
    assert!(text.len() <= limit);
    assert_eq!(
        result["reduced"],
        json!([{"path": "new.rs", "reason": "diff left out: over --max-bytes"}])
    );
    assert!(section(&text, "long.rs").1.contains("let v100 "));
}

#[test]
fn a_diff_that_three_lines_of_context_would_not_shrink_stays_whole() {
    let env = Env::new();
    // Three lines of context lose only a line or two of this function, less than the mark costs.
    let flat = |value: &str| {
        let lines: String = (0..600)
            .map(|i| format!("    let w{i} = {value};\n"))
            .collect();
        format!("fn flat() {{\n    a();\n    b();\n    c();\n    d();\n{lines}}}\n")
    };
    env.write("flat.rs", &flat("1"));
    env.write("long.rs", &long_function("old();", 200));
    env.commit_all("base");
    env.write("flat.rs", &flat("2"));
    env.write("long.rs", &long_function("new();", 200));
    let (_, whole) = packet(&env, &[]);

    let shortened = json!([{"path": "long.rs", "reason": "3 lines of context, not the whole function: over --max-bytes"}]);
    let limit = whole.len() - 100;
    let (result, text) = packet(&env, &["--max-bytes", &limit.to_string()]);
    assert!(text.len() <= limit);
    assert_eq!(result["reduced"], shortened);

    // With little room to spare, counting the other diff as shortened would leave it out.
    let limit = (text.len() + 40).to_string();
    let (result, _) = packet(&env, &["--max-bytes", &limit]);
    assert_eq!(result["reduced"], shortened);
}

#[test]
fn an_import_never_reads_a_file_that_git_ignores() {
    let env = Env::new();
    env.write(".gitignore", ".env\nCLAUDE.md\nlocal.md\n");
    env.write("AGENTS.md", "@.env and @.git/config and @CLAUDE.md\n");
    env.commit_all("base");
    env.write(".env", "TOKEN=leaked\n");
    env.write("CLAUDE.md", "Local rule.\n@local.md\n");
    env.write("local.md", "private-notes\n");
    env.write("changed", "c\n");

    let (result, text) = packet(&env, &[]);
    assert_eq!(result["rules"], json!(["AGENTS.md", "CLAUDE.md"]));
    // An import of a rule file that is read by its own name gets no note.
    assert!(!text.contains("- CLAUDE.md: not read"), "{text}");
    for content in ["TOKEN=leaked", "[core]", "private-notes"] {
        assert!(!text.contains(content), "{text}");
    }
    for name in [".env", ".git/config", "local.md"] {
        let note = format!("- {name}: not read, git ignores it");
        assert!(text.contains(&note), "{text}");
    }
}

/// Replaces the directory `name` of the work tree with a symlink to `target`.
fn link_directory(env: &Env, name: &str, target: impl AsRef<std::path::Path>) {
    fs::remove_dir_all(env.repo.join(name)).unwrap();
    symlink(target, env.repo.join(name)).unwrap();
}

#[test]
fn an_ignored_rule_file_reached_two_ways_appears_once_under_its_own_path() {
    let env = Env::new();
    env.write(".gitignore", "other/CLAUDE.md\nlinked\n");
    env.write("linked/file", "a\n");
    env.write("other/file", "a\n");
    env.git(&["add", "-f", "linked/file"]);
    env.commit_all("base");
    env.write("other/CLAUDE.md", "Ignored rule.\n");
    env.write("other/file", "b\n");
    link_directory(&env, "linked", "other");

    let (result, text) = packet(&env, &[]);
    assert_eq!(result["rules"], json!(["other/CLAUDE.md"]));
    assert!(
        text.contains("### other/CLAUDE.md (also linked/CLAUDE.md)\n"),
        "{text}"
    );
}

#[test]
fn a_symlinked_directory_is_broken_only_when_it_leads_nowhere() {
    let env = Env::new();
    env.write(".gitignore", "other/CLAUDE.md\n");
    for path in ["tracked/file", "gone/file", "other/file", "file"] {
        env.write(path, "a\n");
    }
    env.commit_all("base");
    env.write("other/CLAUDE.md", "Ignored rule.\n");
    link_directory(&env, "tracked", "other");
    link_directory(&env, "gone", "nowhere");
    symlink("absent.md", env.repo.join("AGENTS.md")).unwrap();

    let (result, text) = packet(&env, &[]);
    assert_eq!(result["rules"], json!(["other/CLAUDE.md"]));
    let broken = |name: &str| text.contains(&format!("- {name}: not read, its symlink target"));
    assert!(broken("AGENTS.md") && broken("gone/AGENTS.md"), "{text}");
    assert!(!broken("tracked/AGENTS.md"), "{text}");
}

#[test]
fn an_ignored_directory_symlink_is_never_followed_outside() {
    let env = Env::new();
    let outside = env.path("elsewhere");
    fs::create_dir_all(&outside).unwrap();
    for name in ["CLAUDE.md", "notes.md"] {
        fs::write(outside.join(name), "Outside text.\n").unwrap();
    }
    env.write(".gitignore", "vendor\n");
    env.write("AGENTS.md", "@vendor/notes.md\n");
    env.write("vendor/file", "a\n");
    env.git(&["add", "-f", "vendor/file"]);
    env.commit_all("base");
    link_directory(&env, "vendor", &outside);

    let (_, text) = packet(&env, &[]);
    assert!(!text.contains("Outside text."), "{text}");
    for name in ["vendor/notes.md", "vendor/CLAUDE.md"] {
        let note = format!("- {name}: not read, it points outside the repository");
        assert!(text.contains(&note), "{text}");
    }
}

#[test]
fn an_import_of_a_missing_file_is_noted_when_it_looks_like_a_path() {
    let env = Env::new();
    env.write("docs/a.md", "@../gone.md @missing/file @alice\n");
    env.write("AGENTS.md", "@docs/a.md\n");
    env.commit_all("base");
    env.write("file", "a\n");
    env.commit_all("change");

    let (_, text) = packet(&env, &["HEAD~1..HEAD"]);
    for name in ["gone.md", "docs/missing/file"] {
        let note = format!("- {name}: not read, there is no such file");
        assert!(text.contains(&note), "{text}");
    }
    assert!(!text.contains("alice: not read"), "{text}");
}

#[test]
fn an_import_of_a_symlink_is_noted_only_when_it_looks_like_a_path() {
    let env = Env::new();
    env.write("folder/file", "a\n");
    symlink("folder", env.repo.join("linked")).unwrap();
    symlink("nowhere", env.repo.join("dangling")).unwrap();
    env.write(
        "AGENTS.md",
        "@linked @dangling @dangling/notes.md @absent.md\n",
    );
    env.commit_all("base");
    env.write("folder/file", "b\n");
    env.commit_all("change");

    let (_, text) = packet(&env, &["HEAD~1..HEAD"]);
    assert!(!text.contains("- linked: not read"), "{text}");
    assert!(!text.contains("- dangling: not read"), "{text}");
    for note in [
        "- dangling/notes.md: not read, its symlink target is not a file",
        "- absent.md: not read, there is no such file",
    ] {
        assert!(text.contains(note), "{text}");
    }
}

#[test]
fn a_symlink_to_an_ignored_directory_reads_its_rule_file_but_no_import() {
    let env = Env::new();
    env.write(".gitignore", "private\n");
    env.write("AGENTS.md", "@notes.md @linked @linked/CLAUDE.md\n");
    env.write("file", "a\n");
    env.commit_all("base");
    env.write("private/CLAUDE.md", "Ignored rule.\n");
    env.write("private/notes.md", "Private notes.\n");
    fs::create_dir_all(env.repo.join("private/empty")).unwrap();
    symlink("private/empty", env.repo.join("linked")).unwrap();
    symlink("private", env.repo.join(".claude")).unwrap();
    symlink("private/notes.md", env.repo.join("notes.md")).unwrap();

    let (result, text) = packet(&env, &[]);
    assert_eq!(result["rules"], json!(["AGENTS.md", "private/CLAUDE.md"]));
    assert!(text.contains("Ignored rule."), "{text}");
    assert!(!text.contains("Private notes."), "{text}");
    assert!(
        text.contains("- notes.md: not read, git ignores it"),
        "{text}"
    );
    assert!(!text.contains("- linked: not read"), "{text}");
    assert!(
        text.contains("- linked/CLAUDE.md: not read, there is no such file"),
        "{text}"
    );
}

#[test]
fn a_keyword_block_does_not_start_a_javascript_method() {
    let env = Env::new();
    let source = |value: u32| {
        format!(
            "export class Thing {{\n  run(value: number) {{\n    const run_start = 1;\n\n    if (value) {{\n      const a = 2;\n      const b = 3;\n      const c = 4;\n      const d = {value};\n      const e = 6;\n      const f = 7;\n      const g = 8;\n    }}\n    const run_end = 9;\n  }}\n}}\n"
        )
    };
    env.write("thing.ts", &source(5));
    env.commit_all("base");
    env.write("thing.ts", &source(50));
    let part = section(&packet(&env, &[]).1, "thing.ts").1;
    assert!(
        part.contains("run_start") && part.contains("run_end"),
        "{part}"
    );
}

#[test]
fn a_left_out_diff_comes_back_with_three_lines_when_a_later_step_made_room() {
    let env = Env::new();
    // The long path costs more in the headings and the index than in its patch.
    let long_name = format!("{}/b.rs", "d".repeat(200));
    let changed = |value: &str| format!("call(\"{}\");", value.repeat(360));
    env.write("a.rs", &long_function(&changed("o"), 200));
    env.write(&long_name, &long_function("old();", 1));
    env.commit_all("base");
    env.write("a.rs", &long_function(&changed("n"), 200));
    env.write(&long_name, &long_function("new();", 1));
    let (_, whole) = packet(&env, &[]);
    let limit = (whole.len() - 1).to_string();
    let shortened = packet(&env, &["--max-bytes", &limit]).1.len();

    // One byte less than leaving out `a.rs` allows, so the other file goes too and makes room.
    let limit = (shortened - 1).to_string();
    let without_a = packet(&env, &["--max-bytes", &limit]).1.len();
    let limit = without_a - 1;
    let (result, text) = packet(&env, &["--max-bytes", &limit.to_string()]);
    assert!(text.len() <= limit);
    let reason = "3 lines of context, not the whole function: over --max-bytes";
    assert_eq!(
        result["reduced"],
        json!([
            {"path": "a.rs", "reason": reason},
            {"path": long_name, "reason": "diff left out: over --max-bytes"},
        ])
    );
}
