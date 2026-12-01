//! Whether a linked worktree may be removed now: the one check that `agt cleanup`'s candidate
//! list and the sweep behind `agt cleanup --only worktrees` share. It includes whether any
//! process other than agt, its ancestors and the calling session's own processes has its
//! current directory, or a live Claude Code session its recorded directory, inside the
//! worktree.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::landed::{Scene, recent};
use super::remove::refuse;
use super::{gate, info};
use crate::core::agents::{self, Proc};
use crate::core::clock;
use crate::core::error::Result;
use crate::git::Worktree;

/// What the check lets through, and how far it may reach.
#[derive(Clone, Copy)]
pub struct Allow {
    /// Check the gate without the network.
    pub offline: bool,
    /// Pass a worktree where something changed in the last 3 days.
    pub recent: bool,
    /// Pass a worktree with uncommitted work (a snapshot backup keeps tracked edits), or with
    /// untracked files that are lost. Ignored files never block.
    pub dirty: bool,
}

/// Why a worktree must stay.
pub struct Blocker {
    /// The verdict the kept row reports instead of the branch's own.
    pub verdict: Option<&'static str>,
    pub reason: String,
}

fn blocked(reason: impl Into<String>) -> Result<Option<Blocker>> {
    Ok(Some(Blocker {
        verdict: None,
        reason: reason.into(),
    }))
}

