//! The terminal interface: `yuke` with no `-p`. The terminal and its display live here, so they outlive a reload of
//! the plugins. The plugin runtime imports `yuke:internal/tui`, which draws on the display.

use std::io::{self, Write};
use std::rc::Rc;
use std::sync::Arc;

use kvik_term::{Input, Terminal};
use kvik_tui::{Display, DisplayInput, DisplayRequest};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use yuke_agent::Store;
use yuke_engine::{CancellationToken, chain_text};
use yuke_protocol::{NoticeLevel, NoticeParams, ServerNotification, SessionId};

use crate::app::{App, Machine, Observer, RunMode, TokioTimer, notice, open_store, warn};
use crate::print::{SessionChoice, newest_session};

/// The value of `tui.startup`: the folder that yuke started in, the session of `--continue` or `--resume`, and the
/// version of yuke.
pub(crate) fn startup(folder: String, session: Option<SessionId>) -> serde_json::Map<String, serde_json::Value> {
    let mut startup = serde_json::Map::new();
    startup.insert("folder".to_owned(), folder.into());
    if let Some(session) = session {
        startup.insert("sessionId".to_owned(), session.to_string().into());
    }
    startup.insert("version".to_owned(), env!("YUKE_VERSION").into());
    startup
}

/// The terminal interface of the plugin runtimes: the display, and how yuke started. Each runtime of a reload gets the
/// same display.
#[derive(Debug, Clone)]
pub(crate) struct Interface {
    /// The display that the frames draw on.
    pub(crate) display: Arc<Display>,
    /// The value of `tui.startup`, from [`startup`].
    pub(crate) startup: serde_json::Map<String, serde_json::Value>,
}

/// A value of yuke for the boot of its terminal interface, as [`DisplayInput::Host`].
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum HostValue {
    /// A notice for the user.
    Notice { notice: NoticeParams },
}

/// A request of the boot of the terminal interface, as [`DisplayRequest::Host`].
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum HostRequest {
    /// Load the plugins again, and give `snapshot` to the start event of the new runtime.
    Reload { snapshot: String },
}

/// The display input of `notice`.
pub(crate) fn display_notice(notice: NoticeParams) -> DisplayInput {
    DisplayInput::Host(serde_json::json!(HostValue::Notice { notice }))
}

/// Gives each notice to the display. The chat reads session updates through the session service, and plugins share data
/// through services, so this observer drops the other notifications.
struct Notices(Arc<Display>);

impl Observer for Notices {
    fn notify(&self, notification: ServerNotification) {
        match notification {
            ServerNotification::Notice(notice) => self.0.send(display_notice(notice)),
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
    let startup = startup(cwd, session);
    let ended = serve(&mut host, machine, store, startup, &shutdown).await;
    // The last frames reach the terminal before the drop leaves the alternate screen.
    display.hold(|| drop(host));
    for value in display.take_host_values() {
        if let Ok(HostValue::Notice { notice }) = serde_json::from_value(value) {
            warn(&format!("{}: {}", notice.source, notice.text));
        }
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
    startup: serde_json::Map<String, serde_json::Value>,
    shutdown: &CancellationToken,
) -> Result<Option<String>, String> {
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
                    Some(DisplayRequest::Quit(text)) => return Ok(text),
                    None => return Ok(None),
                    // After a resume the reader sends a resize, which draws every cell again.
                    Some(DisplayRequest::Suspend) => self.display.hold(|| {
                        self.terminal.suspend()?;
                        self.display.forget_kitty_images();
                        io::Result::Ok(())
                    }),
                    // Only the boot of yuke sends requests, so a value of another shape does not come.
                    Some(DisplayRequest::Host(value)) => match serde_json::from_value(value) {
                        Ok(HostRequest::Reload { snapshot }) => {
                            // A quit drops the reload, as it drops the first load, and the app shuts down after it.
                            tokio::select! {
                                () = reload(app.as_deref_mut(), &self.display, snapshot) => Ok(()),
                                () = shutdown.cancelled() => return Ok(None),
                                text = quit(&mut self.requests) => return Ok(text),
                            }
                        }
                        Err(_) => Ok(()),
                    },
                },
                Some(error) = self.input_end.recv() => return Err(match error.kind() {
                    io::ErrorKind::UnexpectedEof => "the terminal input ended".to_owned(),
                    _ => format!("the terminal input: {}", chain_text(&error)),
                }),
            };
            answered.map_err(|error| format!("the terminal: {}", chain_text(&error)))?;
        }
    }
}

/// Wait for a quit or the end of `requests`, and return the quit text, if any. Drop the other requests, so a second
/// ctrl+r during a reload does nothing.
async fn quit(requests: &mut mpsc::UnboundedReceiver<DisplayRequest>) -> Option<String> {
    while let Some(request) = requests.recv().await {
        match request {
            DisplayRequest::Quit(text) => return text,
            DisplayRequest::Suspend | DisplayRequest::Host(_) => {}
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
    display.send(display_notice(notice(
        None,
        NoticeLevel::Error,
        format!("The reload failed: {failure}"),
    )));
}

#[cfg(test)]
mod tests;
