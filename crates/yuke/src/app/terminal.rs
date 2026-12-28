//! The thread of the terminal parts of the plugins. It has their JavaScript engine and the client that they reach the
//! server with, so the interface takes keys and draws while the server works. Only messages cross between the threads.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::thread::JoinHandle;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use yuke_engine::chain_text;
use yuke_js::{
    Display, DisplayInput, Error, Interrupt, Options, Plugin, PluginFailure, Processes, Report, Runtime, ServerLoad,
    ServerParts, Sessions,
};
use yuke_protocol::{NoticeLevel, NoticeParams};

use super::models::ServerOnly;
use super::{SOURCE, Shared, report};
use crate::rpc::local::{Client, ClientEnd};

/// What the terminal parts of the plugins need.
pub(crate) struct TerminalParts {
    /// The terminal interface. Each engine of a reload draws on its display.
    pub(crate) interface: yuke_js::Interface,
    /// The end of the client that they reach the server with.
    pub(crate) client: ClientEnd,
}

/// The handle of the thread. Its drop ends the thread without the cleanups of the plugins; [`Terminal::stop`] runs them.
pub(super) struct Terminal {
    commands: mpsc::UnboundedSender<Command>,
    thread: JoinHandle<()>,
    /// The tasks that report the faults and notices of each engine. They run here, with the observer.
    reporters: JoinSet<()>,
}

/// The settings of the engines that the app gives.
struct Settings {
    cache: PathBuf,
    http: Arc<yuke_http::Client>,
    internal_imports: bool,
}

/// What the app asks of the thread. The thread answers one after the other. A caller that stops its wait stops the work.
enum Command {
    /// Start an engine: the first one, or the next one of a reload.
    Start(oneshot::Sender<Result<mpsc::UnboundedReceiver<Report>, Error>>),
    /// Load the terminal parts into the engine that started last.
    Load(Vec<Plugin>, ServerParts, oneshot::Sender<Vec<PluginFailure>>),
    /// Start the frame loop, with the snapshot for its start event.
    Show(Option<String>),
    /// Use the next engine, and stop the one before it. The answer holds the texts of the failures.
    Replace(oneshot::Sender<Vec<String>>),
    /// Stop the next engine, which a dropped reload left.
    Discard(oneshot::Sender<Vec<String>>),
    /// Stop each engine, and end the thread.
    Stop(oneshot::Sender<Vec<String>>),
}

impl Terminal {
    /// Start the thread and its first engine. An error is a text for the user.
    pub(super) async fn start(shared: &Rc<Shared>, parts: TerminalParts) -> Result<Terminal, String> {
        let settings = Settings {
            cache: shared.machine.paths.cache.join("js"),
            // The thread has its own tokio runtime.
            http: Arc::new(shared.machine.http.separate()),
            internal_imports: shared.machine.internal_imports,
        };
        let (commands, received) = mpsc::unbounded_channel();
        let thread = std::thread::Builder::new()
            .name("yuke-terminal".to_owned())
            .stack_size(yuke_js::THREAD_STACK)
            .spawn(move || run(parts, settings, received))
            .map_err(|error| format!("the thread of the terminal interface did not start: {error}"))?;
        let mut terminal = Terminal {
            commands,
            thread,
            reporters: JoinSet::new(),
        };
        terminal
            .start_engine(shared)
            .await
            .map_err(|error| format!("the terminal interface did not start: {}", chain_text(&error)))?;
        Ok(terminal)
    }

    /// Start one more engine. The first engine draws at once, and a later one waits for [`Terminal::replace`].
    pub(super) async fn start_engine(&mut self, shared: &Rc<Shared>) -> Result<(), Error> {
        let reports = self.ask(Command::Start).await.unwrap_or(Err(Error::Stopped))?;
        // The reporters of the engines that stopped.
        while self.reporters.try_join_next().is_some() {}
        self.reporters
            .spawn_local(report(reports, Rc::clone(&shared.observer), None));
        Ok(())
    }

    /// Load the terminal parts of `plugins` into the engine that started last, after the server parts gave `load`. Add the
    /// failures to `load`.
    pub(super) async fn load(&self, plugins: &[Plugin], load: &mut ServerLoad) {
        let (plugins, parts) = (plugins.to_vec(), load.parts.clone());
        // The end of the thread asks the host to quit, so it needs no failure here.
        let failures = self.ask(|reply| Command::Load(plugins, parts, reply)).await;
        load.failures.extend(failures.unwrap_or_default());
    }

    pub(super) fn show(&self, snapshot: Option<String>) {
        // The thread ended, so it draws nothing.
        _ = self.commands.send(Command::Show(snapshot));
    }

    /// Use the engine that started last, and stop the one before it.
    pub(super) async fn replace(&self, shared: &Shared) {
        self.finish(shared, Command::Replace).await;
    }

    /// Stop the engine that a dropped reload started, when there is one.
    pub(super) async fn discard(&self, shared: &Shared) {
        self.finish(shared, Command::Discard).await;
    }

    /// Run the cleanups of the plugins, stop each engine, and end the thread.
    pub(super) async fn stop(mut self, shared: &Shared) {
        self.finish(shared, Command::Stop).await;
        // The stop of an engine ends its reports.
        while self.reporters.join_next().await.is_some() {}
        let thread = self.thread;
        let ended = tokio::task::spawn_blocking(move || thread.join()).await;
        if !matches!(ended, Ok(Ok(()))) {
            shared.warn("the thread of the terminal interface failed");
        }
    }

    /// Send `command`, wait for its end, and warn about each failure.
    async fn finish(&self, shared: &Shared, command: fn(oneshot::Sender<Vec<String>>) -> Command) {
        for failure in self.ask(command).await.unwrap_or_default() {
            shared.warn(&failure);
        }
    }

