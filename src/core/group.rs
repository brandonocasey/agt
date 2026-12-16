//! Keeps a child that leads its own process group from outliving agt. Such a child is out of
//! the terminal's foreground job, so Ctrl-C (or a kill of agt's group) stops only agt and the
//! tool's own children (ssh, a remote helper) would run on.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

/// The most groups watched at once; a child past it is not watched.
const MAX_GROUPS: usize = 64;

/// The groups to kill when a signal arrives; 0 marks a free slot. Children that wait on
/// several threads each hold one.
static GROUPS: [AtomicI32; MAX_GROUPS] = [const { AtomicI32::new(0) }; MAX_GROUPS];

/// How many [`spawn`] calls are still running.
static SPAWNING: AtomicUsize = AtomicUsize::new(0);

/// The signal agt is dying of, 0 before one arrives.
static PENDING: AtomicI32 = AtomicI32::new(0);

/// How many guards are alive, and the handlers agt had before the first of them.
static INSTALLED: Mutex<(usize, [libc::sighandler_t; SIGNALS.len()])> =
    Mutex::new((0, [libc::SIG_DFL; SIGNALS.len()]));

const SIGNALS: [i32; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

extern "C" fn on_signal(signal: i32) {
    let repeated = PENDING.swap(signal, Ordering::SeqCst) != 0;
    kill_groups();
    // A child being spawned holds no slot yet. The last `spawn` call to finish ends agt.
    // A second signal ends agt at once, in case that call hangs.
    if repeated || SPAWNING.load(Ordering::SeqCst) == 0 {
        die(signal);
    }
}

/// Kills every watched group. Async-signal-safe.
fn kill_groups() {
    for slot in &GROUPS {
        let group = slot.load(Ordering::SeqCst);
        if group > 0 {
            // SAFETY: `kill` is async-signal-safe and takes plain integers. A negative pid
            // signals the process group the watched child leads.
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    }
}

/// Ends agt as `signal` would have. Async-signal-safe.
fn die(signal: i32) {
    // SAFETY: `signal` and `raise` are async-signal-safe and take plain integers.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

/// While alive, SIGINT, SIGTERM and SIGHUP, unless agt ignores them, kill the group its child
/// leads and then end agt as the signal would have.
pub struct Watch {
    slot: &'static AtomicI32,
    _handlers: Handlers,
}

/// Spawns `command` as the leader of its own process group, and watches that group while a
/// slot is free. A signal that arrives while the child starts kills it.
pub fn spawn(command: &mut Command) -> io::Result<(Child, Option<Watch>)> {
    let handlers = Handlers::install();
    SPAWNING.fetch_add(1, Ordering::SeqCst);
    let child = if PENDING.load(Ordering::SeqCst) == 0 {
        command.process_group(0).spawn()
    } else {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "agt is stopping on a signal",
        ))
    };
    let watch = match (&child, handlers) {
        (Ok(child), Some(handlers)) => claim(child.id()).map(|slot| Watch {
            slot,
            _handlers: handlers,
        }),
        _ => None,
    };
    let last = SPAWNING.fetch_sub(1, Ordering::SeqCst) == 1;
    let signal = PENDING.load(Ordering::SeqCst);
    if signal != 0
        && watch.is_none()
        && let Ok(child) = &child
        && let Ok(group) = i32::try_from(child.id())
    {
        // SAFETY: the unwatched child leads this group, so only its descendants are signalled.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    if last && signal != 0 {
        kill_groups();
        die(signal);
    }
    child.map(|child| (child, watch))
}

/// A free slot, now holding the group `pid` leads.
fn claim(pid: u32) -> Option<&'static AtomicI32> {
    let group = i32::try_from(pid).ok()?;
    GROUPS.iter().find(|slot| {
        slot.compare_exchange(0, group, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    })
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.slot.store(0, Ordering::SeqCst);
    }
}

/// Keeps the signal handlers installed. Dropping the last one alive restores the handlers agt
/// had.
struct Handlers;

impl Handlers {
    fn install() -> Option<Handlers> {
        let mut installed = INSTALLED.lock().ok()?;
        if installed.0 == 0 {
            let handler = on_signal as extern "C" fn(i32) as libc::sighandler_t;
            for (previous, signal) in installed.1.iter_mut().zip(SIGNALS) {
                // A signal agt was started to ignore (`nohup`, a background job) stays ignored.
                if ignored(signal) {
                    *previous = libc::SIG_IGN;
                    continue;
                }
                // SAFETY: the handler only calls async-signal-safe functions and reads atomics.
                *previous = unsafe { libc::signal(signal, handler) };
            }
        }
        installed.0 += 1;
        Some(Handlers)
    }
}

/// Whether `signal` is ignored now, read without changing it.
fn ignored(signal: i32) -> bool {
    // SAFETY: a zeroed `sigaction` is a valid output buffer, and a null new action only reads.
    unsafe {
        let mut current: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signal, std::ptr::null(), &mut current) == 0
            && current.sa_sigaction == libc::SIG_IGN
    }
}

impl Drop for Handlers {
    fn drop(&mut self) {
        // A poisoned lock still holds the count and the handlers to put back.
        let mut installed = INSTALLED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        installed.0 -= 1;
        if installed.0 > 0 {
            return;
        }
        for (handler, signal) in installed.1.iter().zip(SIGNALS) {
            // SAFETY: puts back what `signal` returned for this signal.
            unsafe { libc::signal(signal, *handler) };
        }
    }
}
