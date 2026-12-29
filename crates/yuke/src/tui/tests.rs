//! The interface host on a test display: notices in the core, the chat, and `/reload` with its snapshot.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;
use yuke_agent::{Session, Store};
use yuke_ai::scripted::{ScriptedTransport, Stalled};
use yuke_ai::transport::Transport;
use yuke_engine::CancellationToken;
use yuke_js::{Display, DisplayInput, DisplayRequest, Startup};
use yuke_protocol::{ModelReference, SessionId, SessionSettings, SessionState, SessionTitle};
use yuke_term::{Capabilities, Code, Event, Key, Modifiers, Size};

use super::{Running, prepare, with_unsaved};
use crate::app::Machine;
use crate::testing::{Place, with_key};

/// An output that keeps what the frames write.
#[derive(Clone, Default)]
pub(super) struct Output {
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
pub(super) fn display() -> (Arc<Display>, Output) {
    let (display, output, _requests) = display_with_requests();
    (display, output)
}

/// [`display`] with the requests to its host.
fn display_with_requests() -> (Arc<Display>, Output, mpsc::UnboundedReceiver<DisplayRequest>) {
    let output = Output::default();
    let (display, requests) = Display::new(
        Size {
            columns: u16::try_from(COLUMNS).unwrap(),
            rows: u16::try_from(ROWS).unwrap(),
        },
        Box::new(output.clone()),
        Capabilities {
            truecolor: true,
            ..Capabilities::default()
        },
        yuke_js::Interrupt::default(),
    )
    .unwrap();
    (display, output, requests)
}

/// Start the app of `place` on `display` as the interface does: show the runtime, then load the plugins.
pub(super) async fn started(place: &Place, display: &Arc<Display>) -> Running {
    started_on(place, display, None).await
}

/// [`started`] with `session` as the session of the startup.
async fn started_on(place: &Place, display: &Arc<Display>, session: Option<SessionId>) -> Running {
    let transport = ScriptedTransport::new([]);
    started_with(place, display, session, Box::new(transport)).await
}

/// [`started_on`] with the model of `transport`.
async fn started_with(
    place: &Place,
    display: &Arc<Display>,
    session: Option<SessionId>,
    transport: Box<dyn Transport>,
) -> Running {
    let startup = Startup {
        server: None,
        folder: "/work".to_owned(),
        session_id: session,
        version: env!("YUKE_VERSION").to_owned(),
    };
    let machine = Machine {
        // As in `run`, a quit of the display stops the server parts.
        interrupt: display.interrupt().clone(),
        ..place.machine(Box::new(with_key), transport)
    };
    let store = crate::app::open_store(&place.paths.data).await.unwrap();
    let (interface, plugins) = prepare(display, machine, store, startup).await.unwrap();
    interface.app.load_plugins(plugins).await;
    interface
}

/// Type `/reload` and `argument` in the chat, and send it. The command is there from the start.
fn type_reload(display: &Display, argument: &str) {
    display.send(DisplayInput::Event(Event::Paste(format!("/reload{argument}"))));
    display.send(DisplayInput::Event(Event::Key(Key::new(Code::Enter))));
}

/// Load the plugins of `interface` again, as `/reload` does.
async fn reload(interface: &Running) {
    interface.app.reload(&CancellationToken::new(), || {}).await.unwrap();
}

/// A test plugin whose root view draws the newest notice on the first row and the root below it. The views of yuke
/// draw no notice until the toasts come.
const BOARD: &str = "export function apply(ctx) {
  const tui = ctx.tui;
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
    place.tui_plugin("board", BOARD);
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

    let interface = started(&place, &display).await;

    output.shows("info console: hello from a plugin").await;
    interface.stop().await;
}

/// A plugin whose main view shows its saved id, or `new`. A reload saves the next id.
const NOTES: &str = "export function apply(ctx) {
  const tui = ctx.tui;
  tui.setMain((mount, saved) => ({
    draw: (canvas) => { canvas.text(0, 0, `note ${saved?.id ?? 'new'}`); },
    snapshot: () => ({ id: (saved?.id ?? 3) + 1 }),
  }));
}";

