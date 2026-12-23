//! `agt review packet`: one file with what every reviewer of a change needs first.

use std::cmp::Reverse;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use self::rules::Rules;
use crate::core::error::{Result, ctx, fail, usage};
use crate::core::local::write_atomic;
use crate::core::output::Output;
use crate::git::Repo;
use crate::git::diff::{Change, PlainDiff};
use crate::review::cli::{PacketArgs, Selection};

mod rules;

/// The most commit subjects the header lists.
const MAX_SUBJECTS: usize = 200;
const SHORTENED: &str = "3 lines of context, not the whole function: over --max-bytes";
const LEFT_OUT: &str = "diff left out: over --max-bytes";
const LOCK_FILES: [&str; 14] = [
    "Cargo.lock",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "composer.lock",
    "Gemfile.lock",
    "poetry.lock",
    "uv.lock",
    "go.sum",
    "Podfile.lock",
    "Package.resolved",
    "flake.lock",
];

/// The two ends of the change.
struct Span {
    /// The base commit; `None` in a repository with no commit.
    base: Option<String>,
    /// The end commit; `None` for the work tree.
    head: Option<String>,
    /// What to diff: commits, or for the work tree a snapshot of it.
    from: String,
    to: String,
}

/// The text around the diffs, which is never cut.
struct Frame {
    header: String,
    rules: String,
}

struct File {
    change: Change,
    name: String,
    /// The patch shown; `None` for an index entry alone.
    patch: Option<Vec<u8>>,
    /// Why the file has less than its whole diff with function context.
    reason: Option<&'static str>,
}

pub(super) fn packet(selection: &Selection, args: &PacketArgs) -> Result<Output> {
    if selection.target.is_some() || selection.range.is_some() || selection.default_branch.is_some()
    {
        return usage(
            "review packet takes its range as an argument: `agt review packet <a>..<b> --output <path>`; it has no --target, --range or --default-branch",
        );
    }
    // Objects written for the work tree snapshot go to a throwaway directory.
    let repo = Repo::discover()?.read_only()?;
    let span = span(&repo, args.revisions.as_deref())?;
    let output = std::path::absolute(&args.output)
        .map_err(ctx(format!("resolve {}", args.output.display())))?;
    let diff = PlainDiff::new(&repo)?;
    let changes = diff.changes(&span.from, &span.to)?;
    let generated = diff.generated(&changes)?;
    let patches = diff.patches(&span.from, &span.to, &changes, true)?;

    // An earlier packet at the output path is untracked, and must not be part of the next one.
    let own = match span.head {
        Some(_) => None,
        None => path_in_repository(&repo, &output)?,
    };
    let mut header = header(&repo, &span)?;
    let mut kept = Vec::new();
    let mut files = Vec::new();
    for (position, (change, patch)) in changes.into_iter().zip(patches).enumerate() {
        if change.status == 'A'
            && own
                .as_ref()
                .is_some_and(|own| own.as_os_str().as_bytes() == change.path)
        {
            let _ = writeln!(
                header,
                "Not listed: the untracked output file, {}.\n",
                display(&change.path)
            );
            continue;
        }
        let reason = no_body_reason(&change, generated.contains(&change.path));
        kept.push(position);
        files.push(File {
            name: display(&change.path),
            patch: reason.is_none().then_some(patch),
            reason,
            change,
        });
    }

    let changed = files.iter().flat_map(|file| {
        let old = file.change.old_path.as_deref();
        std::iter::once(file.change.path.as_slice()).chain(old)
    });
    let rules = Rules::collect(&repo, &span.to, span.head.is_none(), changed)?;
    let frame = Frame {
        header,
        rules: render_rules(&rules),
    };

    let mut text = render(&frame, &files);
    if text.len() > args.max_bytes {
        let changes = diff.changes(&span.from, &span.to)?;
        let mut short = diff.patches(&span.from, &span.to, &changes, false)?;
        let short: Vec<Vec<u8>> = kept
            .iter()
            .map(|position| std::mem::take(&mut short[*position]))
            .collect();
        text = fit(&frame, &mut files, short, args.max_bytes);
    }
    write_atomic(&output, text.as_bytes(), false, || Ok(()))?;

    let reduced: Vec<Value> = files
        .iter()
        .filter_map(|file| Some(json!({"path": file.name, "reason": file.reason?})))
        .collect();
    Ok(Output::Json(json!({
        "path": output.to_string_lossy(),
        "range": {"base": span.base, "head": span.head},
        "bytes": text.len(),
        "files": files.len(),
        "reduced": reduced,
        "rules": rules.files.iter().map(rules::RuleFile::name).collect::<Vec<_>>(),
    })))
}