/// Why the worktree must stay, if it must.
pub fn blocker(
    scene: &Scene,
    entry: &Worktree,
    main: &Path,
    allow: Allow,
    cwds: &mut Cwds,
) -> Result<Option<Blocker>> {
    if !entry.path.exists() {
        return blocked("the directory is missing; run git worktree prune");
    }
    let real = info::real(&entry.path)?;
    if let Err(error) = refuse(&scene.entries, &real, main) {
        return blocked(error.to_string());
    }
    let gated = if allow.offline {
        gate::check_offline(&real, main)
    } else {
        gate::check(&real, main)
    };
    if let Err(error) = gated {
        return blocked(error.to_string());
    }
    if let Some(reason) = cwds.busy(&real) {
        return blocked(reason);
    }
    if !allow.recent && recent(&real, clock::now_secs()?)? {
        return Ok(Some(Blocker {
            verdict: Some("recent"),
            reason: "something in it changed in the last 3 days; pass --recent to remove it anyway"
                .into(),
        }));
    }
    let unsaved = info::unsaved(&real)?;
    if unsaved > 0 && !allow.dirty {
        return blocked(format!(
            "dirty: {unsaved} modified or untracked files; pass --dirty to remove it (tracked edits are backed up, untracked files are deleted)"
        ));
    }
    // No snapshot keeps untracked files, not even the disposable-looking ones `unsaved` skips.
    let untracked = info::untracked(&real)?;
    if !untracked.is_empty() && !allow.dirty {
        return blocked(format!(
            "dirty: {} untracked files no backup keeps ({}); pass --dirty to delete them with it",
            untracked.len(),
            untracked
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Ok(None)
}

/// A process and the directory it counts in: its current one, or for a live Claude Code
/// session the one its record names.
#[derive(Clone)]
struct Where {
    pid: i32,
    cwd: PathBuf,
    session: bool,
}

/// Programs that serve one directory and start again on demand: the only processes
/// `--stop-daemons` ever stops, matched by the program name in `argv[0]`. Both are Node
/// programs that set `process.title` to their name, which replaces `argv[0]` in `ps`; the
/// scripts they run (`daemon.js`) do not carry the name.
const DAEMONS: [&str; 2] = ["eslint_d", "prettierd"];

/// A process or live session that keeps a worktree in use.
struct Hold {
    here: Where,
    /// The process, when it runs as the calling user and can be read.
    proc: Option<Proc>,
    /// The first element of its argv.
    argv0: Option<String>,
}

impl Hold {
    fn new(here: Where) -> Self {
        let read = if here.session {
            None
        } else {
            agents::read_argv(here.pid)
        };
        let (proc, argv) = read.unzip();
        let argv0 = argv.and_then(|argv| argv.into_iter().next());
        Self { here, proc, argv0 }
    }

    /// Whether `--stop-daemons` may stop it: its program is a daemon, wherever it lives and
    /// whatever its arguments or directory say.
    fn daemon(&self) -> bool {
        let program = self
            .argv0
            .as_deref()
            .map(Path::new)
            .and_then(Path::file_name);
        program.is_some_and(|program| DAEMONS.iter().any(|name| program == *name))
    }
}

/// The current directories of all processes and the recorded ones of live Claude Code
/// sessions, read once on first use.
#[derive(Default)]
pub struct Cwds {
    all: Option<Result<Vec<Where>, String>>,
    /// The calling session's other processes, read when one is found inside a worktree.
    session: Option<Vec<i32>>,
    /// `--stop-daemons` was given: a daemon in a worktree does not block it.
    stop_daemons: bool,
}

impl Cwds {
    pub fn new(stop_daemons: bool) -> Self {
        Self {
            stop_daemons,
            ..Self::default()
        }
    }

    /// Why `root` is not idle: every process in it that is not the calling session's, or the
    /// reason this cannot be checked. Daemons do not count when they may be stopped.
    pub fn busy(&mut self, root: &Path) -> Option<String> {
        self.holding(root, self.stop_daemons)
    }

    /// Like [`busy`](Self::busy), with `daemons_pass` saying whether daemons are let through.
    fn holding(&mut self, root: &Path, daemons_pass: bool) -> Option<String> {
        let holds = match self.holds(root) {
            Err(why) => return Some(format!("cannot check running processes: {why}")),
            Ok(holds) => holds,
        };
        if holds.iter().all(|hold| daemons_pass && hold.daemon()) {
            return None;
        }
        let daemon_tag = match (self.stop_daemons, daemons_pass) {
            (true, true) => " [stoppable]",
            (true, false) => " [still running after it was stopped]",
            (false, _) => " [stoppable with --stop-daemons]",
        };
        let tagged = holds.iter().any(Hold::daemon);
        let lines: Vec<String> = holds
            .iter()
            .map(|hold| {
                let tag = match (tagged, hold.daemon()) {
                    (false, _) => "",
                    (true, true) => daemon_tag,
                    (true, false) => " [blocking]",
                };
                format!("{}{tag}", describe(hold, true))
            })
            .collect();
        Some(lines.join("; "))
    }

    /// The daemons in `root` that `--stop-daemons` stops; none without the flag.
    pub fn daemons(&mut self, root: &Path) -> Vec<Proc> {
        if !self.stop_daemons {
            return Vec::new();
        }
        let holds = self.holds(root).unwrap_or_default();
        holds
            .into_iter()
            .filter(Hold::daemon)
            .filter_map(|hold| hold.proc)
            .collect()
    }

    /// Stops the daemons in `root`, then reads the processes again: the daemons that stopped,
    /// or the reason `root` is still busy. Any process left, a daemon or not, keeps it busy.
    /// A daemon that could not be stopped warns with its cause.
    pub fn stop_daemons(&mut self, root: &Path) -> Result<Vec<Proc>, String> {
        let daemons = self.daemons(root);
        if daemons.is_empty() {
            return Ok(daemons);
        }
        let mut stopped = Vec::new();
        for (proc, result) in agents::stop(&daemons) {
            match result {
                Ok(_) => stopped.push(proc),
                Err(why) => eprintln!(
                    "agt: could not stop {} (pid {}): {why}",
                    proc.comm, proc.pid
                ),
            }
        }
        self.all = None;
        self.session = None;
        match self.holding(root, false) {
            Some(why) => Err(why),
            None => Ok(stopped),
        }
    }

    /// The calling session's own processes inside `root`, which do not block it: stop them
    /// before removing it.
    pub fn own_in(&mut self, root: &Path) -> Vec<String> {
        let Ok(inside) = self.inside(root) else {
            return Vec::new();
        };
        let session = self.session_tree(&inside);
        inside
            .iter()
            .filter(|here| !here.session && session.contains(&here.pid))
            .map(|here| {
                format!(
                    "{} (of the calling session)",
                    describe(&Hold::new(here.clone()), false)
                )
            })
            .collect()
    }

    /// The processes and sessions in `root` that block it, once each. A process that has
    /// exited since the table was read does not.
    fn holds(&mut self, root: &Path) -> Result<Vec<Hold>, String> {
        let mut inside = self.inside(root)?;
        let session = self.session_tree(&inside);
        inside.retain(|here| {
            here.session || (!session.contains(&here.pid) && agents::exists(here.pid))
        });
        // A session's record is listed before its own process.
        inside.sort_by_key(|here| !here.session);
        let mut seen = HashSet::new();
        inside.retain(|here| seen.insert(here.pid));
        Ok(inside.into_iter().map(Hold::new).collect())
    }

    fn inside(&mut self, root: &Path) -> Result<Vec<Where>, String> {
        match self.all.get_or_insert_with(read) {
            Err(why) => Err(why.clone()),
            Ok(all) => Ok(all
                .iter()
                .filter(|here| here.cwd.starts_with(root))
                .cloned()
                .collect()),
        }
    }

    fn session_tree(&mut self, inside: &[Where]) -> &[i32] {
        if inside.is_empty() {
            return &[];
        }
        self.session.get_or_insert_with(agents::session_tree)
    }
}

/// How a hold is named in a plan: `pid` and `command`.
/// Sets `row[key]` to the listed processes; a row with none gets no key.
pub fn note_listed(row: &mut Value, key: &str, procs: &[Proc]) {
    if !procs.is_empty() {
        row[key] = json!(listed(procs));
    }
}

pub fn listed(procs: &[Proc]) -> Vec<Value> {
    procs
        .iter()
        .map(|proc| json!({"pid": proc.pid, "command": format!("{}: {}", proc.comm, proc.cmd)}))
        .collect()
}

/// The process and its program name; `full` adds the command line, which names what blocks a
/// removal.
fn describe(hold: &Hold, full: bool) -> String {
    let here = &hold.here;
    if here.session {
        return format!(
            "a Claude Code session (pid {}) is running in {}",
            here.pid,
            here.cwd.display()
        );
    }
    let command = hold.proc.as_ref().map_or_else(
        || "not readable".to_owned(),
        |p| match p.cmd.as_str() {
            cmd if full && !cmd.is_empty() => format!("{}: {cmd}", p.comm),
            _ => p.comm.clone(),
        },
    );
    format!(
        "process {} ({command}) runs in {}",
        here.pid,
        here.cwd.display()
    )
}

fn read() -> Result<Vec<Where>, String> {
    let own = agents::lineage();
    let mut all: Vec<Where> = agents::cwds_checked()
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|(pid, cwd)| Where {
            pid,
            cwd,
            session: false,
        })
        .collect();
    // A session record blocks unless it is the calling session itself; its descendants may be
    // other sessions.
    let claude = agents::own_claude_pid();
    all.extend(
        agents::live()
            .into_iter()
            .filter(|live| Some(live.pid) != claude)
            .map(|live| Where {
                pid: live.pid,
                cwd: live.cwd.canonicalize().unwrap_or(live.cwd),
                session: true,
            }),
    );
    all.retain(|here| !own.contains(&here.pid));
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumeration_failure_refuses_an_idle_worktree() {
        let mut cwds = Cwds {
            all: Some(Err("process table unavailable".to_owned())),
            ..Cwds::default()
        };
        assert_eq!(
            cwds.busy(Path::new("/unused/worktree")),
            Some("cannot check running processes: process table unavailable".to_owned())
        );
    }

    fn at(pid: i32, cwd: &str) -> Where {
        Where {
            pid,
            cwd: PathBuf::from(cwd),
            session: false,
        }
    }

    fn seen(all: Vec<Where>) -> Cwds {
        Cwds {
            all: Some(Ok(all)),
            ..Cwds::default()
        }
    }

    #[test]
    fn a_process_that_no_longer_exists_does_not_block() {
        let mut cwds = seen(vec![at(2_000_000_000, "/unused/worktree/src")]);
        assert_eq!(cwds.busy(Path::new("/unused/worktree")), None);
    }

    #[test]
    fn a_live_process_that_cannot_be_read_blocks_as_not_readable() {
        // Process 1 runs as another user, except where the tests run as root.
        let mut cwds = seen(vec![at(1, "/unused/worktree")]);
        let why = cwds.busy(Path::new("/unused/worktree")).unwrap();
        assert!(why.starts_with("process 1 ("), "{why}");
        assert!(!why.contains("(?)"), "{why}");
        if unsafe { libc::getuid() } != 0 {
            assert!(why.contains("(not readable)"), "{why}");
        }
    }

    #[test]
    fn a_process_listed_twice_is_named_once() {
        let mut cwds = seen(vec![
            at(1, "/unused/worktree"),
            at(1, "/unused/worktree/sub"),
        ]);
        let why = cwds.busy(Path::new("/unused/worktree")).unwrap();
        assert_eq!(why.matches("process 1 (").count(), 1, "{why}");
    }
}
