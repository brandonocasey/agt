use super::schema::{Migration, migrate_with};
use super::*;
use serde_json::{Value, json};

fn comment(id: &str, body: &str, remote: Option<&str>) -> Value {
    json!({
        "id": id, "author": { "kind": "human", "login": "me" }, "body": body,
        "created_at": "2026-10-16T12:00:00Z",
        "post": if remote.is_some() { "posted" } else { "pending" },
        "remote": remote.map(|id| json!({
            "id": id, "url": null, "login": "alice", "is_me": false, "editor": null,
            "review_id": null,
        })),
        "draft_id": null, "attempt": null, "deleted_remote": false, "deleted_seen_at": null,
    })
}

fn thread(id: &str, remote: Option<&str>, comments: Vec<Value>) -> Value {
    json!({
        "id": id, "type": "comment", "severity": null, "anchor": null, "resolved": false,
        "resolution": null, "triage": null, "held": false, "finding": null,
        "comments": comments,
        "remote": remote.map(|id| json!({
            "kind": "general", "id": id, "url": null, "resolvable": false, "outdated": null,
            "path": null, "old_path": null, "line": null, "old_line": null,
            "original_line": null, "start_line": null, "original_start_line": null,
            "side": null, "commit": null, "review_state": null,
        })),
        "resolve_pending": null, "deleted_remote": false, "deleted_seen_at": null,
        "created_at": "2026-10-16T12:00:00Z", "updated_at": "2026-10-16T12:00:00Z",
    })
}

fn target(threads: Vec<Value>) -> Target {
    serde_json::from_value(json!({
        "version": VERSION, "revision": 1, "key": "k", "repo": "r", "kind": "branch",
        "branch": "feat", "branch_birth": null, "base": null, "head": null,
        "created_at": "2026-10-16T12:00:00Z", "updated_at": "2026-10-16T12:00:00Z",
        "review": null, "runs": [], "records": [], "threads": threads,
    }))
    .unwrap()
}

fn bodies(target: &Target) -> Vec<(String, Vec<String>)> {
    target
        .threads
        .iter()
        .map(|thread| {
            (
                thread.id.clone(),
                thread
                    .comments
                    .iter()
                    .map(|comment| comment.body.clone())
                    .collect(),
            )
        })
        .collect()
}

#[test]
fn update_existing_refuses_a_deleted_target() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path(), Namespace::Reviews);
    let kept = target(Vec::new());
    let result = store.update_existing(dir.path(), &kept, "2026-10-16T12:00:00Z", |_| Ok(()));
    assert!(result.unwrap_err().to_string().contains("vanished"));
    assert!(!dir.path().join("k.json").exists());
    store
        .update(
            dir.path(),
            "k",
            "2026-10-16T12:00:00Z",
            || kept.clone(),
            |_| Ok(()),
        )
        .unwrap();
    store
        .update_existing(dir.path(), &kept, "2026-10-16T12:00:01Z", |target| {
            target.branch = Some("other".into());
            Ok(())
        })
        .unwrap();
    assert_eq!(
        store
            .load(dir.path(), "k")
            .unwrap()
            .unwrap()
            .branch
            .as_deref(),
        Some("other")
    );
}

#[test]
fn merge_renumbers_colliding_human_threads() {
    let mut into = target(vec![thread(
        "h1",
        None,
        vec![comment("h1/c1", "Into note", None)],
    )]);
    let from = target(vec![thread(
        "h1",
        None,
        vec![comment("h1/c1", "From note", None)],
    )]);
    into.absorb(from);
    assert_eq!(
        bodies(&into),
        [
            ("h1".to_owned(), vec!["Into note".to_owned()]),
            ("h2".to_owned(), vec!["From note".to_owned()]),
        ]
    );
    assert_eq!(into.threads[1].comments[0].id, "h2/c1");
}

#[test]
fn merge_keeps_pending_replies_on_the_same_remote_thread() {
    let imported = || comment("remote-900", "Alice text", Some("900"));
    let mut into = target(vec![thread(
        "gh-c900",
        Some("900"),
        vec![imported(), comment("gh-c900/c1", "Into reply", None)],
    )]);
    let from = target(vec![thread(
        "gh-c900",
        Some("900"),
        vec![imported(), comment("gh-c900/c1", "From reply", None)],
    )]);
    into.absorb(from);
    assert_eq!(
        bodies(&into),
        [(
            "gh-c900".to_owned(),
            vec![
                "Alice text".to_owned(),
                "Into reply".to_owned(),
                "From reply".to_owned()
            ]
        )]
    );
    assert_eq!(into.threads[0].comments[2].id, "gh-c900/c2");
}

