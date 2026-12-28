//! The terminal interface: `yuke` with no `-p`. The terminal and its display live here, so they outlive a reload of
//! the plugins. The plugin runtime imports `yuke:internal/tui`, which draws on the display.

use std::io::{self, Write};
use std::rc::Rc;
use std::sync::Arc;

use tokio::sync::mpsc;
use yuke_agent::Store;
use yuke_engine::{CancellationToken, chain_text};
use yuke_js::{Display, DisplayInput, DisplayRequest, Interface, Startup};
use yuke_protocol::{NoticeLevel, NoticeParams};
use yuke_term::{Input, Terminal};

use crate::app::{App, Machine, Observer, RunMode, SOURCE, TerminalParts, TokioTimer, open_store, warn};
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
    let (mut app, plugins, server) = prepare(&host.display, machine, store, startup).await?;
    // The host answers quit and suspend while the plugins load. A quit drops the load, so a slow plugin does not hold
    // the terminal, and the app shuts down before the terminal restores.
    let ended = tokio::select! {
        () = app.load_plugins(&plugins) => {
            // The empty start frame is new, so the first frame of the plugins would wait for the frame limit.
            host.display.send(DisplayInput::Redraw);
            host.serve(shutdown, Some(&mut app)).await
        }
        ended = host.serve(shutdown, None) => ended,
    };
    app.shutdown().await;
    // The cleanups of the terminal parts can still use the sessions.
    drop(server);
    ended
}

/// Start the app on `display` with `store` and `startup`, and show its first frame. The terminal parts of its plugins are
/// a client of the server in the last result, which lives as long as the app. The plugins still have to load.
async fn prepare(
    display: &Arc<Display>,
    machine: Machine,
    store: Arc<dyn Store>,
    startup: Startup,
) -> Result<(App, Vec<yuke_js::Plugin>, LocalTasks), String> {
    let (client, server) = local();
    let machine = Machine {
        terminal: Some(TerminalParts {
            interface: Interface {
                display: Arc::clone(display),
                startup,
            },
            client,
        }),
        ..machine
    };
    let observer = server.observer(Rc::new(Notices(Arc::clone(display))));
    let (mut app, plugins) = App::prepare(machine, RunMode::Server, observer, store, Rc::new(TokioTimer)).await?;
    let server = server.start(&app);
    app.show(None);
    Ok((app, plugins, server))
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
    /// Returns the quit text, if any. Without `app`, while the first plugins load, a reload gives a notice.
    async fn serve(
        &mut self,
        shutdown: &CancellationToken,
        mut app: Option<&mut App>,
    ) -> Result<Option<String>, String> {
        loop {
            let answered = tokio::select! {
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
                    }),
                    Some(DisplayRequest::Reload(snapshot)) => {
                        // A quit drops the reload, as it drops the first load, and the app shuts down after it.
                        tokio::select! {
                            () = reload(app.as_deref_mut(), &self.display, snapshot) => Ok(()),
                            () = shutdown.cancelled() => return Ok(None),
                            text = quit(&mut self.requests) => return Ok(self.taken(text)),
                        }
                    }
                },
                Some(error) = self.input_end.recv() => return Err(match error.kind() {
                    io::ErrorKind::UnexpectedEof => "the terminal input ended".to_owned(),
                    _ => format!("the terminal input: {}", chain_text(&error)),
                }),
            };
            answered.map_err(|error| format!("the terminal: {}", chain_text(&error)))?;
        }
    }

    /// Take the quit with `text`. The host has its thread, so the cleanups of the plugins run without the interrupt.
    fn taken(&self, text: Option<String>) -> Option<String> {
        self.display.interrupt().disarm();
        text
    }
}

/// Wait for a quit or the end of `requests`, and return the quit text, if any. Drop the other requests, so a second
/// ctrl+r during a reload does nothing.
async fn quit(requests: &mut mpsc::UnboundedReceiver<DisplayRequest>) -> Option<String> {
    while let Some(request) = requests.recv().await {
        match request {
            DisplayRequest::Quit(text) => return text,
            DisplayRequest::Suspend | DisplayRequest::Reload(_) => {}
        }
    }
    None
}

/// Load the plugins of `app` again, and show the new runtime with `snapshot`. A failure keeps the old runtime and gives
/// `display` a notice. The old runtime draws until it stops, and the notices of the reload wait for the runtime that stays.
async fn reload(app: Option<&mut App>, display: &Display, snapshot: String) {
    let failure = match app {
        Some(app) => {
            let held = display.hold_notices();
            let reloaded = app.reload().await;
            drop(held);
            match reloaded {
                Ok(()) => {
                    app.show(Some(snapshot));
                    return;
                }
                Err(error) => chain_text(&error),
            }
        }
        None => "yuke is still loading the plugins".to_owned(),
    };
    display.send(DisplayInput::Notice(NoticeParams {
        session_id: None,
        level: NoticeLevel::Error,
        source: SOURCE.to_owned(),
        text: format!("The reload failed: {failure}"),
    }));
}

#[cfg(test)]
mod tests;
