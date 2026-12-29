//! The `yuke` program. It has four modes: the terminal interface (no mode flag), the protocol server (`--rpc`), the
//! bridge to such a server (`--rpc --connect`), and one task with no view (`-p`). `--connect` alone runs the terminal
//! interface with the sessions of a server. `--rpc` serves stdin and stdout, and `--rpc --listen` serves a Unix socket.
//! The bridge joins stdin and stdout to such a socket. `-p` writes the answer to stdout, and the end of the turn picks
//! the exit status. `yuke login` logs in to a provider, and `yuke logout` removes its stored login or API key.
//! `yuke test` runs the plugin tests, `yuke plugin` manages the plugins of `config.json`, and `yuke update` installs
//! another release.

mod app;
mod auth;
mod config;
mod paths;
mod plugins;
mod print;
mod prompt;
mod providers;
mod rpc;
mod skills;
mod test_files;
#[cfg(test)]
mod testing;
mod tui;
mod update;

use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::{Parser, Subcommand};

use tokio::signal::unix::{SignalKind, signal};
use yuke_ai::oauth::PendingLogin;
use yuke_engine::{CancellationToken, TurnEnd};
use yuke_protocol::{CheckPluginsResult, LockedPlugin, PluginLog, PluginTarget, ReasoningSelection, SessionId};

use crate::app::{Machine, progress, say, warn};
use crate::paths::Paths;
use crate::plugins::{Failure, manager};
use crate::print::{Finished, SessionChoice, Task};
use crate::providers::Providers;
use tokio::sync::{mpsc, oneshot};
use yuke_js::Interrupt;

/// The user agent of each HTTP request of yuke.
const USER_AGENT: &str = concat!("yuke/", env!("YUKE_VERSION"));

/// The HTTP client of yuke. One client serves the whole process.
fn http_client() -> yuke_http::Client {
    // The check of the value runs at compile time.
    yuke_http::Client::new(const { yuke_http::http::HeaderValue::from_static(USER_AGENT) })
}

/// The longest wait of `yuke --rpc` for the client to read the last messages after the end of its input.
const DRAIN_LIMIT: Duration = Duration::from_secs(5);

/// The command line of `yuke`.
#[derive(Debug, Parser)]
#[command(
    name = "yuke",
    version = env!("YUKE_VERSION"),
    about = "A coding agent. Run one task with -p or serve the protocol with --rpc.",
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Run one task with PROMPT. Print the last answer, then exit.
    #[arg(short = 'p', long = "print", value_name = "PROMPT", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    prompt: Option<String>,

    /// Serve the yuke protocol on stdin and stdout.
    // Clap does not check `requires` beside a conflicting flag, so `--rpc` names each print flag.
    #[arg(long, conflicts_with_all = ["prompt", "json", "model", "reasoning", "resume", "continue_newest"])]
    rpc: bool,

    /// Serve the clients of a Unix socket, many at a time. A running turn outlives its client.
    #[arg(long, value_name = "unix://PATH", value_parser = socket_path, requires = "rpc", conflicts_with = "connect")]
    listen: Option<PathBuf>,

    /// Join the server of a Unix socket: the terminal interface with the sessions of that server, or stdin and stdout
    /// with --rpc.
    #[arg(long, value_name = "unix://PATH", value_parser = socket_path, conflicts_with = "prompt")]
    connect: Option<PathBuf>,

    /// Print one JSON object: the session id, the end of the turn, and the text of the last answer.
    #[arg(long, requires = "prompt")]
    json: bool,

    /// The model, as provider/model. A new session needs it. It needs --reasoning too, because the level of a saved
    /// session may not fit a new model.
    #[arg(long, value_name = "PROVIDER/MODEL", requires_all = ["prompt", "reasoning"])]
    model: Option<String>,

    /// The reasoning level: default, off, or an effort such as low or high. A new session needs it.
    #[arg(long, value_name = "LEVEL", requires = "prompt")]
    reasoning: Option<ReasoningSelection>,

    /// Resume the session with this id, in any folder.
    #[arg(short = 'r', long, value_name = "ID", conflicts_with = "continue_newest")]
    resume: Option<SessionId>,

    /// Continue the session of the current folder with the newest event.
    #[arg(short = 'c', long = "continue")]
    continue_newest: bool,
}

