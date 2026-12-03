//! The start and the signals of child programs: each one leads a new session, so a signal reaches its whole process
//! group.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use rquickjs::FromJs;
use rustix::process::{Pid, Signal, kill_process_group};
use tokio::process::{Child, ChildStderr, ChildStdout, Command};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// The time between SIGTERM and SIGKILL when a process group stops.
pub const GRACE: Duration = Duration::from_secs(2);

/// The wait between two checks for a process that remains in a stopping group.
const GROUP_POLL: Duration = Duration::from_millis(20);

/// The home folder for a child when the inherited `HOME` is missing or empty: the home folder of the user in the
/// system user database. A service or a container can start the process without `HOME`, and many tools need it.
pub fn recovered_home(inherited: Option<&OsStr>) -> Option<PathBuf> {
    match inherited {
        Some(home) if !home.is_empty() => None,
        _ => std::env::home_dir().filter(|home| home.is_absolute()),
    }
}

/// The shell that runs each command: bash when it exists, else sh.
pub fn shell() -> &'static Path {
    let bash = Path::new("/bin/bash");
    if bash.exists() { bash } else { Path::new("/bin/sh") }
}

/// Make the child of `command` lead a new session with no controlling terminal, so a prompt such as the password of
/// `ssh` fails at once instead of a read of the terminal of the process. The new session is a new process group too.
#[expect(
    unsafe_code,
    reason = "the hook runs between fork and exec, where only async-signal-safe calls are sound"
)]
pub fn new_session(command: &mut Command) {
    // SAFETY: the hook makes one system call, `setsid`, which POSIX lists as async-signal-safe, and it allocates nothing.
    unsafe {
        command.pre_exec(|| match rustix::process::setsid() {
            Ok(_) => Ok(()),
            Err(error) => Err(error.into()),
        });
    }
}

/// A program that a script starts, with its arguments and without a shell.
#[derive(Debug, FromJs)]
#[qjs(rename_all = "camelCase")]
pub(crate) struct Program {
    /// The program: a name that the `PATH` finds, or a path.
    pub(crate) command: String,
    pub(crate) args: Vec<String>,
    /// The folder of the program. Without it, the program runs in the working folder of the process.
    pub(crate) cwd: Option<String>,
    /// The environment variables beside the environment of the process, or in place of it with `clear_env`.
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) clear_env: bool,
    /// Whether the runtime pipes stdout, and stderr. A stream without a pipe goes to the null device.
    pub(crate) stdout: bool,
    pub(crate) stderr: bool,
}

/// How a program ended.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ProgramStatus {
    /// The exit code, or 128 and the number of the signal that ended the program.
    pub(crate) code: i32,
    /// The name of the signal that ended the program, such as `SIGTERM`.
    pub(crate) signal: Option<&'static str>,
}

/// The status of a spawned program, or the failure of its wait. `None` until the leader exits.
pub(crate) type SpawnedStatus = Option<Result<ProgramStatus, String>>;

/// A spawned program: its process group, which has the id of the program, its output pipes, its status, and its stop.
#[derive(Debug)]
pub(crate) struct Spawned {
    pub(crate) group: Pid,
    pub(crate) stdout: Option<ChildStdout>,
    pub(crate) stderr: Option<ChildStderr>,
    pub(crate) status: watch::Receiver<SpawnedStatus>,
    /// A cancel before the exit stops the process group: SIGTERM, then SIGKILL after a grace.
    pub(crate) stop: CancellationToken,
}

/// The process group that a child leads.
///
/// # Errors
///
/// Returns an error when the child has no process id.
pub fn group_of(child: &Child) -> io::Result<Pid> {
    child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(Pid::from_raw)
        .ok_or_else(|| io::Error::other("the child has no process id"))
}

