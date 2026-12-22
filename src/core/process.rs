use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Captured {
    pub output: Output,
    // Callers decide whether the command's failure takes precedence over an input error.
    pub input: io::Result<()>,
}

/// Captures both streams while writing input concurrently. A deadline also bounds inherited
/// pipes and kills the process group on failure, including children of an exited command.
/// With `AGT_TRACE` set, each call logs its command line and duration to stderr.
pub fn output(
    command: &mut Command,
    input: Option<&[u8]>,
    deadline: Option<Instant>,
) -> io::Result<Captured> {
    if !super::env::flag(TRACE) {
        return capture(command, input, deadline);
    }
    let started = Instant::now();
    let result = capture(command, input, deadline);
    let ended = match &result {
        Ok(captured) => captured.output.status.to_string(),
        Err(error) => error.to_string(),
    };
    eprintln!(
        "agt: trace: {} ({}ms, {ended})",
        command_line(command),
        started.elapsed().as_millis()
    );
    result
}

/// The environment variable that turns on [`output`]'s trace lines.
const TRACE: &str = "AGT_TRACE";

/// The longest argument a trace line shows whole; a body or a query is cut.
const TRACE_ARG_CHARS: usize = 60;

fn command_line(command: &Command) -> String {
    std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|part| {
            let text = part.to_string_lossy();
            match text.char_indices().nth(TRACE_ARG_CHARS) {
                Some((end, _)) => format!("{}...", &text[..end]),
                None => text.into_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn capture(
    command: &mut Command,
    input: Option<&[u8]>,
    deadline: Option<Instant>,
) -> io::Result<Captured> {
    if deadline.is_some_and(|end| Instant::now() >= end) {
        return Err(timeout());
    }
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (mut child, _watch) = if deadline.is_some() {
        super::group::spawn(command)?
    } else {
        (command.spawn()?, None)
    };
    let input = input.map(|bytes| {
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let bytes = bytes.to_vec();
        worker(move || match stdin.write_all(&bytes) {
            Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
            result => result,
        })
    });
    let stdout = reader(child.stdout.take().expect("stdout is piped"));
    let stderr = reader(child.stderr.take().expect("stderr is piped"));
    let result = collect(&mut child, input, stdout, stderr, deadline);
    finish(&mut child, result, deadline.is_some())
}

fn finish<T>(child: &mut Child, result: io::Result<T>, group: bool) -> io::Result<T> {
    if result.is_err() {
        if group && let Ok(pid) = i32::try_from(child.id()) {
            // SAFETY: the child leads this group, so only its descendants receive the signal.
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

/// Runs a user-supplied command to completion with no deadline and returns its exit status. The
/// caller sets the output streams and everything else; stdin is null, or a pipe that receives
/// `input` when there is some (a command that exits without reading it is not an error).
pub fn status(command: &mut Command, input: Option<&[u8]>) -> io::Result<ExitStatus> {
    command.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = command.spawn()?;
    if let Some(bytes) = input
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(bytes);
    }
    child.wait()
}

/// Runs a check with the caller's output streams and kills its group if the deadline passes.
pub fn status_until(command: &mut Command, deadline: Instant) -> io::Result<ExitStatus> {
    if Instant::now() >= deadline {
        return Err(timeout());
    }
    command.stdin(Stdio::null());
    let (mut child, _watch) = super::group::spawn(command)?;
    let result = wait(&mut child, Some(deadline));
    finish(&mut child, result, true)
}

/// The longest `--timeout` or `--interval` in seconds (one year), so a deadline never overflows an `Instant`.
pub const MAX_WAIT_SECS: u64 = 31_536_000;

/// What `poll_until` ended with.
pub enum Polled<T> {
    Done(T),
    TimedOut,
}

/// Calls `attempt` with the deadline until it returns `Some`, sleeping `interval` between calls
/// but never past `timeout` from now. `attempt` MUST finish by the deadline it is given.
pub fn poll_until<T, E>(
    timeout: Duration,
    interval: Duration,
    mut attempt: impl FnMut(Instant) -> Result<Option<T>, E>,
) -> Result<Polled<T>, E> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = attempt(deadline)? {
            return Ok(Polled::Done(value));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(Polled::TimedOut);
        }
        std::thread::sleep(interval.min(remaining));
    }
}

/// The first pause between checks that a child exited is 50 microseconds. It doubles up to
/// [`LONGEST_POLL`], 5 ms.
const FIRST_POLL: Duration = Duration::from_micros(50);
const LONGEST_POLL: Duration = Duration::from_millis(5);

fn wait(child: &mut Child, deadline: Option<Instant>) -> io::Result<ExitStatus> {
    let Some(end) = deadline else {
        return child.wait();
    };
    poll_exit(end, || child.try_wait(), std::thread::sleep)
}

/// Calls `probe` until it returns `Some`, pausing through `sleep` on the backoff schedule and
/// never past `end`.
fn poll_exit<T>(
    end: Instant,
    mut probe: impl FnMut() -> io::Result<Option<T>>,
    mut sleep: impl FnMut(Duration),
) -> io::Result<T> {
    let mut pause = FIRST_POLL;
    loop {
        let remaining = end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(timeout());
        }
        if let Some(status) = probe()? {
            return Ok(status);
        }
        sleep(pause.min(remaining));
        pause = (pause * 2).min(LONGEST_POLL);
    }
}

fn collect(
    child: &mut Child,
    input: Option<Receiver<io::Result<()>>>,
    stdout: Receiver<io::Result<Vec<u8>>>,
    stderr: Receiver<io::Result<Vec<u8>>>,
    deadline: Option<Instant>,
) -> io::Result<Captured> {
    // A command's streams end when it exits, so waiting for them first costs no polling. The
    // wait for its exit status is short. A child that closes them and keeps running still ends at
    // the deadline. So does a descendant that holds them open.
    let stdout = receive(stdout, deadline)??;
    let stderr = receive(stderr, deadline)??;
    let status = wait(child, deadline)?;
    Ok(Captured {
        output: Output {
            status,
            stdout,
            stderr,
        },
        input: input
            .map(|input| receive(input, deadline))
            .transpose()?
            .unwrap_or(Ok(())),
    })
}

/// Copies both piped streams of `child` to stderr and `log` until it exits, then for at most
/// `grace` longer: a descendant that outlives the child holds the pipes open. The second result
/// is the error of a stream that could not be read.
pub fn tee(
    child: &mut Child,
    log: File,
    grace: Duration,
) -> io::Result<(ExitStatus, io::Result<()>)> {
    let log = Arc::new(Mutex::new(log));
    let streams = [
        child.stdout.take().map(|out| copier(out, &log)),
        child.stderr.take().map(|err| copier(err, &log)),
    ];
    let status = child.wait()?;
    let end = Instant::now() + grace;
    let copied =
        streams
            .into_iter()
            .flatten()
            .try_for_each(|stream| match receive(stream, Some(end)) {
                Err(error) if error.kind() == ErrorKind::TimedOut => Ok(()),
                result => result?,
            });
    Ok((status, copied))
}

fn copier(
    mut from: impl Read + Send + 'static,
    log: &Arc<Mutex<File>>,
) -> Receiver<io::Result<()>> {
    let log = Arc::clone(log);
    worker(move || {
        let mut buffer = [0u8; 8192];
        loop {
            let read = from.read(&mut buffer)?;
            if read == 0 {
                return Ok(());
            }
            let chunk = &buffer[..read];
            let _ = io::stderr().lock().write_all(chunk);
            if let Ok(mut log) = log.lock() {
                let _ = log.write_all(chunk);
            }
        }
    })
}

/// The status a shell reports: the exit code, or 128 plus the signal that ended the command.
pub fn shell_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(1)
}

fn worker<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(run());
    });
    receive
}

