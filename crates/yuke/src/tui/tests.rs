//! The interface host on a test display: notices in the core, the chat, and `/reload` with its snapshot.

use std::io::Write;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kvik_term::{Capabilities, Code, Event, Key, Size};
use kvik_tui::{Display, DisplayInput};
use yuke_agent::{Session, Store};
use yuke_ai::scripted::ScriptedTransport;
use yuke_protocol::{ModelReference, SessionId, SessionSettings, SessionState, SessionTitle};

use super::{Notices, reload};
use crate::app::{App, RunMode};
use crate::testing::{Place, with_key};

/// An output that keeps what the frames write.
#[derive(Clone, Default)]
struct Output {
    bytes: Arc<Mutex<Vec<u8>>>,
    flushed: Arc<tokio::sync::Notify>,
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.bytes.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.flushed.notify_one();
        Ok(())
    }
}

impl Output {
    /// The rows of the screen after the frames so far. A frame moves the cursor with `CSI row;column H` between
    /// changed cells; the other escape sequences change no character. Each character fills one cell.
    fn rows(&self) -> Vec<String> {
        let text = String::from_utf8_lossy(&self.bytes.lock().unwrap()).into_owned();
        let mut grid = vec![vec![' '; COLUMNS]; ROWS];
        let (mut row, mut column) = (0, 0);
        let mut rest = text.as_str();
        while let Some(character) = rest.chars().next() {
            if let Some(sequence) = rest.strip_prefix("\x1b[") {
                let end = sequence.find(|found: char| found.is_ascii_alphabetic()).unwrap();
                if sequence[end..].starts_with('H') {
                    let (r, c) = sequence[..end].split_once(';').unwrap();
                    (row, column) = (r.parse::<usize>().unwrap() - 1, c.parse::<usize>().unwrap() - 1);
                }
                rest = &sequence[end + 1..];
            } else {
                if column < COLUMNS {
                    grid[row][column] = character;
                }
                column += 1;
                rest = &rest[character.len_utf8()..];
            }
        }
        grid.into_iter()
            .map(|row| row.into_iter().collect::<String>().trim_end().to_owned())
            .collect()
    }

    /// Wait until a row holds `text`, as a toast at the right does. A toast wraps a long text.
    async fn contains(&self, text: &str) {
        self.until(text, |row| row.contains(text)).await;
    }

    /// Wait until a row of the screen starts with `text`.
    async fn shows(&self, text: &str) {
        self.until(text, |row| row.starts_with(text)).await;
    }

    /// Wait until a row of the screen satisfies `holds`. Each flush of a frame wakes the wait.
    async fn until(&self, text: &str, holds: impl Fn(&str) -> bool) {
        let shown = || self.rows().iter().any(|row| holds(row));
        let waited = tokio::time::timeout(Duration::from_secs(10), async {
            while !shown() {
                self.flushed.notified().await;
            }
        })
        .await;
        assert!(
            waited.is_ok() && shown(),
            "the screen does not show {text:?}: {:#?}",
            self.rows()
        );
    }
}

const COLUMNS: usize = 200;
const ROWS: usize = 12;

/// A wide display, so a notice fits on its row.
fn display() -> (Arc<Display>, Output) {
    let output = Output::default();
    let (display, _requests) = Display::new(
        Size {
            columns: u16::try_from(COLUMNS).unwrap(),
            rows: u16::try_from(ROWS).unwrap(),
        },
        Box::new(output.clone()),
        Capabilities {
            truecolor: true,
            ..Capabilities::default()
        },
    )
    .unwrap();
    (display, output)
}

/// Start the app of `place` on `display` as the interface does: show the runtime, then load the plugins.
async fn started(place: &Place, display: &Arc<Display>) -> App {
    started_on(place, display, None).await
}

/// [`started`] with `session` as the session of the startup.
async fn started_on(place: &Place, display: &Arc<Display>, session: Option<SessionId>) -> App {
    let startup = super::startup("/work".to_owned(), session);
    let machine = crate::app::Machine {
        interface: Some(super::Interface {
            display: Arc::clone(display),
            startup,
        }),
        ..place.machine(Box::new(with_key), Box::new(ScriptedTransport::new([])))
    };
    let store = crate::app::open_store(&place.paths.data).await.unwrap();
    let observer = Rc::new(Notices(Arc::clone(display)));
    let (mut app, plugins) = App::prepare(
        machine,
        RunMode::Server,
        observer,
        store,
        Rc::new(crate::app::TokioTimer),
    )
    .await
    .unwrap();
    app.show(None);
    app.load_plugins(&plugins).await;
    app
}

/// A test plugin whose root view draws the newest notice on the first row and the root below it. The views of yuke
/// draw no notice until the toasts come.
const BOARD: &str = "export function apply(ctx) {
  const tui = ctx.get('tui');
  tui.wrapRoot((mount, inner) => ({
    layout: (size) => [{ view: inner, rect: { column: 0, row: 1, width: size.width, height: size.height - 1 } }],
    draw: (canvas) => {
      const notice = tui.notices.list().at(-1);
      if (notice !== undefined) canvas.text(0, 0, `${notice.level} ${notice.source}: ${notice.text}`);
    },
  }));
}";

