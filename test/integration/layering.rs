//! Module layering: foundations never import a domain module and domain modules never import each
//! other. The scan walks `proc_macro2` tokens, so it also sees paths inside macro bodies.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::str::FromStr;

use proc_macro2::{Delimiter, Group, Span, TokenStream, TokenTree};

/// Modules that must not import a domain module.
const FOUNDATIONS: [&str; 4] = ["core", "store", "git", "forge"];
/// Modules that must not import each other and that foundations must not import.
const DOMAINS: [&str; 14] = [
    "review", "issue", "ci", "task", "sessions", "worktree", "secrets", "pr", "branch", "doctor",
    "check", "wait", "schema", "config",
];
/// Modules outside both rules. `cleanup` imports every domain's `prune`. `cli` and `main` wire the
/// commands together.
const EXCEPTIONS: [&str; 3] = ["cleanup", "cli", "main"];

const ROOT_BRACE: &str = "brace-imports from the crate root hide the module";

/// `path` MUST be relative to `src/`. A source that does not tokenize is reported as a violation.
fn violations(path: &str, text: &str) -> Vec<String> {
    let tokens = match TokenStream::from_str(text) {
        Ok(tokens) => tokens,
        Err(error) => return vec![format!("src/{path}: cannot tokenize: {error}")],
    };
    let mut module: Vec<String> = path
        .trim_end_matches(".rs")
        .split('/')
        .map(str::to_owned)
        .collect();
    if module
        .last()
        .is_some_and(|name| ["mod", "lib", "main"].contains(&name.as_str()))
    {
        module.pop();
    }
    let mut scan = Scan {
        path,
        text,
        top: module.first().cloned().unwrap_or_default(),
        module,
        found: Vec::new(),
    };
    scan.tokens(tokens.into_iter().collect());
    scan.found
}

struct Scan<'a> {
    path: &'a str,
    text: &'a str,
    top: String,
    module: Vec<String>,
    found: Vec<String>,
}

