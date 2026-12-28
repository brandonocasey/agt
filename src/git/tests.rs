use std::{fs, path::Path};

use super::{Repo, branch_name, parse_worktrees, remote_key};
use crate::core::testing::Sandbox;

/// The repository of `sandbox`. Its git calls see only the sandbox's home and global config,
/// not the developer's.
fn sandboxed(sandbox: &Sandbox) -> Repo {
    sandboxed_at(sandbox, &sandbox.repo())
}

/// Like [`sandboxed`], for the repository at `repo_root`.
fn sandboxed_at(sandbox: &Sandbox, repo_root: &Path) -> Repo {
    let root = sandbox.path();
    let mut repo = Repo::at(repo_root);
    for (key, value) in [
        ("HOME", root.join("home")),
        ("XDG_CONFIG_HOME", root.join("config")),
        ("GIT_CONFIG_GLOBAL", root.join("gitconfig")),
    ] {
        repo.env.push((key.into(), value.into_os_string()));
    }
    repo.env.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
    repo
}

#[test]
fn origin_location_falls_back_to_the_written_url_when_the_expanded_one_names_no_host() {
    let sandbox = Sandbox::new();
    let root = sandbox.repo();
    let repo = sandboxed(&sandbox);
    sandbox.git(&root, &["init", "-q"]);
    assert_eq!(repo.origin_location().unwrap(), None);
    sandbox.git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "https://GitHub.com/owner/repo.git",
        ],
    );
    let expected = Some(("github.com".to_owned(), "owner/repo".to_owned()));
    assert_eq!(repo.origin_location().unwrap(), expected);
    sandbox.git(
        &root,
        &[
            "config",
            "url./srv/mirror/.insteadOf",
            "https://GitHub.com/",
        ],
    );
    assert_eq!(
        repo.origin_url().unwrap().as_deref(),
        Some("/srv/mirror/owner/repo.git")
    );
    assert_eq!(repo.origin_location().unwrap(), expected);
}

#[test]
fn remote_locations_list_every_remote_that_names_a_repository() {
    let sandbox = Sandbox::new();
    let root = sandbox.repo();
    let repo = sandboxed(&sandbox);
    sandbox.git(&root, &["init", "-q"]);
    assert!(repo.remote_locations().unwrap().is_empty());
    for (name, url) in [
        ("zeta", "git@gitlab.com:team/zeta.git"),
        ("upstream", "https://github.com/up/stream.git"),
        ("local", "/srv/mirror"),
        ("origin", "https://GitHub.com/me/fork.git"),
    ] {
        sandbox.git(&root, &["remote", "add", name, url]);
    }
    let found: Vec<(String, String, String)> = repo
        .remote_locations()
        .unwrap()
        .into_iter()
        .map(|remote| (remote.name, remote.host, remote.repo))
        .collect();
    let expect =
        |name: &str, host: &str, repo: &str| (name.to_owned(), host.to_owned(), repo.to_owned());
    assert_eq!(
        found,
        [
            expect("origin", "github.com", "me/fork"),
            expect("upstream", "github.com", "up/stream"),
            expect("zeta", "gitlab.com", "team/zeta"),
        ]
    );
}

#[test]
fn current_branch_is_not_confused_by_a_tag_of_the_same_name() {
    let sandbox = Sandbox::new();
    let root = sandbox.repo();
    let repo = sandboxed(&sandbox);
    sandbox.git(&root, &["init", "-q", "-b", "topic"]);
    sandbox.git(&root, &["commit", "-q", "--allow-empty", "-m", "first"]);
    assert_eq!(repo.current_branch().unwrap().as_deref(), Some("topic"));
    sandbox.git(&root, &["tag", "topic"]);
    assert_eq!(repo.current_branch().unwrap().as_deref(), Some("topic"));
    sandbox.git(&root, &["checkout", "-q", "--detach"]);
    assert_eq!(repo.current_branch().unwrap(), None);
}

#[test]
fn a_remembering_repo_does_not_keep_a_read_that_failed() {
    let sandbox = Sandbox::new();
    let root = sandbox.repo();
    let repo = sandboxed(&sandbox).remembering_refs();
    // Outside a repository git exits 128, which says nothing about the branch.
    assert_eq!(repo.current_branch().unwrap(), None);
    assert!(repo.head().is_err());
    sandbox.git(&root, &["init", "-q", "-b", "topic"]);
    sandbox.git(&root, &["commit", "-q", "--allow-empty", "-m", "first"]);
    assert_eq!(repo.current_branch().unwrap().as_deref(), Some("topic"));
    assert!(repo.head().is_ok());
}

