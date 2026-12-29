//! The thread of the terminal parts of the plugins. It has their JavaScript engine and the client that they reach the
//! server with, so the interface takes keys, draws, and loads its parts again while the server works.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::sync::{oneshot, watch};
use tokio::task::JoinSet;
use yuke_engine::chain_text;
use yuke_js::{Display, DisplayInput, Error, Interface, Interrupt, Options, Processes, Runtime, Sessions, Startup};
use yuke_protocol::{NoticeLevel, ServerNotification};

use crate::app::{Loaded, Machine, Observer, ServerOnly, failures_notice, host_notice, report};
use crate::rpc::{Client, ClientEnd};

/// What the thread needs.
pub(super) struct Settings {
    /// The terminal interface. Each engine draws on its display.
    interface: Interface,
    /// The end of the client that the terminal parts reach the server with.
    client: ClientEnd,
    /// Gives each load of the server parts. The terminal parts load after it.
    loaded: watch::Receiver<Option<Loaded>>,
    /// The TypeScript cache.
    cache: PathBuf,
    /// The HTTP client of `fetch`. The thread has its own tokio runtime, so it needs its own client.
    http: Arc<yuke_http::Client>,
    internal_imports: bool,
}

impl Settings {
    /// The settings on `machine` for an interface that draws on `display` and starts with `startup`.
    pub(super) fn new(
        machine: &Machine,
        display: &Arc<Display>,
        startup: Startup,
        client: ClientEnd,
        loaded: watch::Receiver<Option<Loaded>>,
    ) -> Settings {
        Settings {
            interface: Interface {
                display: Arc::clone(display),
                startup,
            },
            client,
            loaded,
            cache: machine.paths.typescript_cache(),
            http: Arc::new(machine.http.separate()),
            internal_imports: machine.internal_imports,
        }
    }
}

/// The handle of the thread. Its drop ends the thread without the cleanups of the plugins; [`Terminal::stop`] runs them.
pub(super) struct Terminal {
    stop: oneshot::Sender<()>,
    /// Its end gives the text of [`Terminal::stop`].
    thread: JoinHandle<Option<String>>,
    /// Stops a loop that would keep the thread from the stop.
    interrupt: Interrupt,
}

/// The time that the thread has to read a stop before the interrupt stops its JavaScript.
const STOP_WAIT: Duration = Duration::from_secs(1);

impl Terminal {
    /// Start the thread and its first engine, which draws at once. An error is a text for the user.
    pub(super) async fn start(settings: Settings) -> Result<Terminal, String> {
        let (stop, stopped) = oneshot::channel();
        let (started, start) = oneshot::channel();
        let interrupt = settings.interface.display.drawing_interrupt().clone();
        let thread = std::thread::Builder::new()
            .name("yuke-terminal".to_owned())
            .stack_size(yuke_js::THREAD_STACK)
            .spawn(move || run(settings, started, stopped))
            .map_err(|error| format!("the thread of the terminal interface did not start: {error}"))?;
        match start.await {
            Ok(Ok(())) => Ok(Terminal {
                stop,
                thread,
                interrupt,
            }),
            Ok(Err(text)) => Err(format!("the terminal interface did not start: {text}")),
            Err(_) => Err("the thread of the terminal interface ended at its start".to_owned()),
        }
    }

    /// Run the cleanups of the plugins, stop each engine, and end the thread. Its last notices are on the display. Give the
    /// text of the user that only the interface held, such as a draft.
    pub(super) async fn stop(self) -> Option<String> {
        self.interrupt.arm(STOP_WAIT);
        // A thread that panicked reads no stop.
        _ = self.stop.send(());
        let thread = self.thread;
        // `EndOnPanic` told the panic of the thread.
        tokio::task::spawn_blocking(move || thread.join()).await.ok()?.ok()?
    }
}

/// Ends the interface when the thread panics. No one else would draw or take the keys of a quit.
struct EndOnPanic(Arc<Display>);

impl Drop for EndOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.send(DisplayInput::Notice(host_notice(
                None,
                NoticeLevel::Error,
                "The terminal interface failed. This is a bug of yuke.".to_owned(),
            )));
            self.0.quit(None);
        }
    }
}