impl Scan<'_> {
    fn record(&mut self, span: Span, reason: &str) {
        let line = span.start().line;
        let prefix = format!("src/{}:{line}: ", self.path);
        if !self.found.iter().any(|found| found.starts_with(&prefix)) {
            let source = self.text.lines().nth(line.saturating_sub(1)).unwrap_or("");
            self.found
                .push(format!("{prefix}{reason}: {}", source.trim()));
        }
    }

    /// The module path `names` (starting `crate`, `self` or `super`) names, from the crate root.
    fn resolve(&self, names: &[String]) -> Option<Vec<String>> {
        let mut resolved = self.module.clone();
        let mut parts = names.iter();
        match parts.next()?.as_str() {
            "crate" => resolved.clear(),
            "self" => {}
            "super" => {
                resolved.pop()?;
            }
            _ => return None,
        }
        for name in parts {
            if name == "super" {
                resolved.pop()?;
            } else if name != "self" {
                resolved.push(name.clone());
            }
        }
        Some(resolved)
    }

    fn check(&mut self, names: &[String], span: Span) {
        let Some(resolved) = self.resolve(names) else {
            return;
        };
        let Some(module) = resolved.first() else {
            return;
        };
        let from_foundation = FOUNDATIONS.contains(&self.top.as_str());
        let from_other_domain = DOMAINS.contains(&self.top.as_str()) && &self.top != module;
        if DOMAINS.contains(&module.as_str()) && (from_foundation || from_other_domain) {
            self.record(span, &format!("`{}` must not import `{module}`", self.top));
        }
    }

    /// Checks each `crate::`, `self::` or `super::` path and `use` tree in `tokens`. It also checks
    /// the nested groups: blocks, calls and macro bodies.
    fn tokens(&mut self, tokens: Vec<TokenTree>) {
        let mut at = 0;
        while at < tokens.len() {
            at += match &tokens[at] {
                TokenTree::Group(group) => {
                    self.tokens(group.stream().into_iter().collect());
                    1
                }
                TokenTree::Ident(word) if *word == "mod" => self.module_block(&tokens[at..]),
                TokenTree::Ident(word) if *word == "use" => self.use_statement(&tokens[at + 1..]),
                TokenTree::Ident(_) => self.path(&tokens[at..]),
                _ => 1,
            };
        }
    }

    /// `mod name { ... }`: scans the body one module deeper. Returns the tokens used.
    fn module_block(&mut self, tokens: &[TokenTree]) -> usize {
        let [_, TokenTree::Ident(name), TokenTree::Group(body), ..] = tokens else {
            return 1;
        };
        if body.delimiter() != Delimiter::Brace {
            return 1;
        }
        self.module.push(identifier(name));
        self.tokens(body.stream().into_iter().collect());
        self.module.pop();
        3
    }

    /// A `use` item, which ends at `;` or the end of the group. `tokens` start after `use`.
    fn use_statement(&mut self, tokens: &[TokenTree]) -> usize {
        // `use<'a>` in an `impl Trait + use<'a>` bound is not an import.
        if is_punct(tokens.first(), '<') {
            return 1;
        }
        let end = tokens
            .iter()
            .position(|token| is_punct(Some(token), ';'))
            .unwrap_or(tokens.len());
        self.use_tree(&tokens[..end], &mut Vec::new());
        end + 2
    }

    /// An absolute or relative path such as `crate::a::b`. Returns the tokens used.
    fn path(&mut self, tokens: &[TokenTree]) -> usize {
        let TokenTree::Ident(root) = &tokens[0] else {
            return 1;
        };
        let root_name = identifier(root);
        if !["crate", "self", "super"].contains(&root_name.as_str()) {
            return 1;
        }
        let mut names = vec![root_name];
        let mut used = 1;
        while is_path_separator(&tokens[used..]) {
            match tokens.get(used + 2) {
                Some(TokenTree::Ident(next)) => {
                    names.push(identifier(next));
                    used += 3;
                }
                Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Brace => {
                    if names == ["crate"] {
                        self.record(root.span(), ROOT_BRACE);
                    }
                    break;
                }
                _ => break,
            }
        }
        self.check(&names, root.span());
        used
    }

    /// One use tree: `a::b::c`, `a::b as c`, `a::*` or `a::{tree, tree}`. `names` is the prefix.
    fn use_tree(&mut self, tokens: &[TokenTree], names: &mut Vec<String>) {
        let depth = names.len();
        let mut at = 0;
        while at < tokens.len() {
            match &tokens[at] {
                TokenTree::Ident(name) if is_ident(tokens.get(at + 1), "as") => {
                    names.push(identifier(name));
                    self.check(names, name.span());
                    break;
                }
                TokenTree::Ident(name) if is_path_separator(&tokens[at + 1..]) => {
                    names.push(identifier(name));
                    at += 3;
                }
                TokenTree::Ident(name) => {
                    names.push(identifier(name));
                    self.check(names, name.span());
                    break;
                }
                TokenTree::Punct(star) if star.as_char() == '*' => {
                    self.check(names, star.span());
                    break;
                }
                TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => {
                    self.use_group(group, names);
                    break;
                }
                _ => at += 1,
            }
        }
        names.truncate(depth);
    }

    fn use_group(&mut self, group: &Group, names: &mut Vec<String>) {
        if names == &["crate"] {
            self.record(group.span(), ROOT_BRACE);
        }
        let items: Vec<TokenTree> = group.stream().into_iter().collect();
        for item in items.split(|token| is_punct(Some(token), ',')) {
            self.use_tree(item, names);
        }
    }
}

fn identifier(ident: &proc_macro2::Ident) -> String {
    ident.to_string().trim_start_matches("r#").to_owned()
}

fn is_ident(token: Option<&TokenTree>, word: &str) -> bool {
    matches!(token, Some(TokenTree::Ident(ident)) if ident == word)
}

fn is_punct(token: Option<&TokenTree>, character: char) -> bool {
    matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == character)
}

/// Whether `tokens` start with `::`.
fn is_path_separator(tokens: &[TokenTree]) -> bool {
    is_punct(tokens.first(), ':') && is_punct(tokens.get(1), ':')
}

/// The top-level modules of `src`: each `.rs` file and each directory.
fn top_level_modules(src: &Path) -> BTreeSet<String> {
    fs::read_dir(src)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir() || path.extension().is_some_and(|ext| ext == "rs"))
        .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn every_top_level_module_is_classified() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let classified: BTreeSet<String> = [FOUNDATIONS.as_slice(), &DOMAINS, &EXCEPTIONS]
        .concat()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let modules = top_level_modules(&src);
    let unclassified: Vec<_> = modules.difference(&classified).collect();
    assert!(
        unclassified.is_empty(),
        "classify these src modules in test/integration/layering.rs as a foundation, a domain or \
         an exception: {unclassified:?}"
    );
    let missing: Vec<_> = classified.difference(&modules).collect();
    assert!(
        missing.is_empty(),
        "these classified modules are not in src: {missing:?}"
    );
}