fn stored(version: u64) -> Value {
    json!({
        "version": version, "revision": 1, "key": "k", "repo": "r", "kind": "branch",
        "branch": null, "branch_birth": null, "base": null, "head": null,
        "created_at": "t", "updated_at": "t", "review": null,
        "runs": [], "records": [], "threads": [],
    })
}

fn file(name: &str, document: &Value) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    fs::write(&path, document.to_string()).unwrap();
    (dir, path)
}

#[test]
fn current_version_loads() {
    let (_dir, path) = file("k.json", &stored(VERSION.into()));
    assert!(
        read_target(&path, Namespace::Reviews.schema())
            .unwrap()
            .is_some()
    );
}

#[test]
fn newer_version_is_refused_with_an_upgrade_hint() {
    let (_dir, path) = file("k.json", &stored(u64::from(VERSION) + 1));
    let error = read_target(&path, Namespace::Reviews.schema())
        .err()
        .unwrap()
        .message;
    assert!(error.contains("newer"), "{error}");
    assert!(error.contains("upgrade agt"), "{error}");
    assert!(
        error.contains(&format!("version {}", VERSION + 1)),
        "{error}"
    );
}

#[test]
fn version_zero_is_refused() {
    let (_dir, path) = file("k.json", &stored(0));
    assert!(read_target(&path, Namespace::Reviews.schema()).is_err());
}

#[test]
fn migrations_run_from_the_stored_version() {
    fn rename(document: &mut Value) {
        document["renamed"] = json!(true);
    }
    fn twice(document: &mut Value) {
        document["twice"] = json!(true);
    }
    let steps = &[
        Migration {
            rewrites: true,
            apply: rename,
        },
        Migration {
            rewrites: true,
            apply: twice,
        },
    ];
    let mut document = json!({"version": 1});
    migrate_with(&mut document, 1, steps);
    assert_eq!(
        document,
        json!({"version": 3, "renamed": true, "twice": true})
    );
    let mut document = json!({"version": 2});
    migrate_with(&mut document, 2, steps);
    assert_eq!(document, json!({"version": 3, "twice": true}));
}

/// A target as the release before the pending-change fields wrote it, kept as literal JSON.
#[test]
fn a_version_1_target_loads_with_no_pending_changes_and_writes_none() {
    let mut document = stored(1);
    document["threads"] = json!([thread(
        "h1",
        Some("900"),
        vec![comment("h1/c1", "Posted text", Some("77"))]
    )]);
    let (_dir, path) = file("k.json", &document);
    let schema = Namespace::Reviews.schema();
    let target = read_target_for_write(&path, schema).unwrap().unwrap();
    assert_eq!(target.version, VERSION);
    let first = &target.threads[0].comments[0];
    assert!(!first.edit_pending && !first.delete_pending);
    let written = serde_json::to_value(first).unwrap();
    assert!(written.get("edit_pending").is_none(), "{written}");
    assert!(written.get("delete_pending").is_none(), "{written}");
}

#[test]
fn writing_refuses_to_drop_unknown_fields() {
    let mut document = stored(VERSION.into());
    document["threads"] = json!([]);
    document["from_the_future"] = json!(1);
    let (_dir, path) = file("k.json", &document);
    assert!(
        read_target(&path, Namespace::Reviews.schema())
            .unwrap()
            .is_some()
    );
    let error = read_target_for_write(&path, Namespace::Reviews.schema())
        .err()
        .unwrap()
        .message;
    assert!(error.contains("from_the_future"), "{error}");
    let mut document = stored(VERSION.into());
    document["runs"] = json!([]);
    let (_dir, path) = file("k.json", &document);
    assert!(
        read_target_for_write(&path, Namespace::Reviews.schema())
            .unwrap()
            .is_some()
    );
}

const NOW: &str = "2026-10-16T12:00:00Z";

fn write_target_named(store: &Store, dir: &Path) {
    store
        .update(dir, "k", NOW, || target(Vec::new()), |_| Ok(()))
        .unwrap();
}

#[test]
fn namespaces_use_separate_directories_and_do_not_see_each_other() {
    let base = tempfile::tempdir().unwrap();
    let reviews = Store::at(base.path(), Namespace::Reviews);
    let issues = Store::at(base.path(), Namespace::Issues);
    let tasks = Store::at(base.path(), Namespace::Tasks);
    let dir = reviews.repo_dir("github.com/o/r").unwrap();
    write_target_named(&reviews, &dir);
    assert!(dir.starts_with(base.path().join("agents").join("reviews")));
    assert_eq!(reviews.repo_dirs_lenient().0, vec![dir.clone()]);
    assert!(issues.repo_dirs_lenient().0.is_empty());
    assert!(tasks.repo_dirs_lenient().0.is_empty());
    let issue_dir = issues.repo_dir("github.com/o/r").unwrap();
    assert!(issue_dir.starts_with(base.path().join("agents").join("issues")));
    assert!(issues.load(&issue_dir, "k").unwrap().is_none());
    assert!(
        tasks
            .repo_dir("x")
            .unwrap()
            .starts_with(base.path().join("agents").join("tasks"))
    );
}