#[tokio::test(flavor = "local")]
async fn the_console_of_a_plugin_reaches_the_screen_as_a_notice() {
    let place = Place::new("tui", "console_notice");
    place.plugin("board", BOARD);
    place.plugin(
        "talker",
        "export function apply() { console.info('hello from a plugin'); }",
    );
    std::fs::write(
        place.paths.config.join("config.json"),
        r#"{ "plugins": ["board", "talker"] }"#,
    )
    .unwrap();
    let (display, output) = display();

    let app = started(&place, &display).await;

    output.shows("info console: hello from a plugin").await;
    app.shutdown().await;
}

#[tokio::test(flavor = "local")]
async fn the_reload_command_asks_the_host_for_a_reload_with_the_snapshot() {
    let place = Place::new("tui", "reload_command");
    place.plugin(
        "reloader",
        "export function apply(ctx) { ctx.get('tui').commands.run('core:reload'); }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["reloader"] }"#).unwrap();
    let (display, mut requests) = Display::new(
        Size { columns: 20, rows: 3 },
        Box::new(Output::default()),
        Capabilities::default(),
    )
    .unwrap();

    let app = started(&place, &display).await;

    let request = requests.try_recv().unwrap();
    let kvik_tui::DisplayRequest::Host(value) = request else {
        panic!("not a host request: {request:?}");
    };
    let super::HostRequest::Reload { snapshot } = serde_json::from_value(value).unwrap();
    // The bundled chat is the main view, so the snapshot keeps it.
    let snapshot: serde_json::Value = serde_json::from_str(&snapshot).unwrap();
    assert_eq!(snapshot["main"]["owner"], "chat");
    app.shutdown().await;
}

/// A plugin whose main view shows its saved id, or `new`.
const NOTES: &str = "export function apply(ctx) {
  const tui = ctx.get('tui');
  if (tui === undefined) return;
  // One surface per plugin: a second call gives the same one.
  if (ctx.get('tui') !== tui) throw new Error('two surfaces');
  tui.setMain((mount, saved) => ({
    draw: (canvas) => { canvas.text(0, 0, `note ${saved?.id ?? 'new'}`); },
    snapshot: () => saved,
  }));
}";

#[tokio::test(flavor = "local")]
async fn a_plugin_main_view_gets_its_saved_value_after_a_reload() {
    let place = Place::new("tui", "reload_snapshot");
    place.plugin("notes", NOTES);
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["notes"] }"#).unwrap();
    let (display, output) = display();
    let mut app = started(&place, &display).await;
    // The plugin loads after the bundled chat, so its main view wins.
    output.shows("note new").await;

    let snapshot = r#"{"main":{"owner":"notes","state":{"id":4}}}"#;
    reload(Some(&mut app), &display, snapshot.to_owned()).await;

    output.shows("note 4").await;
    app.shutdown().await;
}