#[tokio::test(flavor = "local")]
async fn a_plugin_main_view_gets_its_saved_value_after_a_reload() {
    let place = Place::new("tui", "reload_snapshot");
    place.tui_plugin("notes", NOTES);
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["notes"] }"#).unwrap();
    let (display, output) = display();
    let interface = started(&place, &display).await;
    // The plugin loads after the bundled chat, so its main view wins.
    output.shows("note new").await;

    reload(&interface).await;
    output.shows("note 4").await;
    reload(&interface).await;

    output.shows("note 5").await;
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn the_load_of_a_terminal_part_waits_for_its_new_server_part_at_the_start_and_at_a_reload() {
    let place = Place::new("tui", "load_request");
    let write = |answer: &str| {
        place.plugin_parts(
            "asker",
            &[
                (
                    "server",
                    &format!("export function apply(ctx) {{ ctx.setRequestHandler('hello', () => '{answer}'); }}"),
                ),
                (
                    "tui",
                    "export async function apply(ctx) {
                       const text = await ctx.server.request('hello');
                       ctx.tui.wrapRoot(() => ({ draw: (canvas) => canvas.text(0, 0, text) }));
                     }",
                ),
            ],
        );
    };
    write("the first answer");
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["asker"] }"#).unwrap();
    let (display, output) = display();
    let interface = started(&place, &display).await;
    output.contains("the first answer").await;
    write("the second answer");

    reload(&interface).await;

    output.contains("the second answer").await;
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn the_parts_of_a_plugin_share_no_module_and_only_the_server_part_can_call_a_model() {
    let place = Place::new("tui", "own_engines");
    place.plugin_parts(
        "halves",
        &[
            (
                "server",
                "import { seen } from './shared.ts';
                 export function apply(ctx) {
                   seen.push('server');
                   ctx.setRequestHandler('seen', () => seen);
                 }",
            ),
            (
                "tui",
                "import { generateText } from 'yuke:ai';
                 import { seen } from './shared.ts';
                 export async function apply(ctx) {
                   seen.push('tui');
                   const model = { provider: 'minimax', model: 'MiniMax-M3' };
                   const failure = await generateText({ model, prompt: 'hi' }).catch(String);
                   const lines = [JSON.stringify([seen, await ctx.server.request('seen')]), failure];
                   ctx.tui.wrapRoot(() => ({
                     draw: (canvas) => lines.forEach((line, row) => canvas.text(0, row, line)),
                   }));
                 }",
            ),
        ],
    );
    let shared = place.paths.config.join("halves/shared.ts");
    std::fs::write(shared, "export const seen: string[] = [];").unwrap();
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["halves"] }"#).unwrap();
    let (display, output) = display();

    let interface = started(&place, &display).await;

    output.shows(r#"[["tui"],["server"]]"#).await;
    output
        .shows("Error: only the server part of a plugin can call a model")
        .await;
    interface.stop().await;
}

