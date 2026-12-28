//! The terminal interface: `yuke` with no `-p`. The terminal, its display, and the server live on the main thread. The
//! terminal parts of the plugins have a thread of their own, and they are a client of the server.

mod terminal;

use std::io::{self, Write};
use std::rc::Rc;
use std::sync::Arc;

use tokio::sync::mpsc;
use yuke_agent::Store;
use yuke_engine::{CancellationToken, chain_text};
use yuke_js::{Display, DisplayInput, DisplayRequest, Interface, Startup};
use yuke_protocol::NoticeParams;
use yuke_term::{Input, Terminal};

use crate::app::{App, Machine, Observer, RunMode, TokioTimer, open_store, warn};
use crate::print::{SessionChoice, newest_session};
use crate::rpc::local::{LocalTasks, local};

/// Gives each notice to the display.
struct Notices(Arc<Display>);

impl Observer for Notices {
    fn notice(&self, notice: NoticeParams) {
        self.0.send(DisplayInput::Notice(notice));
    }
}

/// Run the interface on the terminal of the process until a quit or `shutdown`. The chat shows the session of
/// `choice`. The drop of the terminal restores the device, also after an error. Then each unread notice goes to stderr,
/// and the quit text goes to stdout.
pub(crate) async fn run(machine: Machine, choice: SessionChoice, shutdown: CancellationToken) -> Result<(), String> {
    let failed = |what: &'static str| move |error: io::Error| format!("{what}: {error}");
    // A bad choice fails before the terminal opens, so its error is the only output.
    let cwd = std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .map_err(failed("the current folder"))?;
    let store = open_store(&machine.paths.data).await?;
    let session = match choice {
        SessionChoice::New => None,
        SessionChoice::Id(id) => {
            store
                .session_summary(id)
                .await
                .map_err(|error| format!("--resume {id}: {}", chain_text(&error)))?;
            Some(id)
        }
        SessionChoice::Newest => Some(newest_session(store.as_ref(), &cwd).await?),
    };
    let cwd = cwd
        .into_os_string()
        .into_string()
        .map_err(|folder| format!("the current folder {} is not UTF-8", folder.display()))?;
    let mut terminal = Terminal::open().map_err(failed("the terminal did not open"))?;
    let (display, requests) = Display::new(
        terminal.size().map_err(failed("the terminal size"))?.cells,
        Box::new(terminal.writer().map_err(failed("the terminal output"))?),
        terminal.capabilities(),
    )
    .map_err(failed("the display writer"))?;
    let (end, input_end) = mpsc::unbounded_channel();
    let events = Arc::clone(&display);
    terminal
        .start_reader(move |input| match input {
            Input::Event(event) => events.send(DisplayInput::Event(event)),
            // The host owns the receiver until the terminal drops, so the send does not fail.
            Input::Ended(error) => _ = end.send(error),
        })
        .map_err(failed("the terminal input"))?;
    let mut host = Host {
        terminal,
        display: Arc::clone(&display),
        requests,
        input_end,
    };
    let startup = Startup {
        folder: cwd,
        session_id: session,
        version: env!("YUKE_VERSION").to_owned(),
    };
    let ended = serve(&mut host, machine, store, startup, &shutdown).await;
    // The last frames reach the terminal before the drop leaves the alternate screen.
    display.hold(|| drop(host));
    for notice in display.take_notices() {
        warn(&format!("{}: {}", notice.source, notice.text));
    }
    if let Some(text) = ended? {
        writeln!(io::stdout(), "{text}").map_err(failed("yuke could not write the output"))?;
    }
    Ok(())
}