/// Run the thread until `stopped`. Give the text of the user that only the interface held.
fn run(
    settings: Settings,
    started: oneshot::Sender<Result<(), String>>,
    stopped: oneshot::Receiver<()>,
) -> Option<String> {
    let _end = EndOnPanic(Arc::clone(&settings.interface.display));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build_local(tokio::runtime::LocalOptions::default());
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(error) => {
            // The app stopped its wait.
            _ = started.send(Err(error.to_string()));
            return None;
        }
    };
    let unsaved = runtime.block_on(serve(settings, started, stopped));
    // A read of the clipboard or of a file can block a thread for long, and the quit must not wait for it.
    runtime.shutdown_background();
    unsaved
}

async fn serve(
    settings: Settings,
    started: oneshot::Sender<Result<(), String>>,
    stopped: oneshot::Receiver<()>,
) -> Option<String> {
    let display = Arc::clone(&settings.interface.display);
    let client = Client::start(settings.client);
    let observer: Rc<dyn Observer> = Rc::new(Local {
        display: Arc::clone(&display),
        client: Rc::clone(&client),
    });
    let mut engines = Engines {
        options: Options {
            cache: settings.cache,
            // No command runs here, so nothing uses the folder.
            processes: Rc::new(Processes::without_jobs(PathBuf::new())),
            models: Rc::new(ServerOnly),
            // The engine has no way to the server but its client.
            server: None,
            client: Some(Rc::clone(&client) as Rc<dyn Sessions>),
            interrupt: display.drawing_interrupt().clone(),
            http: settings.http,
            interface: Some(settings.interface),
            internal_imports: settings.internal_imports,
            test_host: None,
        },
        observer: Rc::clone(&observer),
        client: Rc::clone(&client),
        reporters: JoinSet::new(),
        current: None,
        other: None,
        has_parts: false,
    };
    match engines.start().await {
        Ok(mut runtime) => {
            runtime.show(None);
            engines.current = Some(runtime);
        }
        Err(error) => {
            // The app stopped its wait.
            _ = started.send(Err(chain_text(&error)));
            return None;
        }
    }
    if started.send(Ok(())).is_err() {
        return None;
    }
    tokio::select! {
        () = engines.follow(settings.loaded, &display) => {}
        () = reload_server(&client, observer.as_ref(), &display) => {}
        stop = stopped => if stop.is_err() {
            return None;
        },
    }
    // The view ends first, so the host writes the notices of the cleanups after the terminal closed.
    let unsaved = match &engines.current {
        Some(current) => current.quit().await,
        None => Ok(None),
    };
    let unsaved = unsaved.unwrap_or_else(|error| {
        let text = format!("The view gave no unsaved text: {}", chain_text(&error));
        observer.notice(host_notice(None, NoticeLevel::Warn, text));
        None
    });
    display.end_drawing();
    engines.stop().await;
    unsaved
}

/// Load the server parts again at each `termReload(true)`. The thread sends the request, because it outlives the engine
/// that asks: a reload of the terminal parts can come while the server still waits for a turn.
async fn reload_server(client: &Client, observer: &dyn Observer, display: &Display) {
    loop {
        display.server_reload_requested().await;
        // A request during this one comes after it, because this one can have read the files already.
        if let Err(error) = client.reload_profile().await {
            observer.notice(host_notice(
                None,
                NoticeLevel::Error,
                format!("The reload failed: {error}"),
            ));
        }
    }
}

/// Gives the notices of the terminal parts to this terminal only.
struct Local {
    display: Arc<Display>,
    client: Rc<Client>,
}

impl Observer for Local {
    fn notify(&self, notification: ServerNotification) {
        if let ServerNotification::Notice(notice) = notification {
            self.client.tell(notice.clone());
            self.display.send(DisplayInput::Notice(notice));
        }
    }
}

/// The engines of the thread.
struct Engines {
    options: Options,
    observer: Rc<dyn Observer>,
    client: Rc<Client>,
    /// The tasks that report the faults and notices of each engine.
    reporters: JoinSet<()>,
    /// The engine that draws.
    current: Option<Runtime>,
    /// The engine that a reload starts, or the one that it replaced and that did not stop yet.
    other: Option<Runtime>,
    /// The current engine got its parts, so the next load needs a new engine.
    has_parts: bool,
}

/// Wait for the next load of the server parts or for `termReload(false)`. It never ends after the end of the app, because the
/// stop comes next.
async fn next_load(loaded: &mut watch::Receiver<Option<Loaded>>, display: &Display) {
    tokio::select! {
        Ok(()) = loaded.changed() => {}
        () = display.reload_requested() => {}
    }
}