/// A busy server part holds the thread of the app, and this test with it. So another thread types, and it tells what the
/// screen showed while the server was busy.
#[tokio::test(flavor = "local")]
async fn the_interface_takes_keys_and_draws_while_a_server_part_is_busy() {
    let place = Place::new("tui", "busy_server");
    let go = place.work.join("go");
    place.plugin(
        "busy",
        &format!(
            "import {{ stat }} from 'yuke:fs';
             export function apply() {{
               const timer = setInterval(() => stat('{}').then(() => {{
                 clearInterval(timer);
                 const end = Date.now() + 2000;
                 while (Date.now() < end) {{}}
               }}, () => {{}}), 10);
             }}",
            go.display()
        ),
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["busy"] }"#).unwrap();
    let (display, output) = display();
    let interface = started(&place, &display).await;
    output.contains("Message").await;
    let (keys, screen) = (Arc::clone(&display), output.clone());
    std::fs::write(&go, "").unwrap();
    let started = std::time::Instant::now();
    let typist = std::thread::spawn(move || {
        // The server is busy for two seconds from now.
        std::thread::sleep(Duration::from_millis(500));
        for character in "typed".chars() {
            keys.send(DisplayInput::Event(Event::Key(Key {
                text: character.to_string(),
                ..Key::new(Code::Char(character))
            })));
        }
        while !screen.rows().iter().any(|row| row.contains("typed")) {
            if started.elapsed() > Duration::from_secs(5) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Some(started.elapsed())
    });

    // The thread of the app is busy during this sleep.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let free = started.elapsed();
    let shown = tokio::task::spawn_blocking(move || typist.join().unwrap())
        .await
        .unwrap();

    assert!(
        free > Duration::from_millis(1900),
        "the server part was not busy: {free:?}"
    );
    let shown = shown.expect("the screen never showed the text");
    assert!(shown < Duration::from_millis(1500), "the text came after {shown:?}");
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_quit_stops_a_server_part_that_never_ends_and_the_app_still_shuts_down() {
    let place = Place::new("tui", "endless_server");
    let (go, ended) = (place.work.join("go"), place.work.join("ended"));
    place.plugin(
        "endless",
        &format!(
            "import {{ stat, writeTextFile }} from 'yuke:fs';
             export function apply() {{
               const timer = setInterval(() => stat('{}').then(() => {{
                 clearInterval(timer);
                 while (true) {{}}
               }}, () => {{}}), 10);
               return () => writeTextFile('{}', 'the cleanup ran');
             }}",
            go.display(),
            ended.display()
        ),
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["endless"] }"#).unwrap();
    let (display, output, mut requests) = display_with_requests();
    let interface = started(&place, &display).await;
    output.contains("Message").await;
    let (keys, free) = (
        Arc::clone(&display),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    let seen = Arc::clone(&free);
    let typist = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        for _ in 0..2 {
            keys.send(DisplayInput::Event(Event::Key(Key {
                modifiers: Modifiers::CTRL,
                ..Key::new(Code::Char('c'))
            })));
        }
        for _ in 0..1000 {
            if seen.load(std::sync::atomic::Ordering::SeqCst) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // Without the interrupt of the quit, the test itself would never end.
        keys.interrupt().arm(Duration::ZERO);
        false
    });
    std::fs::write(&go, "").unwrap();

    // As the host does. The thread of the app is in the loop until the quit stops it.
    assert_eq!(requests.recv().await, Some(DisplayRequest::Quit(None)));
    free.store(true, std::sync::atomic::Ordering::SeqCst);
    display.interrupt().disarm();
    interface.stop().await;

    assert_eq!(std::fs::read_to_string(&ended).unwrap(), "the cleanup ran");
    let in_time = tokio::task::spawn_blocking(move || typist.join().unwrap())
        .await
        .unwrap();
    assert!(in_time, "the quit did not stop the server part");
}

#[tokio::test(flavor = "local")]
async fn options_that_no_part_of_a_plugin_takes_give_a_notice_and_options_of_one_part_do_not() {
    let place = Place::new("tui", "unused_options");
    let takes = "export const optionsSchema = { type: 'object', properties: { color: { type: 'string' } } };";
    let plain = "export function apply() {}";
    place.plugin_parts("lost", &[("server", plain), ("tui", plain)]);
    place.plugin_parts("above", &[("server", &format!("{takes}{plain}")), ("tui", plain)]);
    place.plugin_parts("below", &[("server", plain), ("tui", &format!("{takes}{plain}"))]);
    let item = |name: &str| serde_json::json!({ "path": name, "options": { "color": "red" } });
    let config = serde_json::json!({ "plugins": [item("lost"), item("above"), item("below")] });
    std::fs::write(place.paths.config.join("config.json"), config.to_string()).unwrap();
    let (display, output) = display();

    let interface = started(&place, &display).await;

    output.contains("The terminal part of plugin lost did not load").await;
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_notice_of_a_new_plugin_during_a_reload_shows_in_the_new_interface() {
    let place = Place::new("tui", "reload_notice");
    place.plugin(
        "talker",
        "export function apply(ctx) {
           ctx.notify('warn', 'the server part speaks');
           // The old interface has the time to take the notice.
           return new Promise((done) => setTimeout(done, 100));
         }",
    );
    std::fs::write(place.paths.config.join("config.json"), "{}").unwrap();
    let (display, output) = display();
    let interface = started(&place, &display).await;
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["talker"] }"#).unwrap();

    reload(&interface).await;
    yuke_js::wait_for_settled().await;

    output.contains("the server part speaks").await;
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_reload_during_a_load_that_never_ends_replaces_it_and_loses_no_cleanup() {
    let place = Place::new("tui", "reload_quit");
    let ended = place.work.join("ended");
    let write = |version: &str, load: &str| {
        let source = format!(
            "import {{ writeTextFile }} from 'yuke:fs';
             export async function apply() {{
               {load}
               return () => writeTextFile('{}', '{version} ', {{ append: true }});
             }}",
            ended.display()
        );
        // The new terminal part never ends its load.
        let tui = if load.is_empty() {
            format!(
                "export function apply(ctx) {{
                   ctx.tui.wrapRoot(() => ({{ draw: (canvas) => canvas.text(0, 0, 'the {version} part draws') }}));
                 }}"
            )
        } else {
            "export async function apply(ctx) {
               ctx.notify('warn', 'the new part loads');
               await new Promise(() => {});
             }"
            .to_owned()
        };
        place.plugin_parts("closer", &[("server", &source), ("tui", &tui)]);
    };
    write("old", "");
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["closer"] }"#).unwrap();
    let (display, output) = display();
    let interface = started(&place, &display).await;
    output.contains("the old part draws").await;
    write("new", "await undefined;");

    reload(&interface).await;
    // The load of the new terminal part has started.
    output.contains("the new part loads").await;
    write("last", "");
    reload(&interface).await;
    output.contains("the last part draws").await;
    interface.stop().await;

    assert_eq!(std::fs::read_to_string(&ended).unwrap(), "old new last ");
}