fn span(repo: &Repo, range: Option<&str>) -> Result<Span> {
    let Some(range) = range else {
        let base = repo.commit_ids(&["HEAD"])?.remove("HEAD");
        let from = match &base {
            Some(commit) => commit.clone(),
            None => repo.empty_tree()?,
        };
        return Ok(Span {
            base,
            head: None,
            from,
            to: repo.worktree_tree()?,
        });
    };
    let symmetric = range.contains("...");
    let dots = if symmetric { "..." } else { ".." };
    let Some((from, to)) = range.split_once(dots) else {
        return usage(format!(
            "`{range}` is not a range; use <a>..<b> or <a>...<b>"
        ));
    };
    // As in git, a side left out is HEAD.
    let [from, to] = [from, to].map(|side| if side.is_empty() { "HEAD" } else { side });
    let commits = repo.commit_ids(&[from, to])?;
    let commit = |rev: &str| match commits.get(rev) {
        Some(commit) => Ok(commit.clone()),
        None => usage(format!("`{rev}` in `{range}` names no commit")),
    };
    let (mut base, head) = (commit(from)?, commit(to)?);
    if symmetric {
        let Some(common) = repo.merge_base(&base, &head)? else {
            return fail(format!("`{range}` has no merge base"));
        };
        base = common;
    }
    Ok(Span {
        from: base.clone(),
        to: head.clone(),
        base: Some(base),
        head: Some(head),
    })
}

fn header(repo: &Repo, span: &Span) -> Result<String> {
    let base = span.base.as_deref().unwrap_or("(no commit)");
    let head = span
        .head
        .as_deref()
        .unwrap_or("the work tree (with untracked, not ignored files)");
    let mut header = format!(
        "# Review packet\n\nRange: {base} to {head}\n\nThis packet is a starting point. It does not limit what a reviewer may read.\n\n"
    );
    if let (Some(base), Some(head)) = (&span.base, &span.head) {
        let subjects = repo.subjects(&format!("{base}..{head}"), MAX_SUBJECTS + 1)?;
        header.push_str("## Commits\n\n");
        for subject in subjects.iter().take(MAX_SUBJECTS) {
            let _ = writeln!(header, "- {}", subject.replace('\r', " "));
        }
        if subjects.len() > MAX_SUBJECTS {
            header.push_str("- (older commits are not listed)\n");
        }
        header.push('\n');
    }
    Ok(header)
}

fn path_in_repository(repo: &Repo, output: &Path) -> Result<Option<PathBuf>> {
    let (Some(parent), Some(name)) = (output.parent(), output.file_name()) else {
        return Ok(None);
    };
    let Ok(parent) = fs::canonicalize(parent) else {
        return Ok(None);
    };
    let root = fs::canonicalize(repo.root()).map_err(ctx("resolve the work tree root"))?;
    Ok(parent
        .join(name)
        .strip_prefix(root)
        .ok()
        .map(Path::to_path_buf))
}

fn no_body_reason(change: &Change, generated: bool) -> Option<&'static str> {
    let name = change.path.rsplit(|byte| *byte == b'/').next()?;
    if LOCK_FILES.iter().any(|lock| lock.as_bytes() == name) {
        Some("lock file")
    } else if change.lines.is_none() {
        Some("binary file, or marked -diff")
    } else if generated {
        Some("generated: linguist-generated attribute")
    } else if name.ends_with(b".min.js") || name.ends_with(b".min.css") {
        Some("generated: minified")
    } else {
        None
    }
}

/// A path as the packet shows it: quoted with escapes when it could break a line or is not
/// UTF-8.
fn display(path: &[u8]) -> String {
    let plain = |c: char| !c.is_control() && c != '"' && c != '\\';
    match std::str::from_utf8(path) {
        Ok(text) if text.chars().all(plain) => text.to_owned(),
        Ok(text) => format!("\"{}\"", text.escape_debug()),
        Err(_) => format!("\"{}\"", path.escape_ascii()),
    }
}

/// `text` as a code block, with a fence longer than any run of backticks in it.
fn code_block(language: &str, text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let end = if text.ends_with('\n') { "" } else { "\n" };
    format!("{fence}{language}\n{text}{end}{fence}\n")
}

/// Text of the repository, and the mark to add when it was not all UTF-8.
fn readable(bytes: &[u8]) -> (std::borrow::Cow<'_, str>, &'static str) {
    let text = String::from_utf8_lossy(bytes);
    let mark = match text {
        std::borrow::Cow::Borrowed(_) => "",
        std::borrow::Cow::Owned(_) => "Bytes that are not UTF-8 show as U+FFFD.\n\n",
    };
    (text, mark)
}