/// A command of `yuke`.
#[derive(Debug, Subcommand)]
enum Command {
    /// Log in to PROVIDER with a device code, and save the login in auth.json. A provider with an API key has no
    /// login: run /login in yuke, or set its environment variable.
    Login {
        /// The provider id, the first part of --model, such as xai-grok.
        provider: String,
    },
    /// Remove the login or API key that /login stored for PROVIDER from auth.json. A key in an environment variable
    /// stays. yuke revokes no token at the provider, and a running server keeps a token of credential/update.
    Logout {
        /// The provider id, the first part of --model, such as xai-grok.
        provider: String,
    },
    /// Run the tests of yuke:test in the *.test.ts files at PATHS, or below the current folder. Each test runs in its
    /// own app with a fake model.
    Test {
        /// Test files, or folders that hold them.
        paths: Vec<PathBuf>,
    },
    /// Manage the plugins of config.json. The commits of the Git plugins are in plugins.lock.
    Plugin {
        #[command(subcommand)]
        command: PluginCommand,
    },
    /// Install the newest release of the channel of this yuke, or the release VERSION, with the installer of
    /// yuke.sh. It works only for the yuke that the installer wrote at ~/.local/bin/yuke.
    #[command(visible_alias = "upgrade")]
    Update {
        /// The release to install, such as 0.1.0. It can be older than this yuke.
        #[arg(value_name = "VERSION", value_parser = update::version_argument, conflicts_with = "channel")]
        version: Option<String>,
        /// The channel to install from. The default is the channel of this yuke.
        #[arg(long, value_enum)]
        channel: Option<update::Channel>,
    },
}

/// A command of `yuke plugin`.
#[derive(Debug, Subcommand)]
enum PluginCommand {
    /// Show each plugin of config.json and its state: local, installed at a commit, not installed, or failed with the
    /// reason. It uses no network.
    List,
    /// Install the commits of plugins.lock, and lock each new Git plugin at the commit of its ref.
    Sync {
        /// Fail when plugins.lock does not match config.json, and never write plugins.lock.
        #[arg(long)]
        locked: bool,
    },
    /// Move Git plugins to the newest commit of their ref. It shows the log of each move and asks before it writes
    /// plugins.lock.
    #[command(group(clap::ArgGroup::new("plugins").required(true).args(["all", "names"])))]
    Update {
        /// Update every Git plugin.
        #[arg(long)]
        all: bool,
        /// The plugins to update, by the name of their plugin.json.
        #[arg(value_name = "NAME")]
        names: Vec<String>,
        /// Write plugins.lock with no question.
        #[arg(long)]
        yes: bool,
    },
    /// Add plugins of a Git repository to config.json, install them, and lock them at the commit of the ref. The
    /// comments of config.json stay.
    Add {
        /// The URL of the repository, as git takes it.
        url: String,
        /// The plugins to add, by the name of their plugin.json. A repository with one plugin needs no name.
        #[arg(value_name = "NAME")]
        names: Vec<String>,
        /// The branch, tag, or commit that an update follows. The default is the default branch.
        #[arg(long = "ref", value_name = "REF")]
        reference: Option<String>,
    },
    /// Remove a plugin from config.json and plugins.lock, by the name of its plugin.json. Its install stays on disk.
    Remove {
        /// The name of the plugin.
        name: String,
    },
}

/// What the program runs.
#[derive(Debug, PartialEq)]
enum Mode {
    /// The terminal interface. Its chat shows the session of `session`. With `server`, it joins the server of the Unix
    /// socket at that path.
    Tui {
        server: Option<PathBuf>,
        session: SessionChoice,
    },
    /// The protocol server on the Unix socket at `listen`, or else on stdin and stdout.
    Rpc { listen: Option<PathBuf> },
    /// The bridge from stdin and stdout to the server of the Unix socket at this path.
    Connect(PathBuf),
    /// One task with no view. `json` prints the `--json` report.
    Print { task: Task, json: bool },
}

/// The path of a `unix://PATH` value.
fn socket_path(value: &str) -> Result<PathBuf, String> {
    match value.strip_prefix("unix://") {
        // A command to resume the session works in each folder.
        Some(path) if !path.is_empty() => std::path::absolute(path).map_err(|error| error.to_string()),
        _ => Err("use unix://PATH".to_owned()),
    }
}