fn reader(mut pipe: impl Read + Send + 'static) -> Receiver<io::Result<Vec<u8>>> {
    worker(move || {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes).map(|_| bytes)
    })
}

fn receive<T>(receiver: Receiver<T>, deadline: Option<Instant>) -> io::Result<T> {
    match deadline {
        Some(end) => receiver
            .recv_timeout(end.saturating_duration_since(Instant::now()))
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => timeout(),
                RecvTimeoutError::Disconnected => {
                    io::Error::other("subprocess I/O worker panicked")
                }
            }),
        None => receiver
            .recv()
            .map_err(|_| io::Error::other("subprocess I/O worker panicked")),
    }
}

fn timeout() -> io::Error {
    io::Error::new(ErrorKind::TimedOut, "subprocess deadline exceeded")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::core::testing::Sandbox;

    #[test]
    fn input_and_output_larger_than_pipes_do_not_deadlock() {
        let root = Sandbox::with_repo();
        let input = vec![b'i'; 256 * 1024];
        let mut command = root.command("sh");
        command.args([
            "-c",
            "dd if=/dev/zero bs=65536 count=4 2>/dev/null; cat; printf error >&2",
        ]);
        let captured = output(&mut command, Some(&input), None).unwrap();
        captured.input.unwrap();
        assert!(captured.output.status.success());
        assert_eq!(captured.output.stdout.len(), 512 * 1024);
        assert_eq!(&captured.output.stdout[256 * 1024..], input);
        assert_eq!(captured.output.stderr, b"error");
    }

    #[test]
    fn a_child_exiting_before_reading_input_keeps_its_exit_status() {
        let root = Sandbox::with_repo();
        let mut command = root.command("sh");
        command.args(["-c", "printf refused >&2; exit 7"]);
        let captured = output(&mut command, Some(&vec![b'x'; 256 * 1024]), None).unwrap();
        captured.input.unwrap();
        assert_eq!(captured.output.status.code(), Some(7));
        assert_eq!(captured.output.stderr, b"refused");
    }

    #[test]
    fn a_wait_under_a_deadline_checks_at_once_then_backs_off_from_microseconds() {
        let pauses_until_exit = |running_probes: usize| {
            let mut left = running_probes;
            let mut pauses = Vec::new();
            poll_exit(
                Instant::now() + Duration::from_secs(30),
                || match left.checked_sub(1) {
                    Some(fewer) => {
                        left = fewer;
                        Ok(None)
                    }
                    None => Ok(Some(())),
                },
                |pause| pauses.push(pause.as_micros()),
            )
            .unwrap();
            pauses
        };
        assert_eq!(pauses_until_exit(0), []);
        assert_eq!(
            pauses_until_exit(9),
            [50, 100, 200, 400, 800, 1600, 3200, 5000, 5000]
        );
    }

    #[test]
    fn deadlines_cover_inherited_pipes_and_expired_commands_never_start() {
        let root = Sandbox::with_repo();
        let mut expired = root.command("sh");
        expired.args(["-c", "touch should-not-exist"]);
        let error = output(&mut expired, None, Some(Instant::now()))
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(!root.path().join("repo/should-not-exist").exists());

        let mut held = root.command("sh");
        held.args(["-c", "sleep 60 & printf '%s' \"$!\" > child.pid"]);
        let started = Instant::now();
        let error = output(&mut held, None, Some(started + Duration::from_millis(400)))
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(10));
        let pid = fs::read_to_string(root.path().join("repo/child.pid"))
            .unwrap()
            .parse()
            .unwrap();
        for _ in 0..100 {
            if crate::core::agents::read(pid).is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("child {pid} survived the deadline");
    }
}