impl Engines {
    /// Load the terminal parts after each load of the server parts and at each `termReload(false)`.
    async fn follow(&mut self, mut loaded: watch::Receiver<Option<Loaded>>, display: &Display) {
        loop {
            next_load(&mut loaded, display).await;
            loop {
                let Some(next) = loaded.borrow_and_update().clone() else {
                    // The first load of the server parts still runs, and the terminal parts load after it.
                    break;
                };
                let ready = tokio::select! {
                    ready = self.load(&next, display) => ready,
                    // A new request replaces a load, so a plugin whose load never ends does not block its fix.
                    () = next_load(&mut loaded, display) => continue,
                };
                if ready {
                    self.switch().await;
                }
                break;
            }
            // A request during the cleanups waits for them, as the next load would.
            self.stop_other().await;
        }
    }

    /// Load the parts of `loaded`: into the first engine, or into a new one for [`Engines::switch`]. Give whether the new
    /// engine is ready.
    async fn load(&mut self, loaded: &Loaded, display: &Display) -> bool {
        // A dropped load can have left an engine.
        self.stop_other().await;
        let first = !std::mem::replace(&mut self.has_parts, true);
        if !first {
            match self.start().await {
                Ok(runtime) => self.other = Some(runtime),
                Err(error) => {
                    self.observer.notice(host_notice(
                        None,
                        NoticeLevel::Error,
                        format!("The reload failed: {}", chain_text(&error)),
                    ));
                    return false;
                }
            }
        }
        let Some(runtime) = self.other.as_ref().or(self.current.as_ref()) else {
            return false;
        };
        let failures = runtime.handle().load_tui_parts(&loaded.plugins, &loaded.parts).await;
        let failed: Vec<(String, String)> = failures
            .iter()
            .map(|failure| (failure.name().to_owned(), chain_text(failure)))
            .collect();
        if let Some(notice) = failures_notice(&failed) {
            self.observer.notice(notice);
        }
        self.client.set_failed_parts(failed);
        if first {
            // The empty start frame is new, so the first frame of the plugins would wait for the frame limit.
            display.send(DisplayInput::Redraw);
        }
        !first
    }

    /// Show the new engine with the snapshot of the old one. The old one draws and takes keys until its snapshot, which
    /// waits for the work of its view, so no typed text and no pasted image is lost.
    async fn switch(&mut self) {
        let snapshot = match &self.current {
            Some(current) => current.leave().await,
            None => Ok(None),
        };
        std::mem::swap(&mut self.current, &mut self.other);
        let snapshot = snapshot.unwrap_or_else(|error| {
            let text = format!("The reload kept nothing of the view: {}", chain_text(&error));
            self.observer.notice(host_notice(None, NoticeLevel::Warn, text));
            None
        });
        if let Some(current) = &mut self.current {
            // The core reads what to keep of its view from a snapshot, so the start event of a reload has one.
            current.show(Some(snapshot.unwrap_or_else(|| "{}".to_owned())));
        }
    }

    /// Start an engine with the core of the interface. It draws after its show.
    async fn start(&mut self) -> Result<Runtime, Error> {
        let (runtime, reports) = Runtime::start(self.options.clone()).await?;
        // The reporters of the engines that stopped.
        while self.reporters.try_join_next().is_some() {}
        self.reporters
            .spawn_local(report(reports, Rc::clone(&self.observer), None));
        if let Err(error) = runtime.import("yuke:internal/tui").await {
            // The engine has no plugin, so its stop runs no cleanup.
            _ = runtime.shutdown().await;
            return Err(error);
        }
        Ok(runtime)
    }

    /// Run the cleanups of the plugins of [`Engines::other`], and stop it.
    async fn stop_other(&mut self) {
        if let Some(other) = &self.other
            && let Err(error) = other.handle().close_plugins().await
        {
            // A drop during the cleanups keeps the engine, and a later stop waits for the same cleanups.
            self.observer
                .notice(host_notice(None, NoticeLevel::Warn, chain_text(&error)));
        }
        if let Some(other) = self.other.take()
            && let Err(error) = other.shutdown().await
        {
            self.observer
                .notice(host_notice(None, NoticeLevel::Warn, chain_text(&error)));
        }
    }

    /// Stop each engine, and wait for its last reports.
    async fn stop(mut self) {
        self.stop_other().await;
        self.other = self.current.take();
        self.stop_other().await;
        // The stop of an engine ends its reports.
        while self.reporters.join_next().await.is_some() {}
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
        let (display, mut requests) = Display::new(
            size,
            Box::new(std::io::sink()),
            Capabilities::default(),
            Interrupt::default(),
        )
        .unwrap();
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