/// Start the app on the display of `host` with `store` and `startup`, and serve the host until a quit or `shutdown`.
/// Returns the quit text, if any.
async fn serve(
    host: &mut Host,
    machine: Machine,
    store: Arc<dyn Store>,
    startup: Startup,
    shutdown: &CancellationToken,
) -> Result<Option<String>, String> {
    let (interface, plugins) = prepare(&host.display, machine, store, startup).await?;
    // The host answers quit and suspend while the plugins load. A quit drops the load, so a slow plugin does not hold
    // the terminal, and the app shuts down before the terminal restores.
    let ended = {
        let mut serve = std::pin::pin!(host.serve(shutdown));
        tokio::select! {
            () = interface.app.load_plugins(plugins) => serve.await,
            ended = &mut serve => ended,
        }
    };
    interface.stop().await;
    ended
}

/// The server of this process, and the thread of the terminal parts, which are its client.
struct Running {
    app: Rc<App>,
    terminal: terminal::Terminal,
    server: LocalTasks,
}

impl Running {
    /// Stop the terminal parts, then the server. The cleanups of the terminal parts can still use the sessions.
    async fn stop(self) {
        self.terminal.stop().await;
        self.app.shutdown().await;
        drop(self.server);
    }
}

/// Start the server and the terminal parts on `display` with `store` and `startup`, and show the first frame. The plugins
/// of the result still have to load.
async fn prepare(
    display: &Arc<Display>,
    machine: Machine,
    store: Arc<dyn Store>,
    startup: Startup,
) -> Result<(Running, Vec<yuke_js::Plugin>), String> {
    let (client, server) = local();
    let machine = Machine {
        // The host of the terminal shares this thread with the server parts.
        interrupt: display.interrupt().clone(),
        ..machine
    };
    let cache = machine.paths.cache.join("js");
    let http = Arc::new(machine.http.separate());
    let internal_imports = machine.internal_imports;
    let observer = server.observer(Rc::new(Notices(Arc::clone(display))));
    let (app, plugins) = App::prepare(machine, RunMode::Server, observer, store, Rc::new(TokioTimer)).await?;
    let server = server.start(&app);
    let started = terminal::Terminal::start(terminal::Settings {
        interface: Interface {
            display: Arc::clone(display),
            startup,
        },
        client,
        loaded: app.loaded(),
        cache,
        http,
        internal_imports,
    });
    match started.await {
        Ok(terminal) => Ok((Running { app, terminal, server }, plugins)),
        Err(text) => {
            app.shutdown().await;
            Err(text)
        }
    }
}

/// The terminal, its display, and the things that the loop of the host waits for.
struct Host {
    terminal: Terminal,
    display: Arc<Display>,
    requests: mpsc::UnboundedReceiver<DisplayRequest>,
    /// The reader sends the error that ends the input.
    input_end: mpsc::UnboundedReceiver<io::Error>,
}

impl Host {
    /// Answer the requests of the JavaScript, until a quit, the end of the input, or `shutdown`.
    /// Returns the quit text, if any.
    async fn serve(&mut self, shutdown: &CancellationToken) -> Result<Option<String>, String> {
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return Ok(None),
                // The host keeps the display, so the requests never end.
                request = self.requests.recv() => match request {
                    Some(DisplayRequest::Quit(text)) => return Ok(self.taken(text)),
                    None => return Ok(None),
                    // After a resume the reader sends a resize, which draws every cell again.
                    Some(DisplayRequest::Suspend) => self.display.hold(|| {
                        self.terminal.suspend()?;
                        self.display.forget_kitty_images();
                        io::Result::Ok(())
                    }).map_err(|error| format!("the terminal: {}", chain_text(&error)))?,
                },
                Some(error) = self.input_end.recv() => return Err(match error.kind() {
                    io::ErrorKind::UnexpectedEof => "the terminal input ended".to_owned(),
                    _ => format!("the terminal input: {}", chain_text(&error)),
                }),
            }
        }
    }

    /// Take the quit with `text`. The host has its thread, so the cleanups of the plugins run without the interrupt.
    fn taken(&self, text: Option<String>) -> Option<String> {
        self.display.interrupt().disarm();
        text
    }
}

#[cfg(test)]
mod tests;