#[tokio::test(flavor = "local")]
async fn the_bundled_sessions_list_opens_through_the_service_of_the_bundled_chat() {
    let place = Place::new("tui", "sessions_list");
    place.plugin(
        "opener",
        "export function apply(ctx) { const tui = ctx.get('tui'); setTimeout(() => tui.commands.run('sessions:open'), 0); }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["opener"] }"#).unwrap();
    let (display, output) = display();

    let app = started(&place, &display).await;

    // The screen of the test reads bytes, so it matches the ASCII start of the head row: the folder of the list.
    // The footer of the sessions dialog names the other scope.
    output.shows(" tab: every folder").await;
    app.shutdown().await;
}

#[tokio::test(flavor = "local")]
async fn a_bundled_plugin_checks_its_options_at_the_start_and_at_a_reload() {
    let place = Place::new("tui", "bundled_options");
    // The item shows only in the bar, so it shows that the bar loaded.
    place.plugin(
        "marker",
        "export function apply(ctx) { ctx.get('tui').status.set('marker', { text: 'marked', side: 'left' }); }",
    );
    let config = |hide: &str| {
        let text = format!(
            r#"{{ "plugins": ["marker"], "disable": ["sessions"], "bundled": {{ "bar": {{ "hide": {hide} }} }} }}"#
        );
        std::fs::write(place.paths.config.join("config.json"), text).unwrap();
    };
    config(r#""no""#);
    let (display, output) = display();
    let mut app = started(&place, &display).await;
    output.contains("Plugin bar did not load").await;
    assert!(
        output.rows().iter().all(|row| !row.contains("marked")),
        "{:?}",
        output.rows()
    );

    config("[]");
    reload(Some(&mut app), &display, r"{}".to_owned()).await;
    output.contains("marked").await;

    config(r#""no""#);
    reload(Some(&mut app), &display, r"{}".to_owned()).await;
    output.contains("Plugin bar did not load").await;
    assert!(
        output.rows().iter().all(|row| !row.contains("marked")),
        "{:?}",
        output.rows()
    );
    app.shutdown().await;
}

/// A saved session of `place` that no app holds open.
async fn saved_session(place: &Place) -> SessionId {
    let store: Arc<dyn Store> = Arc::new(place.store().await);
    let settings = SessionSettings {
        model: ModelReference {
            provider: "minimax".to_owned(),
            model: "MiniMax-M3".to_owned(),
        },
        settings: yuke_ai::RequestSettings::new(),
        folder: place.work.clone(),
    };
    let mut session = Session::new(store, settings, Vec::new(), None);
    session.save().await.unwrap();
    session.id()
}

#[tokio::test(flavor = "local")]
async fn the_chat_opens_the_session_of_the_startup() {
    let place = Place::new("tui", "start_session");
    let id = saved_session(&place).await;
    place.plugin(
        "opened",
        "export function apply(ctx) { ctx.addListener('session.opened', (data) => console.info(`opened ${data.sessionId}`)); }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["opened"] }"#).unwrap();
    let (display, output) = display();

    let app = started_on(&place, &display, Some(id)).await;

    output.contains(&format!("opened {id}")).await;
    assert_eq!(app.sessions().get(id).await.unwrap().state, SessionState::Idle);
    app.shutdown().await;
}

/// A test plugin whose root view draws `tui.startup` as JSON.
const STARTUP: &str = "export function apply(ctx) {
  const tui = ctx.get('tui');
  tui.wrapRoot(() => ({ draw: (canvas) => { canvas.text(0, 0, JSON.stringify(tui.startup)); } }));
}";

#[tokio::test(flavor = "local")]
async fn the_startup_gives_the_folder_the_session_and_the_version_of_the_start() {
    let place = Place::new("tui", "startup_config");
    place.plugin("startup", STARTUP);
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["startup"] }"#).unwrap();
    let id = saved_session(&place).await;
    let (display, output) = display();
    let app = started_on(&place, &display, Some(id)).await;
    let version = env!("YUKE_VERSION");
    output
        .shows(&format!(
            r#"{{"folder":"/work","sessionId":"{id}","version":"{version}"}}"#
        ))
        .await;
    app.shutdown().await;
}

#[tokio::test(flavor = "local")]
async fn a_reload_while_the_first_plugins_load_gives_a_notice() {
    let (display, _output) = display();

    reload(None, &display, "{}".to_owned()).await;

    let messages: Vec<String> = display
        .take_host_values()
        .into_iter()
        .filter_map(|value| match serde_json::from_value(value) {
            Ok(super::HostValue::Notice { notice }) => Some(notice.text),
            Err(_) => None,
        })
        .collect();
    assert_eq!(messages, ["The reload failed: yuke is still loading the plugins"]);
}

#[tokio::test(flavor = "local")]
async fn a_title_renamed_through_the_terminal_appears_in_the_picker_after_a_restart() {
    let place = Place::new("tui", "rename_session_title");
    let id = saved_session(&place).await;
    let (display, output) = display();
    let app = started_on(&place, &display, Some(id)).await;
    app.sessions()
        .rename(id, SessionTitle::new("Before rename").unwrap())
        .await
        .unwrap();
    output.shows("Message").await;

    display.send(DisplayInput::Event(Event::Paste("/rename".to_owned())));
    display.send(DisplayInput::Event(Event::Key(Key::new(Code::Enter))));
    output.contains("Before rename").await;
    display.send(DisplayInput::Event(Event::Key(Key::new(Code::Home))));
    for _ in 0..13 {
        display.send(DisplayInput::Event(Event::Key(Key::new(Code::Delete))));
    }
    display.send(DisplayInput::Event(Event::Paste("Saved from TUI".to_owned())));
    display.send(DisplayInput::Event(Event::Key(Key::new(Code::Enter))));
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if app.sessions().get(id).await.unwrap().session.title.as_deref() == Some("Saved from TUI") {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    app.shutdown().await;

    let (restarted_display, restarted_output) = self::display();
    let restarted = started_on(&place, &restarted_display, Some(id)).await;
    restarted_output.shows("Message").await;
    restarted_display.send(DisplayInput::Event(Event::Paste("/sessions".to_owned())));
    restarted_display.send(DisplayInput::Event(Event::Key(Key::new(Code::Enter))));
    restarted_output.contains("Saved from TUI").await;
    assert_eq!(
        restarted.sessions().get(id).await.unwrap().session.title.as_deref(),
        Some("Saved from TUI")
    );
    restarted.shutdown().await;
}

#[tokio::test(flavor = "local")]
async fn a_quit_during_a_reload_keeps_its_text_and_drops_the_other_requests() {
    let (sender, mut requests) = tokio::sync::mpsc::unbounded_channel();
    for request in [
        kvik_tui::DisplayRequest::Suspend,
        kvik_tui::DisplayRequest::Host(serde_json::json!({ "kind": "reload", "snapshot": "{}" })),
        kvik_tui::DisplayRequest::Quit(Some("bye".to_owned())),
    ] {
        sender.send(request).unwrap();
    }
    drop(sender);

    assert_eq!(super::quit(&mut requests).await, Some("bye".to_owned()));
    assert_eq!(super::quit(&mut requests).await, None);
}