#[tokio::test(flavor = "local")]
async fn the_bundled_sessions_list_opens_through_the_service_of_the_bundled_chat() {
    let place = Place::new("tui", "sessions_list");
    place.tui_plugin(
        "opener",
        "export function apply(ctx) { const tui = ctx.tui; setTimeout(() => tui.commands.run('sessions:open'), 0); }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["opener"] }"#).unwrap();
    let (display, output) = display();

    let interface = started(&place, &display).await;

    // The screen of the test reads bytes, so it matches the ASCII start of the head row: the folder of the list.
    // The footer of the sessions dialog names the other scope.
    output.shows(" tab: every folder").await;
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_bundled_plugin_checks_its_options_at_the_start_and_at_a_reload() {
    let place = Place::new("tui", "bundled_options");
    // The item shows only in the bar, so it shows that the bar loaded.
    place.tui_plugin(
        "marker",
        "export function apply(ctx) { ctx.tui.status.set('marker', { text: 'marked', side: 'left' }); }",
    );
    let config = |hide: &str| {
        let text = format!(
            r#"{{ "plugins": ["marker"], "disable": ["sessions"], "bundled": {{ "bar": {{ "hide": {hide} }} }} }}"#
        );
        std::fs::write(place.paths.config.join("config.json"), text).unwrap();
    };
    config(r#""no""#);
    let (display, output) = display();
    let interface = started(&place, &display).await;
    output.contains("Plugin bar did not load").await;
    assert!(
        output.rows().iter().all(|row| !row.contains("marked")),
        "{:?}",
        output.rows()
    );

    config("[]");
    reload(&interface).await;
    output.contains("marked").await;

    config(r#""no""#);
    reload(&interface).await;
    until(async || output.rows().iter().all(|row| !row.contains("marked"))).await;
    output.contains("Plugin bar did not load").await;
    interface.stop().await;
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

    let interface = started_on(&place, &display, Some(id)).await;

    output.contains(&format!("opened {id}")).await;
    assert_eq!(
        interface.app.sessions().get(id).await.unwrap().state,
        SessionState::Idle
    );
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_terminal_part_gets_the_code_of_an_error_so_it_knows_that_a_session_is_gone() {
    let place = Place::new("tui", "error_code");
    place.tui_plugin(
        "reader",
        &format!(
            "export function apply(ctx) {{
               ctx.get('sessions').get('{}').catch((error) => ctx.notify('warn', `${{error instanceof Error}} ${{error.code}}`));
             }}",
            SessionId::generate()
        ),
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["reader"] }"#).unwrap();
    let (display, output) = display();
    let interface = started(&place, &display).await;

    output
        .contains(&format!("true {}", yuke_protocol::ResponseError::SESSION_NOT_FOUND))
        .await;
    interface.stop().await;
}

/// A test plugin whose root view draws `tui.startup` as JSON.
const STARTUP: &str = "export function apply(ctx) {
  const tui = ctx.tui;
  tui.wrapRoot(() => ({ draw: (canvas) => { canvas.text(0, 0, JSON.stringify(tui.startup)); } }));
}";

#[tokio::test(flavor = "local")]
async fn the_startup_gives_the_folder_the_session_and_the_version_of_the_start() {
    let place = Place::new("tui", "startup_config");
    place.tui_plugin("startup", STARTUP);
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["startup"] }"#).unwrap();
    let id = saved_session(&place).await;
    let (display, output) = display();
    let interface = started_on(&place, &display, Some(id)).await;
    let version = env!("YUKE_VERSION");
    output
        .shows(&format!(
            r#"{{"folder":"/work","sessionId":"{id}","version":"{version}"}}"#
        ))
        .await;
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_title_renamed_through_the_terminal_appears_in_the_picker_after_a_restart() {
    let place = Place::new("tui", "rename_session_title");
    let id = saved_session(&place).await;
    // The banner loads after the bundled plugins, so it shows that their commands are there.
    banner(&place, "ready");
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["banner"] }"#).unwrap();
    let (display, output) = display();
    let interface = started_on(&place, &display, Some(id)).await;
    interface
        .app
        .sessions()
        .rename(id, SessionTitle::new("Before rename").unwrap())
        .await
        .unwrap();
    output.shows("ready").await;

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
            if interface.app.sessions().get(id).await.unwrap().session.title.as_deref() == Some("Saved from TUI") {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    interface.stop().await;

    let (restarted_display, restarted_output) = self::display();
    let restarted = started_on(&place, &restarted_display, Some(id)).await;
    restarted_output.shows("ready").await;
    restarted_display.send(DisplayInput::Event(Event::Paste("/sessions".to_owned())));
    restarted_display.send(DisplayInput::Event(Event::Key(Key::new(Code::Enter))));
    restarted_output.contains("Saved from TUI").await;
    assert_eq!(
        restarted.app.sessions().get(id).await.unwrap().session.title.as_deref(),
        Some("Saved from TUI")
    );
    restarted.stop().await;
}

/// A plugin whose terminal part draws `text` on the first row, above the chat.
fn banner(place: &Place, text: &str) {
    place.tui_plugin(
        "banner",
        &format!(
            "export function apply(ctx) {{
               ctx.tui.wrapRoot((mount, inner) => ({{
                 layout: (size) => [{{ view: inner, rect: {{ column: 0, row: 1, width: size.width, height: size.height - 1 }} }}],
                 draw: (canvas) => canvas.text(0, 0, '{text}'),
               }}));
             }}"
        ),
    );
}