/// Send `signal` to `group`. A group with no process left counts as done.
///
/// # Errors
///
/// Returns the error of the signal, other than a group with no process left.
pub fn signal_group(group: Pid, signal: Signal) -> io::Result<()> {
    match kill_process_group(group, signal) {
        Ok(()) => Ok(()),
        Err(error) if error == rustix::io::Errno::SRCH => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Stop `group`: SIGTERM, then SIGKILL to each process that remains after the grace. The grace covers every process of
/// the group, not only the leader `child`. Answer the status of the leader.
///
/// # Errors
///
/// Returns the error of a signal or of the wait for the leader.
pub async fn stop_group(group: Pid, child: &mut Child) -> io::Result<ExitStatus> {
    signal_group(group, Signal::TERM)?;
    let deadline = tokio::time::Instant::now() + GRACE;
    let Ok(status) = tokio::time::timeout_at(deadline, child.wait()).await else {
        signal_group(group, Signal::KILL)?;
        return child.wait().await;
    };
    // The wait reaped the leader, so a check finds only the other processes. They get the rest of the grace.
    while group_has_processes(group) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(GROUP_POLL).await;
    }
    kill_rest_of_group(group);
    status
}

/// Kill each process that remains in `group` after the wait reaped its leader. macOS can refuse this kill with `EPERM`
/// although no process of the group remains, so a refusal is no failure: a process that the kill misses ends by itself.
pub fn kill_rest_of_group(group: Pid) {
    // A refused kill leaves nothing that the caller can do.
    _ = signal_group(group, Signal::KILL);
}

/// Whether `group` still holds a process. Only `ESRCH` says that it holds none. A refused check, for example of a
/// process that changed its user, still counts as a process, so the kill after the grace comes.
pub(crate) fn group_has_processes(group: Pid) -> bool {
    rustix::process::test_kill_process_group(group) != Err(rustix::io::Errno::SRCH)
}

/// Start `program` in a new session, and give its pipes. The start blocks this thread until the child calls exec, as
/// the spawn of Deno does. A task waits for the exit of the leader.
pub(crate) fn spawn_program(program: &Program) -> Result<Spawned, String> {
    let piped = |keep: bool| if keep { Stdio::piped() } else { Stdio::null() };
    let mut command = Command::new(&program.command);
    command
        .args(&program.args)
        .stdin(Stdio::null())
        .stdout(piped(program.stdout))
        .stderr(piped(program.stderr));
    if let Some(cwd) = &program.cwd {
        command.current_dir(cwd);
    }
    if program.clear_env {
        command.env_clear();
    } else if let Some(home) = recovered_home(std::env::var_os("HOME").as_deref()) {
        command.env("HOME", home);
    }
    command.envs(&program.env);
    new_session(&mut command);
    let mut child = command
        .spawn()
        .map_err(|error| format!("{} did not start: {error}", program.command))?;
    // The command keeps copies of the pipe write ends, so a read sees the end only after this drop.
    drop(command);
    let group = group_of(&child).map_err(|error| error.to_string())?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (sender, status) = watch::channel(None);
    let stop = CancellationToken::new();
    let stopped = stop.clone();
    tokio::task::spawn_local(async move {
        let status = tokio::select! {
            status = child.wait() => status,
            () = stopped.cancelled() => stop_group(group, &mut child).await,
        };
        // No receiver is left when the runtime ended first.
        _ = sender.send(Some(status.map(status_of).map_err(|error| error.to_string())));
    });
    Ok(Spawned {
        group,
        stdout,
        stderr,
        status,
        stop,
    })
}

/// The status of a reaped leader: its exit code, or 128 and the number of its signal. A reaped process has one of them.
fn status_of(status: ExitStatus) -> ProgramStatus {
    let signal = std::os::unix::process::ExitStatusExt::signal(&status);
    ProgramStatus {
        code: status.code().unwrap_or_else(|| 128 + signal.unwrap_or_default()),
        signal: signal.and_then(signal_name),
    }
}

/// The signals that a program can get, with the names of Deno.
const SIGNALS: [(Signal, &str); 29] = [
    (Signal::HUP, "SIGHUP"),
    (Signal::INT, "SIGINT"),
    (Signal::QUIT, "SIGQUIT"),
    (Signal::ILL, "SIGILL"),
    (Signal::TRAP, "SIGTRAP"),
    (Signal::ABORT, "SIGABRT"),
    (Signal::BUS, "SIGBUS"),
    (Signal::FPE, "SIGFPE"),
    (Signal::KILL, "SIGKILL"),
    (Signal::USR1, "SIGUSR1"),
    (Signal::SEGV, "SIGSEGV"),
    (Signal::USR2, "SIGUSR2"),
    (Signal::PIPE, "SIGPIPE"),
    (Signal::ALARM, "SIGALRM"),
    (Signal::TERM, "SIGTERM"),
    (Signal::CHILD, "SIGCHLD"),
    (Signal::CONT, "SIGCONT"),
    (Signal::STOP, "SIGSTOP"),
    (Signal::TSTP, "SIGTSTP"),
    (Signal::TTIN, "SIGTTIN"),
    (Signal::TTOU, "SIGTTOU"),
    (Signal::URG, "SIGURG"),
    (Signal::XCPU, "SIGXCPU"),
    (Signal::XFSZ, "SIGXFSZ"),
    (Signal::VTALARM, "SIGVTALRM"),
    (Signal::PROF, "SIGPROF"),
    (Signal::WINCH, "SIGWINCH"),
    (Signal::IO, "SIGIO"),
    (Signal::SYS, "SIGSYS"),
];

/// The name of the signal with the number `number` on this system, as Deno names it.
fn signal_name(number: i32) -> Option<&'static str> {
    SIGNALS
        .iter()
        .find(|(signal, _)| signal.as_raw() == number)
        .map(|(_, name)| *name)
}

/// The signal with the Deno name `name`, such as `SIGTERM`.
pub(crate) fn signal_of(name: &str) -> Option<Signal> {
    SIGNALS
        .iter()
        .find(|(_, known)| *known == name)
        .map(|(signal, _)| *signal)
}