#[test]
fn modules_respect_the_import_direction() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    crate::support::sources(&root, &mut files);
    assert!(
        files.len() > 10,
        "found no sources under {}",
        root.display()
    );
    let found: Vec<String> = files
        .iter()
        .flat_map(|file| {
            let relative = file
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            violations(&relative, &fs::read_to_string(file).unwrap())
        })
        .collect();
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn the_boundary_scan_flags_bad_imports() {
    let bad = violations("forge/github.rs", "use crate::review::cli::Cli;\n");
    assert_eq!(bad.len(), 1, "{bad:?}");
    assert!(bad[0].contains("src/forge/github.rs:1"), "{bad:?}");
    assert_eq!(
        violations("review/commands.rs", "use crate::task::Thing;").len(),
        1
    );
    assert_eq!(
        violations("store/mod.rs", "use crate::{review, core};").len(),
        1
    );
    assert_eq!(
        violations("wait.rs", "use crate::review::Thing;").len(),
        1,
        "`wait` is a domain"
    );
    assert!(
        violations(
            "review/commands.rs",
            "use crate::forge::Fetched; // crate::issue"
        )
        .is_empty()
    );
    assert!(violations("cli.rs", "use crate::review;").is_empty());
}

#[test]
fn the_boundary_scan_resolves_rust_paths() {
    for (path, code) in [
        ("store/mod.rs", "use crate ::\n review::Cli;"),
        ("forge/mod.rs", "use super::review::Cli;"),
        ("core/x/y.rs", "use super::super::super::review::Cli;"),
        ("core/x/mod.rs", "use super::super::review::Cli;"),
        (
            "core/mod.rs",
            "mod nested { use super::super::review::Cli; }",
        ),
        ("core/mod.rs", "use super::{review::Cli};"),
    ] {
        let found = violations(path, code);
        assert_eq!(found.len(), 1, "{path}: {code}: {found:?}");
    }
    for code in [
        "use super::local::Thing;",
        "mod nested { use super::super::local::Thing; }",
        "const TEXT: &str = r#\"crate::review\"#; /* crate::review */",
    ] {
        assert!(violations("core/x.rs", code).is_empty(), "{code}");
    }
}

#[test]
fn the_boundary_scan_handles_rust_syntax_without_text_false_positives() {
    for (path, code) in [
        ("store/mod.rs", "use crate::{core::Thing};"),
        ("core/mod.rs", "use {super::review::Thing as Renamed};"),
        (
            "core/mod.rs",
            "mod a { mod b { use super::{super::{super::review::Thing}}; } }",
        ),
        ("forge/github.rs", "type Alias = crate::r#review::Thing;"),
        ("review/mod.rs", "fn f(_: &crate::issue::Thing) {}"),
        ("core/mod.rs", "fn f() { crate ::\nreview :: action(); }"),
        ("core/mod.rs", "type Alias = Vec<crate::issue::Thing>;"),
        ("store/mod.rs", "use crate::review::*;"),
    ] {
        let found = violations(path, code);
        assert_eq!(found.len(), 1, "{path}: {code}: {found:?}");
    }
    for (path, code) in [
        (
            "core/mod.rs",
            "/* crate::review */ const S: &str = \"crate::issue\";",
        ),
        (
            "core/mod.rs",
            "const S: &str = r###\"crate::{review};\"###;",
        ),
        (
            "review/x.rs",
            "use super::local::Thing; type Alias = self::nested::Thing;",
        ),
        (
            "review/mod.rs",
            "mod x { mod y { use super::super::local::Thing; } }",
        ),
        (
            "cleanup/mod.rs",
            "use crate::review::prune; use super::issue::prune;",
        ),
        ("core/x.rs", "use super::{local::Thing, other::Type};"),
    ] {
        assert!(violations(path, code).is_empty(), "{path}: {code}");
    }
    let parse_error = violations("core/mod.rs", "use crate::review::{");
    assert_eq!(parse_error.len(), 1);
    assert!(parse_error[0].contains("src/core/mod.rs:"));
}

#[test]
fn the_boundary_scan_checks_absolute_paths_in_macro_tokens() {
    for code in [
        r#"fn f() { println!("{}", crate::review::value()); }"#,
        "macro_rules! bad { () => { crate::review::value() }; }",
        "#[anything(crate::review)] fn f() {}",
        "macro_rules! bad { () => { $crate::r#review::value() }; }",
        "macro_rules! bad { () => { use crate::{core}; }; }",
        "fn f() { outer!({ inner!([crate :: review :: value()]); }); }",
    ] {
        let found = violations("core/mod.rs", code);
        assert_eq!(found.len(), 1, "{code}: {found:?}");
    }
    for code in [
        r#"fn f() { println!("crate::review"); }"#,
        r##"macro_rules! safe { () => { r#"crate::{review}"# }; }"##,
        "macro_rules! safe { () => { crate::core::value() }; }",
    ] {
        assert!(violations("core/mod.rs", code).is_empty(), "{code}");
    }
}