impl Cli {
    /// The mode that the flags name. A command runs in place of a mode.
    fn into_mode(self) -> Mode {
        if self.rpc {
            return match self.connect {
                Some(path) => Mode::Connect(path),
                None => Mode::Rpc { listen: self.listen },
            };
        }

        let session = match (self.resume, self.continue_newest) {
            (Some(id), _) => SessionChoice::Id(id),
            (None, true) => SessionChoice::Newest,
            (None, false) => SessionChoice::New,
        };
        let Some(prompt) = self.prompt else {
            return Mode::Tui {
                server: self.connect,
                session,
            };
        };

        let task = Task {
            prompt,
            model: self.model,
            reasoning: self.reasoning,
            session,
        };

        Mode::Print { task, json: self.json }
    }
}

fn main() -> ExitCode {
    // The JavaScript engine runs on the runtime of this thread, so the thread needs the stack of the engine.
    let thread = std::thread::Builder::new()
        .name("yuke".into())
        .stack_size(yuke_js::THREAD_STACK)
        .spawn(run);
    match thread.map(std::thread::JoinHandle::join) {
        Ok(Ok(code)) => code,
        Ok(Err(panic)) => std::panic::resume_unwind(panic),
        Err(error) => {
            warn(&format!("yuke could not start its thread: {error}"));
            ExitCode::FAILURE
        }
    }
}

fn run() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build_local(tokio::runtime::LocalOptions::default())
    {
        Ok(runtime) => runtime,
        Err(error) => {
            warn(&format!("yuke could not start its runtime: {error}"));
            return ExitCode::FAILURE;
        }
    };
    let code = runtime.block_on(async {
        let mut cli = Cli::parse();
        let ran = match cli.command.take() {
            Some(Command::Login { provider }) => login(&provider).await,
            Some(Command::Logout { provider }) => logout(&provider).await,
            Some(Command::Test { paths }) => test(paths),
            Some(Command::Plugin { command }) => plugin(command).await,
            Some(Command::Update { version, channel }) => {
                update::update(version, channel, home_folder().as_deref()).await
            }
            None => match cli.into_mode() {
                Mode::Tui { server, session } => run_tui(server, session).await,
                Mode::Rpc { listen } => serve_rpc(listen).await,
                Mode::Connect(path) => rpc::connect(&path, tokio::io::stdin(), tokio::io::stdout())
                    .await
                    .map(|()| ExitCode::SUCCESS),
                Mode::Print { task, json } => print_task(&task, json).await,
            },
        };
        ran.unwrap_or_else(|error| {
            warn(&error);
            ExitCode::FAILURE
        })
    });
    // A read of stdin blocks a thread that nothing can stop, and a normal shutdown waits for that thread.
    runtime.shutdown_background();
    code
}

/// Run `task`, write its answer or its `--json` report, and answer the exit status.
async fn print_task(task: &Task, json: bool) -> Result<ExitCode, String> {
    let (cancellation_token, interrupt) = (CancellationToken::new(), Interrupt::default());
    let ran = run_here(task, interrupt.clone(), cancellation_token.clone());
    match run_until_signal(ran, &cancellation_token, interrupt).await? {
        Signaled::Ended(finished, signal_number) => {
            let Some(finished) = finished? else {
                // Only a signal stops the plugin load.
                return Ok(signal_number.map_or(ExitCode::FAILURE, signal_exit));
            };
            write_output(&finished, json).map_err(|error| format!("yuke could not write the output: {error}"))?;
            if let TurnEnd::Failed { error } = &finished.end
                && !json
            {
                warn(error);
            }
            Ok(exit_code(&finished.end, signal_number))
        }
        Signaled::Stopped(number) => Ok(signal_exit(number)),
    }
}