#[test]
fn a_remembering_repo_finds_an_ancestor_that_a_later_fetch_brings() {
    let sandbox = Sandbox::new();
    let root = sandbox.repo();
    let (_, revs) = history(&sandbox);
    let repo = sandboxed(&sandbox).remembering_refs();
    let copy = sandbox.path().join("copy");
    let copy_path = copy.to_str().unwrap();
    sandbox.git(&root, &["clone", "-q", ".", copy_path]);
    sandbox.git(&copy, &["commit", "-q", "--allow-empty", "-m", "c3"]);
    let c3 = sandboxed_at(&sandbox, &copy).head().unwrap();
    assert!(!repo.is_ancestor(&revs[0], &c3).unwrap());
    sandbox.git(&root, &["fetch", "-q", copy_path]);
    assert!(repo.is_ancestor(&revs[0], &c3).unwrap());
}

#[test]
fn the_default_branch_honours_init_default_branch_everywhere() {
    let sandbox = Sandbox::new();
    let root = sandbox.repo();
    let repo = sandboxed(&sandbox);
    sandbox.git(&root, &["init", "-q", "-b", "trunk"]);
    sandbox.git(&root, &["commit", "-q", "--allow-empty", "-m", "first"]);
    assert_eq!(repo.default_branch_ref().unwrap(), None);
    assert_eq!(repo.find_default_branch(None).unwrap(), None);
    sandbox.git(&root, &["config", "init.defaultBranch", "trunk"]);
    assert_eq!(
        repo.default_branch_ref().unwrap(),
        Some(("trunk".to_owned(), "refs/heads/trunk".to_owned()))
    );
    assert_eq!(
        repo.find_default_branch(None).unwrap().as_deref(),
        Some("refs/heads/trunk")
    );
    assert_eq!(
        repo.default_branch_names().unwrap(),
        ["main", "master", "trunk"]
    );
}

/// Builds each repository state, then checks both lookups name the branch the case expects.
#[test]
fn the_default_branch_from_a_snapshot_equals_the_one_from_per_ref_reads() {
    let heads = |root: &Path, branch: &str| {
        fs::write(
            root.join(".git/refs/heads").join(branch),
            "4b825dc642cb6eb9a060e54bf8d69288fbee4904\n",
        )
        .unwrap();
    };
    let origin_head = |sandbox: &Sandbox, root: &Path, target: &str| {
        sandbox.git(
            root,
            &[
                "update-ref",
                &format!("refs/remotes/origin/{target}"),
                "HEAD",
            ],
        );
        sandbox.git(
            root,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                &format!("refs/remotes/origin/{target}"),
            ],
        );
    };
    type Setup = fn(&Sandbox, &Path, &dyn Fn(&Sandbox, &Path, &str));
    let cases: [(&str, &str, Setup); 7] = [
        ("origin/HEAD set", "topic", |sandbox, root, origin| {
            origin(sandbox, root, "topic")
        }),
        ("only main", "main", |_, _, _| {}),
        ("only master", "master", |_, _, _| {}),
        ("only init.defaultBranch", "trunk", |sandbox, root, _| {
            sandbox.git(root, &["config", "init.defaultBranch", "trunk"]);
        }),
        ("dangling origin/HEAD", "trunk", |sandbox, root, origin| {
            origin(sandbox, root, "trunk");
            sandbox.git(root, &["update-ref", "-d", "refs/remotes/origin/trunk"]);
        }),
        ("no default", "other", |_, _, _| {}),
        ("non-commit main", "master", |_, _, _| {}),
    ];
    for (label, branch, setup) in cases {
        let sandbox = Sandbox::new();
        let root = sandbox.repo();
        let repo = sandboxed(&sandbox);
        sandbox.git(&root, &["init", "-q", "-b", branch]);
        sandbox.git(&root, &["commit", "-q", "--allow-empty", "-m", "first"]);
        setup(&sandbox, &root, &origin_head);
        if label == "non-commit main" {
            heads(&root, "main");
        }
        let expected =
            (label != "no default").then(|| (branch.to_owned(), format!("refs/heads/{branch}")));
        assert_eq!(repo.default_branch_ref().unwrap(), expected, "{label}");
        assert_eq!(
            repo.default_branch_ref_in(&repo.ref_snapshot().unwrap())
                .unwrap(),
            expected,
            "{label}"
        );
    }
}