#[test]
fn each_namespace_refuses_a_newer_schema_version() {
    for namespace in [Namespace::Reviews, Namespace::Issues, Namespace::Tasks] {
        let base = tempfile::tempdir().unwrap();
        let store = Store::at(base.path(), namespace);
        let dir = store.repo_dir("o/r").unwrap();
        let newer = stored(u64::from(namespace.schema().version) + 1);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("k.json"), newer.to_string()).unwrap();
        let error = store.load(&dir, "k").err().unwrap().message;
        assert!(error.contains("upgrade agt"), "{namespace:?}: {error}");
    }
}

#[test]
fn schema_versions_are_independent_per_namespace() {
    let base = tempfile::tempdir().unwrap();
    let mut reviews = Store::at(base.path(), Namespace::Reviews);
    let issues = Store::at(base.path(), Namespace::Issues);
    reviews.schema.version = 2;
    let dir = issues.repo_dir("o/r").unwrap();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("k.json"), stored(2).to_string()).unwrap();
    assert!(issues.load(&dir, "k").is_err());
    let dir = reviews.repo_dir("o/r").unwrap();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("k.json"), stored(2).to_string()).unwrap();
    reviews.schema.migrations = &[Migration::VERSION_ONLY];
    assert!(reviews.load(&dir, "k").unwrap().is_some());
}

fn noop(_: &mut Value) {}

const REWRITING: Migration = Migration {
    rewrites: true,
    apply: noop,
};

/// A schema one version past the current one, as a later release would have, whose steps
/// rewrite documents.
const NEXT: Schema = Schema {
    version: VERSION + 1,
    migrations: &[REWRITING; VERSION as usize],
};

/// Like `NEXT`, but its steps only raise the version.
const NEXT_VERSION_ONLY: Schema = Schema {
    version: VERSION + 1,
    migrations: &[Migration::VERSION_ONLY; VERSION as usize],
};

/// Two versions past the current one, three steps in all; only the middle one rewrites.
const MIXED: Schema = Schema {
    version: VERSION + 2,
    migrations: &[Migration::VERSION_ONLY, REWRITING, Migration::VERSION_ONLY],
};

#[test]
fn migrating_write_backs_up_the_namespace_first_and_only_once() {
    let base = tempfile::tempdir().unwrap();
    let mut store = Store::at(base.path(), Namespace::Reviews);
    let dir = store.repo_dir("o/r").unwrap();
    write_target_named(&store, &dir);
    let backups = base.path().join("agents").join("backups");
    assert!(!backups.exists(), "a current-version write needs no backup");
    let before = fs::read_to_string(dir.join("k.json")).unwrap();

    store.schema = NEXT;
    write_target_named(&store, &dir);
    let made: Vec<_> = fs::read_dir(&backups)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(made.len(), 1);
    let name = made[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("reviews-"), "{name}");
    let copy = made[0].join("o").join("r").join("k.json");
    assert_eq!(fs::read_to_string(copy).unwrap(), before);
    let after = fs::read_to_string(dir.join("k.json")).unwrap();
    assert_ne!(
        after, before,
        "the live file was rewritten after the backup"
    );

    write_target_named(&store, &dir);
    assert_eq!(fs::read_dir(&backups).unwrap().count(), 1);
}

#[test]
fn a_version_only_migration_writes_without_a_backup() {
    let base = tempfile::tempdir().unwrap();
    let mut store = Store::at(base.path(), Namespace::Reviews);
    let dir = store.repo_dir("o/r").unwrap();
    write_target_named(&store, &dir);

    store.schema = NEXT_VERSION_ONLY;
    write_target_named(&store, &dir);
    assert!(!base.path().join("agents").join("backups").exists());
    let stored: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("k.json")).unwrap()).unwrap();
    assert_eq!(stored["version"], VERSION + 1);
}

#[test]
fn one_rewriting_step_among_pending_ones_still_backs_up() {
    let base = tempfile::tempdir().unwrap();
    let mut store = Store::at(base.path(), Namespace::Reviews);
    let dir = store.repo_dir("o/r").unwrap();
    write_target_named(&store, &dir);

    store.schema = MIXED;
    assert!(store.schema.rewrites_from(VERSION));
    assert!(!store.schema.rewrites_from(VERSION + 2));
    write_target_named(&store, &dir);
    let backups = base.path().join("agents").join("backups");
    assert_eq!(fs::read_dir(&backups).unwrap().count(), 1);
}