/// Run the test files at `paths`, or below the current folder. Print each failure and a count, and fail when a test
/// fails.
fn test(paths: Vec<PathBuf>) -> Result<ExitCode, String> {
    let paths = if paths.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        paths
    };
    let files = test_files::collect(&paths)?;
    if files.is_empty() {
        return Err("no *.test.ts file found".to_owned());
    }
    let work = std::env::temp_dir().join(format!("yuke-test-{}", std::process::id()));
    std::fs::create_dir_all(&work).map_err(|error| format!("{}: {error}", work.display()))?;
    // A test runs until it ends. Ctrl+C stops a test that hangs.
    let summary = test_files::run(&files, &work, None, false);
    if let Err(error) = std::fs::remove_dir_all(&work) {
        warn(&format!("{}: {error}", work.display()));
    }
    let mut stdout = io::stdout().lock();
    write!(stdout, "{}", summary.failures)
        .and_then(|()| writeln!(stdout, "{} passed, {} failed", summary.passed, summary.failed))
        .map_err(|error| format!("yuke could not write the output: {error}"))?;
    Ok(if summary.failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The home folder of the user, when it is an absolute path.
fn home_folder() -> Option<PathBuf> {
    std::env::home_dir().filter(|home| home.is_absolute())
}

/// The folders of yuke that the environment names, and the home folder of the user.
fn environment_paths() -> Result<(Paths, Option<PathBuf>), String> {
    let home = home_folder();
    let paths = Paths::of(&|name| std::env::var_os(name), home.as_deref())?;
    Ok((paths, home))
}

/// Run the `yuke plugin` command `command`, and print its result.
async fn plugin(command: PluginCommand) -> Result<ExitCode, String> {
    let (paths, _) = environment_paths()?;
    match command {
        PluginCommand::List => say(&plugin_list(&paths)?)?,
        PluginCommand::Sync { locked } => {
            let synced = manager::sync(&paths, locked, &progress).await?;
            say(if synced.written {
                "Each Git plugin is installed, and plugins.lock is written. Run /reload in open sessions."
            } else {
                "Each Git plugin is installed at its locked commit."
            })?;
        }
        PluginCommand::Update { all, names, yes } => {
            // The question needs a terminal, so a run without one stops before any change.
            if !yes && !io::stdin().is_terminal() {
                return Err(
                    "update asks before it writes plugins.lock: run it in a terminal, or pass --yes".to_owned(),
                );
            }
            let target = if all {
                PluginTarget::All
            } else {
                PluginTarget::Names { names }
            };
            let CheckPluginsResult { changes, failed } = manager::check(&paths, &target, &progress).await?;
            for plugin in &failed {
                warn(&format!("plugin {}: {}", plugin.name, plugin.error));
            }
            let all_checked = failed.is_empty();
            // A plugin that was not checked fails the command, also when the update of the others goes on.
            let code = if all_checked {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
            if changes.is_empty() {
                say(if all_checked {
                    "Each plugin is at the newest commit of its ref."
                } else {
                    "The other plugins are at the newest commit of their ref."
                })?;
                return Ok(code);
            }
            for change in &changes {
                say(&format!(
                    "{}  {} → {}",
                    change.name,
                    short(&change.old),
                    short(&change.new)
                ))?;
                match &change.log {
                    PluginLog::Commits { commits } => commits.iter().try_for_each(|line| say(&format!("  {line}")))?,
                    PluginLog::Failed { error } => say(&format!("  no log: {error}"))?,
                }
            }
            let names: Vec<&str> = changes.iter().map(|change| change.name.as_str()).collect();
            let names = names.join(", ");
            if !yes && !confirm(&format!("Write the new commits of {names} to plugins.lock? [y/N] "))? {
                say("plugins.lock is unchanged.")?;
                return Ok(code);
            }
            let locked: Vec<LockedPlugin> = changes
                .into_iter()
                .map(|change| LockedPlugin {
                    source: change.source,
                    commit: change.new,
                })
                .collect();
            manager::apply(&paths, &locked).await?;
            say(&format!("Updated {names}. Run /reload in open sessions."))?;
            return Ok(code);
        }
        PluginCommand::Add { url, names, reference } => {
            for added in manager::add(&paths, &url, &names, reference.as_deref(), &progress).await? {
                say(&format!("Added {} at {}", added.name, short(&added.commit)))?;
            }
            say("Run /reload in open sessions.")?;
        }
        PluginCommand::Remove { name } => {
            manager::remove(&paths, &name).await?;
            say(&format!(
                "Removed {name}. Its files stay on disk. Run /reload in open sessions."
            ))?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The text of `yuke plugin list`: a table of the plugins of `config.json` with their states, the reason of each failure
/// below its row, and the command that installs a missing plugin.
fn plugin_list(paths: &Paths) -> Result<String, String> {
    let outcomes = manager::outcomes(paths)?;
    if outcomes.is_empty() {
        return Ok("config.json has no plugins. `yuke plugin add URL` adds one.".to_owned());
    }
    let states: Vec<String> = (outcomes.iter())
        .map(|outcome| match (&outcome.failure, &outcome.commit) {
            (Some(Failure::NotInstalled), _) => "not installed".to_owned(),
            (Some(Failure::Invalid(_)), _) => "failed".to_owned(),
            (None, Some(commit)) => format!("installed {}", short(commit)),
            (None, None) => "local".to_owned(),
        })
        .collect();
    let name = (outcomes.iter())
        .map(|outcome| outcome.label().len())
        .fold("NAME".len(), usize::max);
    let state = states.iter().map(String::len).fold("STATE".len(), usize::max);
    let mut lines = vec![format!("{:name$}  {:state$}  SOURCE", "NAME", "STATE")];
    for (outcome, words) in outcomes.iter().zip(&states) {
        lines.push(format!("{:name$}  {words:state$}  {}", outcome.label(), outcome.source));
        if let Some(Failure::Invalid(reason)) = &outcome.failure {
            lines.push(format!("{:name$}  {reason}", ""));
        }
    }
    if outcomes
        .iter()
        .any(|outcome| outcome.failure == Some(Failure::NotInstalled))
    {
        lines.push("`yuke plugin sync` installs the plugins that are not installed.".to_owned());
    }
    Ok(lines.join("\n"))
}

/// The first seven digits of `commit`.
fn short(commit: &str) -> &str {
    &commit[..7]
}

/// Ask `question` on the terminal. Gives whether the answer is yes.
fn confirm(question: &str) -> Result<bool, String> {
    let fail = |error: io::Error| format!("yuke could not ask the question: {error}");
    // The question goes to stderr, so the user sees it when stdout goes to a file.
    let mut stderr = io::stderr();
    write!(stderr, "{question}")
        .and_then(|()| stderr.flush())
        .map_err(fail)?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer).map_err(fail)?;
    Ok(matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}

/// Log in to the provider `id`.
async fn login(id: &str) -> Result<ExitCode, String> {
    let machine = machine(Interrupt::default())?;
    let providers = Providers::load(&machine.paths.config)?;
    let (provider, flow) = providers.login(id)?;
    let mut signals = Signals::new(Interrupt::default()).await?;
    let show = |pending: &PendingLogin| {
        warn(&format!(
            "open {} and confirm the code {} (enter it if the page asks)",
            pending.verification_url, pending.user_code
        ));
    };
    let logged_in = auth::login(id, flow, machine.paths.data.clone(), &*machine.exchange, show);
    tokio::select! {
        result = logged_in => {
            result.map_err(|error| error.to_string())?;
            warn(&format!("logged in to {}", provider.name));
            Ok(ExitCode::SUCCESS)
        }
        number = signals.next() => Ok(signal_exit(number)),
    }
}

/// Remove the stored login or API key of the provider `id` from `auth.json`. A running server keeps the token of
/// `credential/update` and finishes its logins.
async fn logout(id: &str) -> Result<ExitCode, String> {
    let machine = machine(Interrupt::default())?;
    let providers = Providers::load(&machine.paths.config)?;
    let provider = providers.get(id)?;
    auth::logout(id, machine.paths.data.clone())
        .await
        .map_err(|error| error.to_string())?;
    warn(&format!("logged out of {}", provider.name));
    Ok(ExitCode::SUCCESS)
}

/// Serve the protocol on the Unix socket at `listen`, or else on stdin and stdout. A signal ends each server, and the
/// end of stdin ends the server on stdin and stdout. A signal exits with 128 plus its number.
async fn serve_rpc(listen: Option<PathBuf>) -> Result<ExitCode, String> {
    run_to_exit(async |shutdown, interrupt| {
        let machine = machine(interrupt)?;
        let clients = match listen {
            Some(path) => rpc::Clients::Socket(rpc::Socket::bind(&path)?),
            None => rpc::Clients::One(rpc::Stream::new(tokio::io::stdin(), tokio::io::stdout())),
        };
        rpc::serve(machine, DRAIN_LIMIT, clients, shutdown.cancelled_owned()).await
    })
    .await
}

/// Run the terminal interface until a quit or a signal. Its chat shows the session of `session`.
async fn run_tui(server: Option<PathBuf>, session: SessionChoice) -> Result<ExitCode, String> {
    run_to_exit(async |shutdown, interrupt| tui::run(machine(interrupt)?, server, session, shutdown).await).await
}

/// Run `mode` until its end, and answer the exit status. The first signal cancels the token of `mode`, and a signal
/// exits with 128 plus its number. The interrupt stops the JavaScript on the thread of `mode`.
async fn run_to_exit(
    mode: impl AsyncFnOnce(CancellationToken, Interrupt) -> Result<(), String>,
) -> Result<ExitCode, String> {
    let (shutdown, interrupt) = (CancellationToken::new(), Interrupt::default());
    let ran = mode(shutdown.clone(), interrupt.clone());
    match run_until_signal(ran, &shutdown, interrupt).await? {
        Signaled::Ended(ended, signal_number) => {
            ended?;
            Ok(signal_number.map_or(ExitCode::SUCCESS, signal_exit))
        }
        Signaled::Stopped(number) => Ok(signal_exit(number)),
    }
}

/// Run `task` on this machine, in the current folder.
async fn run_here(
    task: &Task,
    interrupt: Interrupt,
    cancellation_token: CancellationToken,
) -> Result<Option<Finished>, String> {
    let machine = machine(interrupt)?;
    let cwd = std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .map_err(|error| format!("the current folder: {error}"))?;
    print::run(task, machine, &cwd, cancellation_token).await
}

/// The facts of this machine: its environment, its folders, and an HTTP transport.
fn machine(interrupt: Interrupt) -> Result<Machine, String> {
    let (paths, home) = environment_paths()?;
    let http = Arc::new(http_client());
    Ok(Machine {
        paths,
        home,
        variable: Box::new(|name| std::env::var_os(name)),
        transport: Arc::clone(&http) as Arc<dyn yuke_ai::transport::Transport>,
        exchange: Arc::clone(&http) as Arc<dyn yuke_ai::transport::Exchange>,
        http,
        interrupt,
        internal_imports: false,
        test: None,
    })
}

/// Write the answer, or the `--json` report, to stdout.
fn write_output(finished: &Finished, json: bool) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    if json {
        serde_json::to_writer(&mut stdout, finished)?;
        writeln!(stdout)?;
    } else if !finished.text.is_empty() {
        writeln!(stdout, "{}", finished.text)?;
    }
    stdout.flush()
}

/// The exit status of a turn that ended with `end`. A cancel by a signal exits with 128 plus its number.
fn exit_code(end: &TurnEnd, signal_number: Option<u8>) -> ExitCode {
    match (end, signal_number) {
        (TurnEnd::Completed { .. } | TurnEnd::Stopped, _) => ExitCode::SUCCESS,
        (TurnEnd::Cancelled, Some(number)) => signal_exit(number),
        (TurnEnd::Cancelled, None) | (TurnEnd::Failed { .. }, _) => ExitCode::FAILURE,
    }
}

/// The exit status after the signal `number`: `128 + number`, as the Unix shells give.
fn signal_exit(number: u8) -> ExitCode {
    ExitCode::from(128 + number)
}

/// The termination signals: SIGINT, SIGTERM, and SIGHUP. They replace the default exit for the rest of the process. A
/// thread of its own waits for them, because a loop in a plugin can hold the thread that runs the operation.
struct Signals {
    numbers: mpsc::UnboundedReceiver<u8>,
    interrupt: Interrupt,
}

/// The time that the operation has to take a signal before the interrupt stops the JavaScript of its thread.
const SIGNAL_WAIT: Duration = Duration::from_secs(1);

impl Signals {
    /// Start the handlers. `interrupt` stops the JavaScript on the thread that reads [`Signals::next`].
    async fn new(interrupt: Interrupt) -> Result<Self, String> {
        let (sender, numbers) = mpsc::unbounded_channel();
        let (started, start) = oneshot::channel();
        let armed = interrupt.clone();
        let failure = |error: io::Error| format!("the signal handlers did not start: {error}");
        std::thread::Builder::new()
            .name("yuke-signals".to_owned())
            .spawn(move || wait_for_signals(&sender, &armed, started))
            .map_err(failure)?;
        match start.await {
            Ok(started) => started.map_err(failure)?,
            Err(_) => return Err("the thread of the signal handlers ended at its start".to_owned()),
        }
        Ok(Self { numbers, interrupt })
    }

    /// Wait for the next signal, and answer its number.
    async fn next(&mut self) -> u8 {
        let Some(number) = self.numbers.recv().await else {
            // The thread ends only after this receiver.
            return std::future::pending().await;
        };
        self.interrupt.disarm();
        number
    }
}

/// Send the number of each signal to `numbers`, until its receiver drops.
fn wait_for_signals(
    numbers: &mpsc::UnboundedSender<u8>,
    interrupt: &Interrupt,
    started: oneshot::Sender<io::Result<()>>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_io().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            // The caller waits for the answer.
            _ = started.send(Err(error));
            return;
        }
    };
    runtime.block_on(async {
        let handlers = [
            (SignalKind::interrupt(), 2),
            (SignalKind::terminate(), 15),
            (SignalKind::hangup(), 1),
        ]
        .map(|(kind, number)| signal(kind).map(|handler| (handler, number)));
        let [mut first, mut second, mut third] = match handlers {
            [Ok(first), Ok(second), Ok(third)] => [first, second, third],
            [Err(error), ..] | [_, Err(error), _] | [.., Err(error)] => {
                _ = started.send(Err(error));
                return;
            }
        };
        _ = started.send(Ok(()));
        loop {
            let number = tokio::select! {
                _ = first.0.recv() => first.1,
                _ = second.0.recv() => second.1,
                _ = third.0.recv() => third.1,
                () = numbers.closed() => return,
            };
            // The arm comes first, because the receiver disarms it.
            interrupt.arm(SIGNAL_WAIT);
            _ = numbers.send(number);
        }
    });
}

/// How an operation under the termination signals ended.
#[derive(Debug)]
enum Signaled<T> {
    /// The operation ended with its output, after the signal of the number when there was one.
    Ended(T, Option<u8>),
    /// A second signal of the number stopped the operation before its end.
    Stopped(u8),
}

/// Run `operation` to its end. The first termination signal cancels `cancellation_token`, and `operation` still runs
/// to its end. A second signal drops `operation`: the user stops an end that does not come, such as a cleanup of a
/// plugin that waits forever. `interrupt` stops the JavaScript that keeps `operation` from the signal.
///
/// # Errors
///
/// Returns a text for the user when the signal handlers do not start.
async fn run_until_signal<T>(
    operation: impl Future<Output = T>,
    cancellation_token: &CancellationToken,
    interrupt: Interrupt,
) -> Result<Signaled<T>, String> {
    let mut signals = Signals::new(interrupt).await?;
    tokio::pin!(operation);
    let number = tokio::select! {
        output = &mut operation => return Ok(Signaled::Ended(output, None)),
        number = signals.next() => number,
    };
    cancellation_token.cancel();
    Ok(tokio::select! {
        output = operation => Signaled::Ended(output, Some(number)),
        again = signals.next() => Signaled::Stopped(again),
    })
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;
    use clap::error::ErrorKind;

    use super::*;

    fn parse(arguments: &[&str]) -> Result<Cli, ErrorKind> {
        Cli::try_parse_from(std::iter::once("yuke").chain(arguments.iter().copied())).map_err(|error| error.kind())
    }

    fn mode(arguments: &[&str]) -> Result<Mode, ErrorKind> {
        parse(arguments).map(Cli::into_mode)
    }

    #[tokio::test(flavor = "local")]
    async fn a_second_signal_stops_an_operation_that_does_not_end() {
        let cancellation_token = CancellationToken::new();
        let send = async {
            for _ in 0..2 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let pid = std::process::id().to_string();
                let sent = std::process::Command::new("kill").args(["-HUP", &pid]).status();
                assert!(sent.unwrap().success());
            }
        };

        let (ran, ()) = tokio::join!(
            run_until_signal(std::future::pending::<()>(), &cancellation_token, Interrupt::default()),
            send
        );

        assert!(matches!(ran, Ok(Signaled::Stopped(1))), "{ran:?}");
        assert!(cancellation_token.is_cancelled());
    }

    #[tokio::test(flavor = "local")]
    async fn a_signal_arms_the_interrupt_also_while_the_operation_blocks_its_thread() {
        let interrupt = Interrupt::default();
        let armed = interrupt.clone();
        let blocked = async move {
            let pid = std::process::id().to_string();
            let sent = std::process::Command::new("kill").args(["-HUP", &pid]).status();
            assert!(sent.unwrap().success());
            let start = std::time::Instant::now();
            while !armed.is_due() && start.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(10));
            }
            armed.is_due()
        };
        let cancellation_token = CancellationToken::new();

        let ran = run_until_signal(blocked, &cancellation_token, interrupt.clone()).await;

        assert!(matches!(ran, Ok(Signaled::Ended(true, _))), "{ran:?}");
    }

    #[test]
    fn the_command_line_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn no_mode_flag_starts_the_terminal_interface_and_rpc_starts_the_server() {
        assert_eq!(
            mode(&[]),
            Ok(Mode::Tui {
                server: None,
                session: SessionChoice::New
            })
        );
        assert_eq!(mode(&["--rpc"]), Ok(Mode::Rpc { listen: None }));
    }

    #[test]
    fn listen_and_connect_take_a_unix_path() {
        let path = PathBuf::from("/run/yuke.sock");
        assert_eq!(
            mode(&["--rpc", "--listen", "unix:///run/yuke.sock"]),
            Ok(Mode::Rpc {
                listen: Some(path.clone())
            })
        );
        assert_eq!(
            mode(&["--rpc", "--connect", "unix:///run/yuke.sock"]),
            Ok(Mode::Connect(path))
        );
        assert_eq!(
            mode(&["--connect", "unix:///run/yuke.sock", "-c"]),
            Ok(Mode::Tui {
                server: Some(PathBuf::from("/run/yuke.sock")),
                session: SessionChoice::Newest
            })
        );
        assert_eq!(
            mode(&["-p", "Hi.", "--connect", "unix:///run/yuke.sock"]),
            Err(ErrorKind::ArgumentConflict)
        );
        for flag in ["--listen", "--connect"] {
            assert_eq!(mode(&["--rpc", flag, "/a"]), Err(ErrorKind::ValueValidation), "{flag}");
            assert_eq!(
                mode(&["--rpc", flag, "unix://"]),
                Err(ErrorKind::ValueValidation),
                "{flag}"
            );
        }
    }

    #[test]
    fn print_takes_its_flags_into_the_task() {
        assert_eq!(
            mode(&["-p", "Hi.", "--json", "-c", "--model", "a/b", "--reasoning", "xhigh"]),
            Ok(Mode::Print {
                task: Task {
                    prompt: "Hi.".to_owned(),
                    model: Some("a/b".to_owned()),
                    reasoning: Some(ReasoningSelection::Effort(yuke_ai::Effort::Xhigh)),
                    session: SessionChoice::Newest,
                },
                json: true,
            })
        );
        let Ok(Mode::Print { task, .. }) = mode(&["-p", "Hi.", "--reasoning", "default"]) else {
            panic!("no print mode");
        };
        assert_eq!(task.reasoning, Some(ReasoningSelection::Default));
        assert_eq!(
            mode(&["-p", "Hi.", "--reasoning", "extreme"]),
            Err(ErrorKind::ValueValidation)
        );
    }

    #[test]
    fn a_model_needs_a_reasoning_level() {
        assert_eq!(
            mode(&["-p", "Hi.", "--model", "a/b"]),
            Err(ErrorKind::MissingRequiredArgument)
        );
    }

    #[test]
    fn upgrade_is_the_update_command() {
        let Ok(Cli {
            command: Some(Command::Update { version, channel }),
            ..
        }) = parse(&["upgrade", "v0.1.0"])
        else {
            panic!("no update command");
        };
        assert_eq!((version.as_deref(), channel), (Some("0.1.0"), None));
    }

    #[test]
    fn an_update_takes_a_version_or_a_channel_but_not_both() {
        assert_eq!(
            parse(&["update", "0.1.0", "--channel", "nightly"]).map(|_| ()),
            Err(ErrorKind::ArgumentConflict)
        );
    }

    #[test]
    fn continue_and_resume_choose_the_start_session_of_the_terminal_interface() {
        let id = SessionId::generate();
        assert_eq!(
            mode(&["-c"]),
            Ok(Mode::Tui {
                server: None,
                session: SessionChoice::Newest
            })
        );
        assert_eq!(
            mode(&["--resume", &id.to_string()]),
            Ok(Mode::Tui {
                server: None,
                session: SessionChoice::Id(id)
            })
        );
    }
}