#[test]
fn the_repository_layout_is_read_from_git_once_per_repo() {
    let sandbox = Sandbox::with_repo();
    let root = sandbox.repo();
    let repo = sandboxed(&sandbox);
    let common_dir = repo.common_dir().unwrap();
    assert_eq!(
        fs::canonicalize(&common_dir).unwrap(),
        fs::canonicalize(root.join(".git")).unwrap()
    );
    // With the repository gone, only the kept first answer can return.
    fs::rename(root.join(".git"), root.join("moved")).unwrap();
    assert_eq!(repo.common_dir().unwrap(), common_dir);
    assert!(sandboxed(&sandbox).common_dir().is_err());
}

#[test]
fn each_repo_keeps_the_layout_of_its_own_root() {
    let sandbox = Sandbox::with_repo();
    let other = sandbox.path().join("other");
    fs::create_dir(&other).unwrap();
    sandbox.git(&other, &["init", "-q", "--bare"]);
    let first = sandboxed(&sandbox);
    let second = sandboxed_at(&sandbox, &other);
    for _ in 0..2 {
        let refusal = second.main_checkout_root().unwrap_err();
        assert!(refusal.to_string().contains("non-bare"), "{refusal}");
        assert_eq!(
            fs::canonicalize(first.common_dir().unwrap()).unwrap(),
            fs::canonicalize(sandbox.repo().join(".git")).unwrap()
        );
        assert_eq!(
            fs::canonicalize(second.common_dir().unwrap()).unwrap(),
            fs::canonicalize(&other).unwrap()
        );
    }
}

#[test]
fn a_bare_main_root_is_refused_from_a_linked_worktree() {
    let sandbox = Sandbox::with_repo();
    let linked = sandbox.path().join("linked");
    sandbox.git(
        &sandbox.repo(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "topic",
            &linked.to_string_lossy(),
        ],
    );
    sandbox.git(&sandbox.repo(), &["config", "core.bare", "true"]);
    let refusal = sandboxed_at(&sandbox, &linked)
        .main_checkout_root()
        .unwrap_err();
    assert!(
        refusal
            .to_string()
            .contains("main checkout does not belong to this repository"),
        "{refusal}"
    );
}

#[test]
fn a_failed_layout_read_is_not_kept() {
    let sandbox = Sandbox::new();
    let root = sandbox.repo();
    let repo = sandboxed(&sandbox);
    assert!(repo.common_dir().is_err());
    sandbox.git(&root, &["init", "-q"]);
    assert_eq!(
        fs::canonicalize(repo.common_dir().unwrap()).unwrap(),
        fs::canonicalize(root.join(".git")).unwrap()
    );
}

/// A repo with `main` (c0-c2), `side` off c0 (d1, d2) and tag `v1` on c1. Also returns revs
/// to ask about, including a blob and an absent object.
fn history(sandbox: &Sandbox) -> (Repo, Vec<String>) {
    let root = sandbox.repo();
    let repo = sandboxed(sandbox);
    sandbox.git(&root, &["init", "-q", "-b", "main"]);
    let empty = |message: &str| {
        sandbox.git(&root, &["commit", "-q", "--allow-empty", "-m", message]);
        repo.git(&["rev-parse", "HEAD"]).unwrap()
    };
    let c0 = empty("c0");
    sandbox.git(&root, &["switch", "-q", "-c", "side"]);
    let d1 = empty("d1");
    let d2 = empty("d2");
    sandbox.git(&root, &["switch", "-q", "main"]);
    let c1 = empty("c1");
    sandbox.git(&root, &["tag", "-a", "-m", "release", "v1"]);
    let c2 = empty("c2");
    fs::write(root.join("blob.txt"), "blob\n").unwrap();
    let blob = repo.git(&["hash-object", "-w", "blob.txt"]).unwrap();
    let absent = "deadbeef".repeat(5);
    let revs = [
        c0,
        d1,
        d2,
        c1.clone(),
        c1,
        c2,
        "v1".into(),
        "main~1".into(),
        "HEAD".into(),
        blob,
        absent,
        String::new(),
    ];
    (repo, revs.into())
}