#[test]
fn a_later_process_finds_the_backup_of_that_version_and_skips_it() {
    let base = tempfile::tempdir().unwrap();
    let store = Store::at(base.path(), Namespace::Reviews);
    let dir = store.repo_dir("o/r").unwrap();
    write_target_named(&store, &dir);
    fs::write(
        dir.join("old.json"),
        fs::read_to_string(dir.join("k.json")).unwrap(),
    )
    .unwrap();
    let backups = base.path().join("agents").join("backups");
    // Two processes, each with its own store, migrate different files from version 1.
    for key in ["k", "old"] {
        let mut next = Store::at(base.path(), Namespace::Reviews);
        next.schema = NEXT;
        next.update(&dir, key, NOW, || target(Vec::new()), |_| Ok(()))
            .unwrap();
    }
    let made: Vec<String> = fs::read_dir(&backups)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(made.len(), 1, "{made:?}");
    assert!(
        made[0].starts_with(&format!("reviews-v{VERSION}-")),
        "{made:?}"
    );
}

#[test]
fn a_partial_backup_is_not_taken_for_a_finished_one() {
    let base = tempfile::tempdir().unwrap();
    let store = Store::at(base.path(), Namespace::Reviews);
    let dir = store.repo_dir("o/r").unwrap();
    write_target_named(&store, &dir);
    let backups = base.path().join("agents").join("backups");
    // What a copy that failed part way leaves behind.
    fs::create_dir_all(backups.join(format!(".reviews-v{VERSION}-2026-01-01T00-00-00Z.partial")))
        .unwrap();
    let mut next = Store::at(base.path(), Namespace::Reviews);
    next.schema = NEXT;
    write_target_named(&next, &dir);
    let finished: Vec<String> = fs::read_dir(&backups)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(&format!("reviews-v{VERSION}-")))
        .collect();
    assert_eq!(finished.len(), 1, "{finished:?}");
    assert!(
        !backups
            .join(format!(".reviews-v{VERSION}-2026-01-01T00-00-00Z.partial"))
            .exists(),
        "the stale partial copy is removed"
    );
}

#[test]
fn a_migration_waiting_on_the_backup_lock_rechecks_for_the_backup_made_meanwhile() {
    let base = tempfile::tempdir().unwrap();
    let store = Store::at(base.path(), Namespace::Reviews);
    let dir = store.repo_dir("o/r").unwrap();
    write_target_named(&store, &dir);
    let agents = base.path().join("agents");
    let backups = agents.join("backups");
    fs::create_dir_all(&backups).unwrap();
    let guard = lock_file(&agents.join(".reviews-backup.lock")).unwrap();
    std::thread::scope(|scope| {
        let migrating = scope.spawn(|| {
            let mut next = Store::at(base.path(), Namespace::Reviews);
            next.schema = NEXT;
            write_target_named(&next, &dir);
        });
        // The other process finishes its backup while this one waits on the lock.
        std::thread::sleep(std::time::Duration::from_millis(200));
        fs::create_dir(backups.join(format!("reviews-v{VERSION}-x"))).unwrap();
        drop(guard);
        migrating.join().unwrap();
    });
    let names: Vec<String> = fs::read_dir(&backups)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec![format!("reviews-v{VERSION}-x")], "{names:?}");
}

#[test]
fn concurrent_migrations_leave_one_whole_backup() {
    let base = tempfile::tempdir().unwrap();
    let store = Store::at(base.path(), Namespace::Reviews);
    let keys: Vec<String> = (0..6).map(|i| format!("k{i}")).collect();
    let dir = store.repo_dir("o/r").unwrap();
    for key in &keys {
        store
            .update(&dir, key, NOW, || target(Vec::new()), |_| Ok(()))
            .unwrap();
    }
    let barrier = std::sync::Barrier::new(keys.len());
    std::thread::scope(|scope| {
        for key in &keys {
            let (barrier, dir, root) = (&barrier, &dir, base.path());
            scope.spawn(move || {
                let mut next = Store::at(root, Namespace::Reviews);
                next.schema = NEXT;
                barrier.wait();
                next.update(dir, key, NOW, || target(Vec::new()), |_| Ok(()))
                    .unwrap();
            });
        }
    });
    let names: Vec<String> = fs::read_dir(base.path().join("agents").join("backups"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(
        names[0].starts_with(&format!("reviews-v{VERSION}-")),
        "{names:?}"
    );
    assert!(!names[0].ends_with(".partial"), "{names:?}");
}