#[tokio::test(flavor = "local")]
async fn a_reload_of_the_terminal_parts_needs_no_end_of_a_turn_and_loses_no_typed_text() {
    let place = Place::new("tui", "reload_tui_during_a_turn");
    let id = saved_session(&place).await;
    let closed = place.work.join("closed");
    banner(&place, "the first banner");
    place.plugin(
        "keeper",
        &format!(
            "import {{ writeTextFile }} from 'yuke:fs';
             export function apply() {{ return () => writeTextFile('{}', 'closed'); }}",
            closed.display()
        ),
    );
    std::fs::write(
        place.paths.config.join("config.json"),
        r#"{ "plugins": ["banner", "keeper"] }"#,
    )
    .unwrap();
    let (display, output) = display();
    let interface = started_with(&place, &display, Some(id), Box::new(Stalled)).await;
    output.shows("the first banner").await;
    display.send(DisplayInput::Event(Event::Paste("work".to_owned())));
    display.send(DisplayInput::Event(Event::Key(Key::new(Code::Enter))));
    let state = async || interface.app.sessions().get(id).await.unwrap().state;
    until(async || state().await == SessionState::Running).await;
    banner(&place, "the second banner");

    type_reload(&display, " tui");
    display.send(DisplayInput::Event(Event::Paste("a draft of the user".to_owned())));

    output.shows("the second banner").await;
    output.contains("a draft of the user").await;
    assert_eq!(state().await, SessionState::Running);
    assert!(!closed.exists(), "the server part stopped");
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_reload_waits_for_the_work_of_the_old_view_which_draws_and_takes_keys_until_then() {
    let place = Place::new("tui", "reload_waits_for_the_view");
    place.tui_plugin(
        "notes",
        "export function apply(ctx) {
           ctx.tui.setMain((mount, saved) => {
             let text = 'new';
             const { promise, resolve } = Promise.withResolvers();
             let waits = saved === null;
             return {
               focusable: true,
               draw: (canvas) => canvas.text(0, 0, `${saved === null ? 'first' : `after ${saved}`}: ${text}`),
               onPaste: (event) => {
                 text = event.text;
                 if (text === 'end') { waits = false; resolve(); }
                 ctx.tui.requestFrame();
                 return true;
               },
               waitForIdle: () => (waits ? promise : undefined),
               snapshot: () => { ctx.notify('warn', 'told at the snapshot'); return text; },
             };
           });
         }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["notes"] }"#).unwrap();
    let (display, output) = display();
    let interface = started(&place, &display).await;
    output.shows("first: new").await;

    reload(&interface).await;
    // The new engine is ready long before the text comes, and the old view still draws it.
    tokio::time::sleep(Duration::from_millis(500)).await;
    display.send(DisplayInput::Event(Event::Paste("typed".to_owned())));
    output.shows("first: typed").await;
    display.send(DisplayInput::Event(Event::Paste("end".to_owned())));

    output.shows("after end: new").await;
    output.contains("told at the snapshot").await;
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_lone_surrogate_in_a_drawn_text_a_title_and_a_copy_reaches_the_terminal_as_a_replacement_character() {
    let place = Place::new("tui", "lone_surrogates");
    place.tui_plugin(
        "broken",
        r"export function apply(ctx) {
           ctx.tui.wrapRoot(() => ({ draw: (canvas) => canvas.text(0, 0, 'text \ud800.') }));
           ctx.tui.setTitle(() => 'title \ud800.');
           ctx.tui.clipboard.writeText('\ud800');
         }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["broken"] }"#).unwrap();
    let (display, output) = display();
    let interface = started(&place, &display).await;

    output.shows("text \u{fffd}.").await;
    let written = String::from_utf8(output.bytes.lock().unwrap().clone()).unwrap();
    assert!(written.contains("title \u{fffd}."), "{written:?}");
    // The base64 of U+FFFD in UTF-8.
    assert!(written.contains("\x1b]52;c;77+9\x07"), "{written:?}");
    interface.stop().await;
}