#[test]
fn commit_ids_agree_with_object_exists_for_each_rev() {
    let sandbox = Sandbox::new();
    let (repo, revs) = history(&sandbox);
    let asked: Vec<&str> = revs.iter().map(String::as_str).collect();
    let ids = repo.commit_ids(&asked).unwrap();
    for rev in &asked {
        let exists = !rev.is_empty() && repo.object_exists(&format!("{rev}^{{commit}}")).unwrap();
        assert_eq!(ids.contains_key(rev), exists, "{rev:?}");
        if exists {
            assert_eq!(ids[rev], repo.commit(rev).unwrap(), "{rev}");
        }
    }
    assert!(
        ids.len() >= 8,
        "the commits, the tag and the relative names resolve"
    );
    assert!(repo.commit_ids(&[]).unwrap().is_empty());
}

#[test]
fn ancestors_of_agrees_with_is_ancestor_for_each_head_and_candidate() {
    let sandbox = Sandbox::new();
    let (repo, revs) = history(&sandbox);
    let asked: Vec<&str> = revs.iter().map(String::as_str).collect();
    let absent = "deadbeef".repeat(5);
    for head in ["main", "side", revs[0].as_str(), "v1", absent.as_str()] {
        let batch = repo.ancestors_of(head, &asked).unwrap();
        for candidate in &asked {
            assert_eq!(
                batch.contains(candidate),
                repo.is_ancestor(candidate, head).unwrap(),
                "{candidate:?} below {head}"
            );
        }
    }
    assert!(repo.ancestors_of("main", &[]).unwrap().is_empty());
}

#[test]
fn independent_keeps_what_no_other_rev_descends_from() {
    let sandbox = Sandbox::new();
    let (repo, revs) = history(&sandbox);
    let asked: Vec<&str> = revs.iter().map(String::as_str).collect();
    let ids = repo.commit_ids(&asked).unwrap();
    let mut seen = Vec::new();
    let mut expected = Vec::new();
    for rev in &asked {
        let Some(id) = ids.get(rev) else { continue };
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        let covered = asked.iter().any(|other| {
            ids.get(other).is_some_and(|other_id| other_id != id)
                && repo.is_ancestor(rev, other).unwrap()
        });
        if !covered {
            expected.push(*rev);
        }
    }
    assert_eq!(repo.independent(&asked).unwrap(), expected);
    assert_eq!(expected.len(), 2, "the tips of main and side: {expected:?}");
    assert!(
        repo.independent(&["", &"deadbeef".repeat(5)])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn parses_remote_urls() {
    let cases = [
        (
            "git@github.com:owner/repo.git",
            Some("github.com/owner/repo"),
        ),
        (
            "https://GitHub.com/owner/repo",
            Some("github.com/owner/repo"),
        ),
        (
            "ssh://git@gitlab.example.com:2222/group/sub/repo.git",
            Some("gitlab.example.com/group/sub/repo"),
        ),
        ("https://user:token@host.io/o/r.git/", Some("host.io/o/r")),
        ("/srv/git/repo.git", None),
        ("file:///srv/git/repo.git", None),
    ];
    for (url, expected) in cases {
        assert_eq!(remote_key(url).as_deref(), expected, "{url}");
    }
}

#[test]
fn parses_worktree_listings_with_awkward_paths() {
    let listing = b"worktree /srv/main\0HEAD aaa\0branch refs/heads/main\0\0\
worktree /srv/new\nline\0HEAD bbb\0detached\0locked why\0prunable gone\0\0\
worktree /srv/bare.git\0bare\0\0";
    let found = parse_worktrees(listing);
    assert_eq!(found.len(), 3);
    assert_eq!(found[0].branch.as_deref(), Some("main"));
    assert_eq!(found[0].head, "aaa");
    assert_eq!(found[1].path, std::path::Path::new("/srv/new\nline"));
    assert!(found[1].locked && found[1].prunable && found[1].branch.is_none());
    assert!(found[2].bare && !found[2].locked);
}

#[test]
fn branch_name_strips_local_and_origin_prefixes() {
    assert_eq!(branch_name("refs/remotes/origin/main"), "main");
    assert_eq!(branch_name("refs/heads/a/b"), "a/b");
    assert_eq!(branch_name("v1"), "v1");
}