fn render_rules(rules: &Rules) -> String {
    let mut out = String::from("## Rules\n\n");
    if rules.files.is_empty() {
        out.push_str("No AGENTS.md or CLAUDE.md file was read for the changed paths.\n\n");
    }
    for file in &rules.files {
        let aliases = match file.aliases.as_slice() {
            [] => String::new(),
            aliases => format!(" (also {})", aliases.join(", ")),
        };
        let (text, mark) = readable(&file.text);
        let _ = write!(
            out,
            "### {}{aliases}\n\n{mark}{}\n",
            file.name(),
            code_block("markdown", &text)
        );
    }
    for note in &rules.notes {
        let _ = writeln!(out, "- {note}");
    }
    if !rules.notes.is_empty() {
        out.push('\n');
    }
    out
}

fn render_section(file: &File, patch: &[u8]) -> String {
    let (text, mark) = readable(patch);
    let note = match file.reason {
        Some(reason) => format!("Reduced, {reason}.\n\n"),
        None => String::new(),
    };
    format!(
        "## Diff: {}\n\n{note}{mark}{}",
        file.name,
        code_block("diff", &text)
    )
}

fn index_entry(file: &File, lines: Option<(usize, usize)>) -> String {
    let change = &file.change;
    let counts = match change.lines {
        Some((added, removed)) => format!("+{added} -{removed}"),
        None => "binary".to_owned(),
    };
    let place = match lines {
        Some((first, last)) => format!("lines {first}-{last}"),
        None => "no section".to_owned(),
    };
    let reason = match file.reason {
        Some(reason) => format!(" ({reason})"),
        None => String::new(),
    };
    let old = match &change.old_path {
        Some(old) => format!("{} -> ", display(old)),
        None => String::new(),
    };
    format!(
        "- {} {counts}, {place}{reason}: {old}{}\n",
        change.status, file.name
    )
}

fn line_count(text: &str) -> usize {
    text.bytes().filter(|byte| *byte == b'\n').count()
}

fn render(frame: &Frame, files: &[File]) -> String {
    let Frame { header, rules } = frame;
    let sections: Vec<Option<String>> = files
        .iter()
        .map(|file| Some(render_section(file, file.patch.as_deref()?)))
        .collect();
    // The index has one line per file, so where it ends is known before its numbers are.
    let index_lines = 3 + files.len().max(1);
    let mut next = line_count(header) + index_lines + line_count(rules) + 1;
    let mut index = String::from("## Index\n\n");
    for (file, section) in files.iter().zip(&sections) {
        let lines = section.as_deref().map(|section| {
            let first = next;
            let last = first + line_count(section) - 1;
            // A blank line follows each section.
            next = last + 2;
            (first, last)
        });
        index.push_str(&index_entry(file, lines));
    }
    if files.is_empty() {
        index.push_str("No changed files.\n");
    }
    index.push('\n');
    let mut out = [header.as_str(), &index, rules].concat();
    for section in sections.into_iter().flatten() {
        out.push_str(&section);
        out.push('\n');
    }
    out
}

/// Reduces the largest sections first, to three lines of context and then to the index entry,
/// until the packet is within `max_bytes` or nothing is left to reduce.
fn fit(frame: &Frame, files: &mut [File], mut short: Vec<Vec<u8>>, max_bytes: usize) -> String {
    let size = |patch: &Option<Vec<u8>>| patch.as_ref().map_or(0, Vec::len);
    let mut shorten: Vec<usize> = (0..files.len())
        .filter(|&at| short[at].len() < size(&files[at].patch))
        .collect();
    shorten.sort_by_key(|&at| Reverse(size(&files[at].patch)));
    let mut leave_out: Vec<usize> = (0..files.len())
        .filter(|&at| files[at].patch.is_some())
        .collect();
    leave_out.sort_by_key(|&at| Reverse(size(&files[at].patch).min(short[at].len())));
    let mut steps = shorten
        .into_iter()
        .map(|at| (at, true))
        .chain(leave_out.into_iter().map(|at| (at, false)));

    let mut text = render(frame, files);
    while text.len() > max_bytes {
        // Apply about enough steps for the excess, then measure the real packet again.
        let mut excess = text.len() - max_bytes;
        let mut applied = false;
        while excess > 0
            && let Some((at, shortening)) = steps.next()
        {
            let file = &mut files[at];
            let before = size(&file.patch);
            if shortening {
                file.patch = Some(std::mem::take(&mut short[at]));
                file.reason = Some(SHORTENED);
            } else {
                file.patch = None;
                file.reason = Some(LEFT_OUT);
            }
            excess = excess.saturating_sub(before - size(&file.patch));
            applied = true;
        }
        if !applied {
            let header = format!(
                "{}Over --max-bytes with every diff left out: the header, index and rules are never cut.\n\n",
                frame.header
            );
            let marked = Frame {
                header,
                rules: frame.rules.clone(),
            };
            return render(&marked, files);
        }
        text = render(frame, files);
    }
    text
}
