//! The terminal interface: `yuke` with no `-p`. The terminal and its display live here, so they outlive a reload of
//! the plugins. The plugin runtime imports `yuke:internal/tui`, which draws on the display.

use std::io::{self, Write};
use std::rc::Rc;
use std::sync::Arc;

use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::{Notify, mpsc};
use yuke_agent::Store;
use yuke_engine::{CancellationToken, chain_text};
use yuke_js::{Display, DisplayInput, DisplayRequest, Interface, Startup};
use yuke_protocol::{NoticeLevel, NoticeParams, ServerNotification};
use yuke_term::Terminal;

use crate::app::{App, Machine, Observer, RunMode, SOURCE, TokioTimer, open_store, warn};
use crate::print::{SessionChoice, newest_session};

/// Gives each notice to the display. The chat reads session updates through the session service, and plugins share data
/// through services, so this observer drops the other notifications.
struct Notices(Arc<Display>);

impl Observer for Notices {
    fn notify(&self, notification: ServerNotification) {
        match notification {
            ServerNotification::Notice(notice) => self.0.send(DisplayInput::Notice(notice)),
            ServerNotification::SessionUpdate(_)
            | ServerNotification::ExtensionEvent(_)
            | ServerNotification::ExtensionCancel(_)
            | ServerNotification::LoginFinished(_)
            | ServerNotification::McpLoginFinished(_) => {}
        }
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
    // The stream registers before the app starts, so a resize while the app starts wakes the loop later.
    let resizes = signal(SignalKind::window_change()).map_err(failed("SIGWINCH"))?;
    let terminal = Terminal::open().map_err(failed("the terminal did not open"))?;
    let truecolor = matches!(std::env::var("COLORTERM").as_deref(), Ok("truecolor" | "24bit"));
    let tmux = std::env::var_os("TMUX").is_some();
    let (display, requests) = Display::new(
        terminal.size().map_err(failed("the terminal size"))?,
        Box::new(terminal.writer().map_err(failed("the terminal output"))?),
        terminal.background(),
        truecolor,
        tmux,
    )
    .map_err(failed("the display writer"))?;
    let mut host = Host {
        terminal,
        display: Arc::clone(&display),
        requests,
        resizes,
        ended: Arc::new(Notify::new()),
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
    host.start_reader()
        .map_err(|error| format!("the terminal input: {error}"))?;
    let machine = Machine {
        interface: Some(Interface {
            display: Arc::clone(&host.display),
            startup,
        }),
        ..machine
    };
    let observer = Rc::new(Notices(Arc::clone(&host.display)));
    let (mut app, plugins) = App::prepare(machine, RunMode::Server, observer, store, Rc::new(TokioTimer)).await?;
    app.show(None);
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
    ended
}

/// The terminal, its display, and the things that the loop of the host waits for.
struct Host {
    terminal: Terminal,
    display: Arc<Display>,
    requests: mpsc::UnboundedReceiver<DisplayRequest>,
    resizes: Signal,
    /// The current reader wakes it when the input ends. Each reader gets a new one, so a late wake of a stopped reader
    /// stops no later reader.
    ended: Arc<Notify>,
}

impl Host {
    /// Answer the requests of the JavaScript and pass each resize, until a quit, the end of the input, or `shutdown`.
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
                    Some(DisplayRequest::Quit(text)) => return Ok(text),
                    None => return Ok(None),
                    Some(DisplayRequest::Suspend) => self.suspend(),
                    Some(DisplayRequest::Reload(snapshot)) => {
                        // A quit drops the reload, as it drops the first load, and the app shuts down after it.
                        tokio::select! {
                            () = reload(app.as_deref_mut(), &self.display, snapshot) => Ok(()),
                            () = shutdown.cancelled() => return Ok(None),
                            text = quit(&mut self.requests) => return Ok(text),
                        }
                    }
                },
                () = self.ended.notified() => return Err(match self.terminal.stop_reader() {
                    Ok(()) => "the terminal input ended".to_owned(),
                    Err(error) => format!("the terminal input: {}", chain_text(&error)),
                }),
                _ = self.resizes.recv() => self.terminal.size().map(|size| self.display.send(DisplayInput::Resize(size))),
            };
            answered.map_err(|error| format!("the terminal: {}", chain_text(&error)))?;
        }
    }

    /// Give the terminal to the shell. When the shell resumes yuke, read the terminal again and redraw every cell: the
    /// size can be new, because a stopped process gets no SIGWINCH.
    fn suspend(&mut self) -> io::Result<()> {
        self.display.hold(|| self.terminal.suspend())?;
        self.start_reader()?;
        self.display.send(DisplayInput::Resize(self.terminal.size()?));
        Ok(())
    }

    fn start_reader(&mut self) -> io::Result<()> {
        let display = Arc::clone(&self.display);
        self.ended = Arc::new(Notify::new());
        let ended = Arc::clone(&self.ended);
        self.terminal.start_reader(
            move |event| display.send(DisplayInput::Event(event)),
            move || ended.notify_one(),
        )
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
/// `display` a notice. The old runtime draws until it stops.
async fn reload(app: Option<&mut App>, display: &Display, snapshot: String) {
    let failure = match app {
        Some(app) => match app.reload().await {
            Ok(()) => {
                app.show(Some(snapshot));
                return;
            }
            Err(error) => chain_text(&error),
        },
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