#[test]
fn the_unsaved_text_goes_out_with_an_error_and_without_control_characters() {
    let text = "a\tb\r\nc \u{1b}[31mred\u{7} \u{9b}2J \u{1b}]52;c;eA==\u{1b}\\ é\u{7f}";
    let ended = with_unsaved(Err("the terminal input ended".to_owned()), Some(text.to_owned()));
    assert_eq!(
        ended,
        Err(
            "the terminal input ended\nThe interface had this unsaved text:\na\tb\nc [31mred 2J ]52;c;eA==\\ é"
                .to_owned()
        )
    );
    assert_eq!(with_unsaved(Err("no".to_owned()), None), Err("no".to_owned()));
    // A quit of the user drops the draft on purpose.
    assert_eq!(with_unsaved(Ok(None), Some("draft".to_owned())), Ok(None));
}

#[tokio::test(flavor = "local")]
async fn the_stop_of_the_interface_gives_the_draft_of_the_chat() {
    for draft in [Some("a draft of the user"), None] {
        let place = Place::new("tui", "stop_gives_the_draft");
        let (display, output) = display();
        let interface = started(&place, &display).await;
        output.shows("Message").await;
        if let Some(draft) = draft {
            display.send(DisplayInput::Event(Event::Paste(draft.to_owned())));
            output.contains(draft).await;
        }

        let unsaved = interface.stop().await;

        assert_eq!(unsaved.as_deref(), draft);
    }
}