    /// Send the command that `command` makes, and wait for its answer. `None` when the thread ended.
    async fn ask<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command) -> Option<T> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(command(reply)).ok()?;
        answer.await.ok()
    }
}

/// The engines of the thread.
#[derive(Default)]
struct Engines {
    current: Option<Runtime>,
    /// The engine that a reload starts, or the one that it replaced and that did not stop yet.
    other: Option<Runtime>,
}

/// Ends the interface when the thread panics. No one else would draw or take the keys of a quit.
struct EndOnPanic(Arc<Display>);

impl Drop for EndOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.send(DisplayInput::Notice(NoticeParams {
                session_id: None,
                level: NoticeLevel::Error,
                source: SOURCE.to_owned(),
                text: "The terminal interface failed. This is a bug of yuke.".to_owned(),
            }));
            self.0.quit(None);
        }
    }
}

/// Run the thread until [`Command::Stop`], or until the drop of the handle.
fn run(parts: TerminalParts, settings: Settings, commands: mpsc::UnboundedReceiver<Command>) {
    let _end = EndOnPanic(Arc::clone(&parts.interface.display));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build_local(tokio::runtime::LocalOptions::default());
    // The drop of `commands` tells the app that the thread did not start.
    let Ok(runtime) = runtime else { return };
    runtime.block_on(serve(parts, settings, commands));
    // A read of the clipboard or of a file can block a thread for long, and the quit must not wait for it.
    runtime.shutdown_background();
}

async fn serve(parts: TerminalParts, settings: Settings, mut commands: mpsc::UnboundedReceiver<Command>) {
    let TerminalParts { interface, client } = parts;
    let options = Options {
        cache: settings.cache,
        // No command runs here, so nothing uses the folder.
        processes: Rc::new(Processes::without_jobs(PathBuf::new())),
        models: Rc::new(ServerOnly),
        // The engine has no way to the server but its client.
        sessions: Client::start(client) as Rc<dyn Sessions>,
        client: None,
        // The host waits for this thread only at the end, so its quit needs no interrupt here.
        interrupt: Interrupt::default(),
        http: settings.http,
        interface: Some(interface),
        internal_imports: settings.internal_imports,
        test_host: None,
    };
    let mut engines = Engines::default();
    while let Some(command) = commands.recv().await {
        match command {
            Command::Start(reply) => answer(reply, engines.start(options.clone())).await,
            Command::Load(plugins, parts, reply) => answer(reply, engines.load(&plugins, &parts)).await,
            Command::Show(snapshot) => {
                if let Some(current) = &mut engines.current {
                    current.show(snapshot);
                }
            }
            Command::Replace(reply) => {
                if engines.other.is_some() {
                    std::mem::swap(&mut engines.current, &mut engines.other);
                }
                answer(reply, engines.stop_other()).await;
            }
            Command::Discard(reply) => answer(reply, engines.stop_other()).await,
            Command::Stop(reply) => {
                let mut failures = engines.stop_other().await;
                std::mem::swap(&mut engines.current, &mut engines.other);
                failures.extend(engines.stop_other().await);
                // The app stopped its wait.
                _ = reply.send(failures);
                return;
            }
        }
    }
}

/// Run `work`, and give its result to `reply`. The end of the wait drops the work.
async fn answer<T>(mut reply: oneshot::Sender<T>, work: impl Future<Output = T>) {
    tokio::select! {
        result = work => {
            // The app stopped its wait.
            _ = reply.send(result);
        }
        () = reply.closed() => {}
    }
}

impl Engines {
    async fn start(&mut self, options: Options) -> Result<mpsc::UnboundedReceiver<Report>, Error> {
        let (runtime, reports) = Runtime::start(options).await?;
        let imported = runtime.import("yuke:internal/tui").await;
        let slot = match self.current {
            None => &mut self.current,
            Some(_) => &mut self.other,
        };
        if let Err(error) = imported {
            // The engine has no plugin, so its stop runs no cleanup.
            _ = runtime.shutdown().await;
            return Err(error);
        }
        *slot = Some(runtime);
        Ok(reports)
    }

    async fn load(&self, plugins: &[Plugin], parts: &ServerParts) -> Vec<PluginFailure> {
        match self.other.as_ref().or(self.current.as_ref()) {
            Some(runtime) => runtime.handle().load_tui_parts(plugins, parts).await,
            None => Vec::new(),
        }
    }

    /// Run the cleanups of the plugins of [`Engines::other`], and stop it. Give the texts of the failures.
    async fn stop_other(&mut self) -> Vec<String> {
        let mut failures = Vec::new();
        if let Some(other) = &self.other
            && let Err(error) = other.close_plugins().await
        {
            // A drop during the cleanups keeps the engine, and a later stop waits for the same cleanups.
            failures.push(chain_text(&error));
        }
        if let Some(other) = self.other.take()
            && let Err(error) = other.shutdown().await
        {
            failures.push(chain_text(&error));
        }
        failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yuke_js::DisplayRequest;
    use yuke_term::{Capabilities, Size};

    #[test]
    fn a_panic_of_the_thread_quits_the_interface_with_a_notice() {
        let size = Size { columns: 20, rows: 4 };
        let (display, mut requests) = Display::new(size, Box::new(std::io::sink()), Capabilities::default()).unwrap();
        let shown = Arc::clone(&display);

        let ended = std::thread::spawn(move || {
            let _end = EndOnPanic(shown);
            panic!("a test panic");
        })
        .join();

        assert!(ended.is_err());
        assert_eq!(requests.try_recv(), Ok(DisplayRequest::Quit(None)));
        assert_eq!(display.take_notices().len(), 1);
    }
}