#[tokio::test(flavor = "local")]
async fn a_reload_during_a_turn_waits_for_its_end_and_then_loads_both_parts() {
    let place = Place::new("tui", "reload_after_a_turn");
    let id = saved_session(&place).await;
    banner(&place, "the first banner");
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["banner"] }"#).unwrap();
    let (display, output) = display();
    let interface = started_with(&place, &display, Some(id), Box::new(Stalled)).await;
    output.shows("the first banner").await;
    display.send(DisplayInput::Event(Event::Paste("work".to_owned())));
    display.send(DisplayInput::Event(Event::Key(Key::new(Code::Enter))));
    let state = async || interface.app.sessions().get(id).await.unwrap().state;
    until(async || state().await == SessionState::Running).await;
    banner(&place, "the second banner");

    type_reload(&display, "");
    output.contains("The reload waits for the running turns").await;
    output.shows("the first banner").await;
    interface.app.sessions().cancel(id);

    output.shows("the second banner").await;
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_reload_of_the_terminal_parts_keeps_a_reload_that_waits_for_a_turn() {
    let place = Place::new("tui", "reload_tui_during_a_waiting_reload");
    let id = saved_session(&place).await;
    banner(&place, "the first banner");
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["banner"] }"#).unwrap();
    let (display, output) = display();
    let interface = started_with(&place, &display, Some(id), Box::new(Stalled)).await;
    output.shows("the first banner").await;
    display.send(DisplayInput::Event(Event::Paste("work".to_owned())));
    display.send(DisplayInput::Event(Event::Key(Key::new(Code::Enter))));
    let state = async || interface.app.sessions().get(id).await.unwrap().state;
    until(async || state().await == SessionState::Running).await;
    type_reload(&display, "");
    output.contains("The reload waits for the running turns").await;
    banner(&place, "the second banner");
    type_reload(&display, " tui");
    output.shows("the second banner").await;

    // The waiting reload reads the file, so its failure shows that it still runs.
    std::fs::write(place.paths.config.join("config.json"), "{").unwrap();
    interface.app.sessions().cancel(id);

    output.contains("The reload failed").await;
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn the_new_terminal_parts_do_not_wait_for_the_cleanups_of_the_old_server_parts() {
    let place = Place::new("tui", "reload_slow_cleanup");
    let go = place.work.join("go");
    banner(&place, "the first banner");
    place.plugin(
        "slow",
        &format!(
            "import {{ stat }} from 'yuke:fs';
             export function apply() {{
               return async () => {{
                 while (!(await stat('{}').then(() => true, () => false))) await new Promise((done) => setTimeout(done, 5));
               }};
             }}",
            go.display()
        ),
    );
    std::fs::write(
        place.paths.config.join("config.json"),
        r#"{ "plugins": ["banner", "slow"] }"#,
    )
    .unwrap();
    let (display, output) = display();
    let interface = started(&place, &display).await;
    output.shows("the first banner").await;
    banner(&place, "the second banner");

    {
        let mut reload = std::pin::pin!(reload(&interface));
        tokio::select! {
            () = &mut reload => panic!("the cleanup ended"),
            () = output.shows("the second banner") => {}
        }
        std::fs::write(&go, "").unwrap();
        reload.await;
    }
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_reload_during_the_load_of_another_one_loads_the_later_change() {
    let place = Place::new("tui", "reload_during_a_reload");
    let go = place.work.join("go");
    let slow = |waits: bool| {
        place.plugin(
            "slow",
            &format!(
                "import {{ stat }} from 'yuke:fs';
                 export async function apply(ctx) {{
                   ctx.notify('warn', 'the load started');
                   while ({waits} && !(await stat('{}').then(() => true, () => false))) await new Promise((done) => setTimeout(done, 5));
                 }}",
                go.display()
            ),
        );
    };
    banner(&place, "unused");
    std::fs::write(place.paths.config.join("config.json"), "{}").unwrap();
    let (display, output) = display();
    let interface = started(&place, &display).await;
    output.shows("Message").await;
    slow(true);
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["slow"] }"#).unwrap();
    type_reload(&display, "");
    output.contains("the load started").await;

    // The first reload read the config, so only the second one finds the banner.
    banner(&place, "the later change");
    std::fs::write(
        place.paths.config.join("config.json"),
        r#"{ "plugins": ["slow", "banner"] }"#,
    )
    .unwrap();
    type_reload(&display, "");
    // The composer is empty again after the command.
    until(async || output.rows().iter().all(|row| !row.contains("/reload"))).await;
    std::fs::write(&go, "").unwrap();

    output.shows("the later change").await;
    interface.stop().await;
}

/// Wait until `holds` gives true.
async fn until(mut holds: impl AsyncFnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !holds().await {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
}

/// Start the plugin `stuck` with the parts `parts`, stop the interface, and give the time of the stop and the notices.
async fn stop_with(name: &str, parts: &[(&str, &str)]) -> (Duration, Vec<String>) {
    let place = Place::new("tui", name);
    place.plugin_parts("stuck", parts);
    banner(&place, "ready");
    std::fs::write(
        place.paths.config.join("config.json"),
        r#"{ "plugins": ["stuck", "banner"] }"#,
    )
    .unwrap();
    let (display, output) = display();
    let interface = started(&place, &display).await;
    output.shows("ready").await;
    let start = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(30), interface.stop())
        .await
        .expect("the stop never ends");
    let notices = display.take_notices().into_iter();
    (
        start.elapsed(),
        notices
            .map(|notice| format!("{}: {}", notice.source, notice.text))
            .collect(),
    )
}

const LATE: &str = "stuck: The cleanup of the plugin did not end in 5 seconds, so yuke goes on without it";

#[tokio::test(flavor = "local")]
async fn a_stop_goes_on_after_the_limit_of_a_cleanup_that_never_ends_in_each_part() {
    let waits = "export function apply() { return () => new Promise(() => {}); }";

    let (took, notices) = stop_with("cleanup_waits", &[("server", waits), ("tui", waits)]).await;

    assert_eq!(notices, [LATE, LATE]);
    assert!(took >= Duration::from_secs(10), "{took:?}");
}

#[tokio::test(flavor = "local")]
async fn a_stop_goes_on_after_the_limit_of_a_cleanup_that_loops_in_each_part() {
    let loops = "export function apply() { return () => { while (true) {} }; }";

    let (_, notices) = stop_with("cleanup_loops", &[("server", loops), ("tui", loops)]).await;

    assert_eq!(notices, [LATE, LATE]);
}

#[tokio::test(flavor = "local")]
async fn a_loop_in_an_abort_listener_stops_and_the_cleanup_of_the_plugin_still_runs() {
    let listens = "export function apply(ctx) {
      ctx.signal.addEventListener('abort', () => { while (true) {} });
      return () => ctx.notify('warn', 'the cleanup ran');
    }";

    let (_, notices) = stop_with("abort_loops", &[("server", listens), ("tui", listens)]).await;

    let part = [
        "stuck: The abort listener of the plugin did not end in 5 seconds, so yuke goes on without it",
        "stuck: the cleanup ran",
    ];
    assert_eq!(notices, [part, part].concat());
}

#[tokio::test(flavor = "local")]
async fn a_loop_after_an_await_in_a_cleanup_stops_at_the_limit_and_the_next_cleanup_still_runs() {
    let place = Place::new("tui", "cleanup_loops_late");
    let ended = place.work.join("ended");
    // The cleanups run from the newest plugin to the oldest.
    place.plugin(
        "older",
        &format!(
            "import {{ writeTextFile }} from 'yuke:fs';
             export function apply() {{ return () => writeTextFile('{}', 'the cleanup ran'); }}",
            ended.display()
        ),
    );
    place.plugin(
        "stuck",
        "export function apply() { return async () => { await new Promise((done) => setTimeout(done, 5)); while (true) {} }; }",
    );
    std::fs::write(
        place.paths.config.join("config.json"),
        r#"{ "plugins": ["older", "stuck"] }"#,
    )
    .unwrap();
    let (display, _output) = display();
    let interface = started(&place, &display).await;

    tokio::time::timeout(Duration::from_secs(30), interface.stop())
        .await
        .unwrap();

    assert_eq!(std::fs::read_to_string(&ended).unwrap(), "the cleanup ran");
}

#[tokio::test(flavor = "local")]
async fn ctrl_c_stops_a_loop_of_a_terminal_part_and_the_interface_takes_keys_again() {
    let place = Place::new("tui", "terminal_loop");
    let looping = place.work.join("looping");
    place.tui_plugin(
        "stuck",
        &format!(
            "import {{ writeTextFile }} from 'yuke:fs';
             export function apply(ctx) {{
               ctx.tui.commands.add({{ name: 'loop', slash: 'loop', run: () => {{
                 void writeTextFile('{}', '').then(() => {{ while (true) {{}} }});
               }} }});
             }}",
            looping.display()
        ),
    );
    banner(&place, "ready");
    std::fs::write(
        place.paths.config.join("config.json"),
        r#"{ "plugins": ["stuck", "banner"] }"#,
    )
    .unwrap();
    let (display, output) = display();
    let interface = started(&place, &display).await;
    output.shows("ready").await;
    display.send(DisplayInput::Event(Event::Paste("/loop".to_owned())));
    display.send(DisplayInput::Event(Event::Key(Key::new(Code::Enter))));
    until(async || looping.exists()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    // A lock key does not hide the ctrl+c.
    display.send(DisplayInput::Event(Event::Key(Key {
        modifiers: Modifiers::CTRL | Modifiers::CAPS_LOCK,
        ..Key::new(Code::Char('c'))
    })));
    display.send(DisplayInput::Event(Event::Paste("typed after the loop".to_owned())));

    output.contains("typed after the loop").await;
    output.contains("A plugin blocked the interface").await;
    interface.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_stop_ends_a_loop_of_a_terminal_part() {
    let place = Place::new("tui", "terminal_loop_at_stop");
    let looping = place.work.join("looping");
    place.tui_plugin(
        "stuck",
        &format!(
            "import {{ writeTextFile }} from 'yuke:fs';
             export function apply() {{ void writeTextFile('{}', '').then(() => {{ while (true) {{}} }}); }}",
            looping.display()
        ),
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["stuck"] }"#).unwrap();
    let (display, _output) = display();
    let interface = started(&place, &display).await;
    until(async || looping.exists()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    tokio::time::timeout(Duration::from_secs(4), interface.stop())
        .await
        .unwrap();
}
