//! The terminal module `kvik:internal/term`: the frame loop on a test display.
#![expect(clippy::unwrap_used, clippy::expect_used, reason = "a test fails by panicking")]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use base64::Engine;
use kvik_term::{
    Button, Capabilities, Code, Direction, Event, Key, Modifiers, Mouse, MouseKind, Pixels, Rgb, Size, WindowSize,
};
use rquickjs::{Ctx, FromJs, Module, Object, Promise, Value};
use tokio::sync::mpsc;

/// The size of a terminal of `columns` × `rows` cells that reports no pixels.
fn window(columns: u16, rows: u16) -> WindowSize {
    WindowSize {
        cells: Size { columns, rows },
        cell_pixels: None,
    }
}

/// A terminal with 24-bit color and no kitty images, outside tmux, that gave no background.
const TRUECOLOR: Capabilities = Capabilities {
    background: None,
    truecolor: true,
    tmux: false,
    kitty_images: false,
};

use kvik::error::caught;
use kvik::{Options, Runtime, ScriptError};
use kvik_tui::{Display, DisplayInput, DisplayRequest, Tui};

/// An output that keeps what the frames write, and wakes a waiter at each flush. A closed gate holds each write, as a
/// slow terminal does, and a planned failure fails the next write.
/// A new empty folder for the test `name`, below the temporary folder.
fn folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir()
        .join(format!("kvik-tui-tests-{}", std::process::id()))
        .join(name);
    match std::fs::remove_dir_all(&folder) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        result => result.unwrap(),
    }
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// A runtime with its cache in `folder`, which sends its faults to `faults`.
async fn runtime(folder: &Path, faults: mpsc::UnboundedSender<ScriptError>) -> Runtime {
    let runtime = Runtime::new_with(Options {
        cache: Some(folder.join("cache")),
        ..Options::default()
    })
    .await
    .unwrap();
    runtime.set_fault_function(move |fault| {
        // A test that reads no faults drops the receiver.
        _ = faults.send(fault);
    });
    runtime
}

/// Run the body of an async function, and return the value of its promise.
async fn evaluate<T>(runtime: &Runtime, body: &str) -> Result<T, kvik::Error>
where
    T: for<'js> FromJs<'js> + 'static,
{
    let source = format!("(async () => {{ {body} }})()");
    runtime
        .with(async move |ctx: Ctx<'_>| {
            let promise: Promise<'_> = caught(&ctx, ctx.eval(source))?;
            caught(&ctx, promise.into_future::<T>().await)
        })
        .await
}

/// The next fault. A missing fault fails the test after five seconds.
async fn next_fault(faults: &mut mpsc::UnboundedReceiver<ScriptError>) -> ScriptError {
    tokio::time::timeout(Duration::from_secs(5), faults.recv())
        .await
        .unwrap()
        .unwrap()
}

/// A JavaScript function `names(calls)`: the name of the error that each call throws, or `none`.
const NAMES: &str = "const names = (calls) => calls.map((call) => {
       try { call(); return 'none'; } catch (error) { return error.name; }
     }).join(' ');";

#[derive(Clone, Default)]
struct Output {
    bytes: Arc<Mutex<Vec<u8>>>,
    flushed: Arc<tokio::sync::Notify>,
    gate: Arc<(Mutex<bool>, Condvar)>,
    fail: Arc<AtomicBool>,
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let (closed, opened) = &*self.gate;
        drop(opened.wait_while(closed.lock().unwrap(), |closed| *closed).unwrap());
        if self.fail.swap(false, Ordering::SeqCst) {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        self.bytes.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.flushed.notify_one();
        Ok(())
    }
}

impl Output {
    /// The text that reached the output, after `display` wrote each frame.
    fn text(&self, display: &Display) -> String {
        display.hold(|| String::from_utf8_lossy(&self.bytes.lock().unwrap()).into_owned())
    }

    /// Forget the text that reached the output, after `display` wrote each frame.
    fn clear(&self, display: &Display) {
        display.hold(|| self.bytes.lock().unwrap().clear());
    }

    /// The text that reached the output so far, with no wait for the display.
    fn written(&self) -> String {
        String::from_utf8_lossy(&self.bytes.lock().unwrap()).into_owned()
    }

    /// Wait until the output holds `part` the `count`th time. A missing part fails the test after five seconds.
    async fn until(&self, part: &str, count: usize) {
        let seen = tokio::time::timeout(Duration::from_secs(5), async {
            while self.written().matches(part).count() < count {
                self.flushed.notified().await;
            }
        })
        .await;
        assert!(seen.is_ok(), "no {count} × {part:?} in {:?}", self.written());
    }

    /// Hold each later write until [`Output::open`].
    fn close(&self) {
        *self.gate.0.lock().unwrap() = true;
    }

    /// Let the writes go on.
    fn open(&self) {
        *self.gate.0.lock().unwrap() = false;
        self.gate.1.notify_all();
    }

    /// Wait until the runtime of `runtime` drew `count` frames. A requested frame waits for the frame interval, so the
    /// wait wakes at each flush of the output.
    async fn frames(&self, runtime: &Runtime, count: i32) {
        let drawn = tokio::time::timeout(Duration::from_secs(5), async {
            while evaluate::<i32>(runtime, "return frames;").await.unwrap() < count {
                self.flushed.notified().await;
            }
        })
        .await;
        assert!(drawn.is_ok(), "the runtime did not draw {count} frames");
    }
}

/// Put the `term` of `kvik:internal/term` on the global object. Only the host imports an internal module.
async fn global_term(runtime: &Runtime) {
    runtime
        .handle()
        .with(async move |ctx: Ctx<'_>| {
            let promise = caught(&ctx, Module::import(&ctx, "kvik:internal/term"))?;
            let namespace = caught(&ctx, promise.into_future::<Object<'_>>().await)?;
            let term = caught(&ctx, namespace.get::<_, Value<'_>>("term"))?;
            caught(&ctx, ctx.globals().set("term", term))
        })
        .await
        .unwrap();
}

/// Run `body` in a new runtime with no display and the global `term`, as the body of an async function.
async fn run_without_display(name: &str, body: &str) -> String {
    let (faults, _received) = mpsc::unbounded_channel();
    let runtime = runtime(&folder(name), faults).await;
    kvik_tui::install(&runtime, None).await.unwrap();
    global_term(&runtime).await;
    evaluate::<String>(&runtime, body).await.unwrap()
}

/// The runtime, its reports, its display, the output of the display, and the requests of the JavaScript.
type Started = (
    Runtime,
    mpsc::UnboundedReceiver<ScriptError>,
    Arc<Display>,
    Output,
    mpsc::UnboundedReceiver<DisplayRequest>,
);

/// Start a hidden runtime on a 20×3 display, with the global `term`, and run its frame loop. The handler keeps each event
/// in `seen` and counts the frames in `frames`. Each frame shows `globalThis.cursor`.
async fn hidden(name: &str) -> (Started, Tui) {
    let folder = folder(name);
    let output = Output::default();
    let size = Size { columns: 20, rows: 3 };
    let (display, requests) = Display::new(size, Box::new(output.clone()), TRUECOLOR).unwrap();
    let (sender, reports) = mpsc::unbounded_channel();
    let (runtime, tui) = on_display(&folder, Arc::clone(&display), sender).await;
    global_term(&runtime).await;
    evaluate::<()>(
        &runtime,
        "globalThis.seen = [];
         globalThis.frames = 0;
         term.run({
           event: (event) => { seen.push(event); },
           draw: () => { frames += 1; term.text(0, 0, `frame ${frames}`, undefined, 0, term.width); term.cursor(globalThis.cursor); },
         });",
    )
    .await
    .unwrap();
    ((runtime, reports, display, output, requests), tui)
}

/// A runtime that sends its faults to `faults`, with a terminal interface on `display`.
async fn on_display(
    folder: &Path,
    display: Arc<Display>,
    faults: mpsc::UnboundedSender<ScriptError>,
) -> (Runtime, Tui) {
    let runtime = runtime(folder, faults).await;
    let tui = kvik_tui::install(&runtime, Some(display)).await.unwrap();
    (runtime, tui)
}

/// [`hidden`], shown with no snapshot. The call returns after the output wrote the start frame, so the next input draws
/// at once.
async fn started(name: &str) -> Started {
    let ((runtime, reports, display, output, requests), mut tui) = hidden(name).await;
    tui.show(None);
    kvik::wait_for_settled().await;
    assert!(evaluate::<bool>(&runtime, "return frames === 1;").await.unwrap());
    // The writer is a thread of its own, so a wait for the tasks does not wait for it.
    display.hold(|| ());
    (runtime, reports, display, output, requests)
}

fn host_value(text: &str) -> DisplayInput {
    DisplayInput::Host(serde_json::json!({ "text": text }))
}

fn key(character: char) -> DisplayInput {
    let mut key = Key::new(Code::Char(character));
    key.text = character.to_string();
    DisplayInput::Event(Event::Key(key))
}

fn wheel(direction: Direction, column: u16) -> DisplayInput {
    DisplayInput::Event(Event::Mouse(Mouse {
        column,
        row: 0,
        kind: MouseKind::Scroll(direction),
        modifiers: Modifiers::NONE,
    }))
}

#[tokio::test(flavor = "local")]
async fn a_cursor_shape_reaches_the_terminal_and_an_unknown_shape_throws() {
    let (runtime, _reports, display, output, _requests) = started("a_cursor_shape_reaches_the_terminal").await;
    output.clear(&display);
    evaluate::<()>(
        &runtime,
        "globalThis.cursor = { column: 2, row: 1, shape: 'bar' }; term.requestFrame();",
    )
    .await
    .unwrap();
    output.frames(&runtime, 2).await;
    kvik::wait_for_settled().await;
    assert_eq!(evaluate::<i32>(&runtime, "return frames;").await.unwrap(), 2);
    assert!(
        output.text(&display).contains("\x1b[2;3H\x1b[6 q\x1b[?25h"),
        "{:?}",
        output.text(&display)
    );
}

#[tokio::test(flavor = "local")]
async fn a_runtime_draws_and_takes_input_only_after_the_show() {
    let ((runtime, _reports, display, output, _requests), mut tui) =
        hidden("a_runtime_draws_and_takes_input_only_after_the_show").await;
    display.send(key('a'));
    kvik::wait_for_settled().await;
    assert_eq!(
        evaluate::<String>(&runtime, "return `${seen.length} ${frames}`;")
            .await
            .unwrap(),
        "0 0"
    );
    assert_eq!(output.text(&display), "");

    tui.show(Some(r#"{"main":2}"#.to_owned()));
    kvik::wait_for_settled().await;
    assert!(
        evaluate::<bool>(&runtime, "return seen.length === 2 && frames === 1;")
            .await
            .unwrap()
    );
    let text = evaluate::<String>(
        &runtime,
        "return `${JSON.stringify(seen[0])} ${seen[1].type}:${seen[1].character}`;",
    )
    .await
    .unwrap();
    assert_eq!(text, r#"{"type":"start","snapshot":"{\"main\":2}"} key:a"#);
    assert!(output.text(&display).contains("frame 1"), "{:?}", output.text(&display));
}

#[tokio::test(flavor = "local")]
async fn a_host_value_comes_as_an_event_with_its_value() {
    let (runtime, _reports, display, _output, _requests) =
        started("a_host_value_comes_as_an_event_with_its_value").await;
    display.send(host_value("the index is stale"));
    kvik::wait_for_settled().await;
    assert!(evaluate::<bool>(&runtime, "return seen.length === 2;").await.unwrap());
    assert_eq!(
        evaluate::<String>(&runtime, "return JSON.stringify(seen[1]);")
            .await
            .unwrap(),
        r#"{"type":"host","value":{"text":"the index is stale"}}"#
    );
}

#[tokio::test(flavor = "local")]
async fn take_host_values_gives_the_waiting_host_values_and_drops_the_other_inputs() {
    let (display, _requests) =
        Display::new(Size { columns: 20, rows: 3 }, Box::new(Output::default()), TRUECOLOR).unwrap();
    display.send(key('a'));
    display.send(host_value("first"));
    display.send(DisplayInput::Event(Event::Resize(window(30, 4))));
    display.send(host_value("second"));

    assert_eq!(
        display.take_host_values(),
        [
            serde_json::json!({ "text": "first" }),
            serde_json::json!({ "text": "second" })
        ]
    );
    assert_eq!(display.take_host_values(), Vec::<serde_json::Value>::new());
}

#[tokio::test(flavor = "local")]
async fn a_batch_of_inputs_draws_one_frame() {
    let (runtime, _reports, display, _output, _requests) = started("a_batch_of_inputs_draws_one_frame").await;
    for character in ['a', 'b', 'c'] {
        display.send(key(character));
    }
    kvik::wait_for_settled().await;
    assert!(evaluate::<bool>(&runtime, "return seen.length === 4;").await.unwrap());
    let text = evaluate::<String>(
        &runtime,
        "return seen.slice(1).map((event) => event.character).concat([frames]).join(' ');",
    )
    .await
    .unwrap();
    assert_eq!(text, "a b c 2");
}

#[tokio::test(flavor = "local")]
async fn a_redraw_draws_a_frame_at_once_and_gives_the_handler_no_event() {
    let (runtime, _reports, display, _output, _requests) = started("a_redraw_draws_a_frame_at_once").await;
    // The start frame was just drawn, so an asked frame would wait for the frame limit.
    display.send(DisplayInput::Redraw);
    kvik::wait_for_settled().await;
    let text = evaluate::<String>(&runtime, "return `${frames} ${seen.length}`;")
        .await
        .unwrap();
    assert_eq!(text, "2 1");
}

#[tokio::test(flavor = "local")]
async fn a_slow_output_skips_frames_but_not_events_and_its_end_draws_the_last_state() {
    let (runtime, _reports, display, output, _requests) = started("a_slow_output_skips_frames").await;
    display.hold(|| ());
    output.close();
    display.send(key('a'));
    kvik::wait_for_settled().await;
    // The frame of `a` waits in the writer, so the key after it draws no frame, but its event comes.
    display.send(key('b'));
    kvik::wait_for_settled().await;
    let text = evaluate::<String>(
        &runtime,
        "return `${seen.slice(1).map((event) => event.character).join('')} ${frames}`;",
    )
    .await
    .unwrap();
    assert_eq!(text, "ab 2");

    output.open();
    display.hold(|| ());
    kvik::wait_for_settled().await;
    assert_eq!(evaluate::<i32>(&runtime, "return frames;").await.unwrap(), 3);
    // The frame changes only the digit of its count.
    let written = output.text(&display);
    assert!(written.ends_with("\x1b[1;7H3\x1b[0m\x1b[?2026l"), "{written:?}");
}

#[tokio::test(flavor = "local")]
async fn the_frame_after_a_failed_write_writes_every_cell() {
    let (runtime, _reports, display, output, _requests) = started("the_frame_after_a_failed_write").await;
    output.fail.store(true, Ordering::SeqCst);
    display.send(key('a'));
    kvik::wait_for_settled().await;
    output.clear(&display);
    display.send(key('b'));
    kvik::wait_for_settled().await;
    assert_eq!(evaluate::<i32>(&runtime, "return frames;").await.unwrap(), 3);
    // A frame that changes only its text would not move to the blank last row.
    let written = output.text(&display);
    assert!(
        written.contains("frame 3") && written.contains("\x1b[3;1H"),
        "{written:?}"
    );
}

#[tokio::test(flavor = "local")]
async fn a_copy_reaches_the_terminal() {
    let (runtime, _reports, display, output, _requests) = started("a_copy_reaches_the_terminal").await;
    output.clear(&display);
    evaluate::<()>(&runtime, "term.copy('hi');").await.unwrap();
    assert_eq!(output.text(&display), "\x1b]52;c;aGk=\x07");
}

#[tokio::test(flavor = "local")]
async fn a_hold_runs_after_the_waiting_frames_reach_the_output() {
    let (_runtime, _reports, display, output, _requests) = started("a_hold_runs_after_the_waiting_frames").await;
    display.hold(|| ());
    output.close();
    display.send(key('a'));
    kvik::wait_for_settled().await;
    assert!(!output.written().contains("\x1b[1;7H2"), "{:?}", output.written());
    let opener = output.clone();
    let opened = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        opener.open();
    });
    assert!(display.hold(|| output.written().contains("\x1b[1;7H2")));
    opened.join().unwrap();
}

#[tokio::test(flavor = "local")]
async fn asks_for_frames_give_one_frame() {
    let (runtime, _reports, _display, output, _requests) = started("asks_for_frames_give_one_frame").await;
    evaluate::<()>(&runtime, "term.requestFrame(); term.requestFrame(5);")
        .await
        .unwrap();
    output.frames(&runtime, 2).await;
    kvik::wait_for_settled().await;
    assert_eq!(evaluate::<i32>(&runtime, "return frames;").await.unwrap(), 2);
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(50)).await;
    tokio::time::resume();
    kvik::wait_for_settled().await;
    assert_eq!(evaluate::<i32>(&runtime, "return frames;").await.unwrap(), 2);
}

#[tokio::test(flavor = "local")]
async fn the_frame_of_an_input_answers_an_ask_of_its_handler() {
    let (runtime, _reports, display, _output, _requests) = started("the_frame_of_an_input_answers_an_ask").await;
    evaluate::<()>(
        &runtime,
        "const keep = seen.push.bind(seen); seen.push = (event) => { term.requestFrame(); return keep(event); };",
    )
    .await
    .unwrap();
    display.send(key('a'));
    kvik::wait_for_settled().await;
    assert_eq!(evaluate::<i32>(&runtime, "return frames;").await.unwrap(), 2);
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(50)).await;
    tokio::time::resume();
    kvik::wait_for_settled().await;
    assert_eq!(evaluate::<i32>(&runtime, "return frames;").await.unwrap(), 2);
}

#[tokio::test(flavor = "local")]
async fn an_ask_of_the_draw_gives_the_next_frame() {
    let (runtime, _reports, _display, output, _requests) = started("an_ask_of_the_draw_gives_the_next_frame").await;
    evaluate::<()>(
        &runtime,
        "globalThis.drawn = 0;
         const keep = term.text;
         term.text = (...args) => { drawn += 1; if (drawn < 3) term.requestFrame(); return keep(...args); };
         term.requestFrame();",
    )
    .await
    .unwrap();
    output.frames(&runtime, 4).await;
    kvik::wait_for_settled().await;
    assert_eq!(evaluate::<i32>(&runtime, "return frames;").await.unwrap(), 4);
}

#[tokio::test(flavor = "local")]
async fn a_focus_event_says_whether_the_window_has_the_focus() {
    let (runtime, _reports, display, _output, _requests) = started("a_focus_event_says_whether").await;
    display.send(DisplayInput::Event(Event::FocusLost));
    display.send(DisplayInput::Event(Event::FocusGained));
    kvik::wait_for_settled().await;
    assert!(evaluate::<bool>(&runtime, "return seen.length === 3;").await.unwrap());
    let text = evaluate::<String>(
        &runtime,
        "return seen.slice(1).map((event) => `${event.type}:${event.focused}`).join(' ');",
    )
    .await
    .unwrap();
    assert_eq!(text, "focus:false focus:true");
}

#[tokio::test(flavor = "local")]
async fn a_motion_with_no_button_reaches_the_handler_and_draws_only_when_it_asks() {
    let (runtime, _reports, display, output, _requests) = started("a_motion_with_no_button").await;
    let motion = || {
        DisplayInput::Event(Event::Mouse(Mouse {
            column: 3,
            row: 1,
            kind: MouseKind::Motion,
            modifiers: Modifiers::NONE,
        }))
    };
    display.send(motion());
    kvik::wait_for_settled().await;
    assert_eq!(evaluate::<i32>(&runtime, "return seen.length;").await.unwrap(), 2);
    assert_eq!(evaluate::<i32>(&runtime, "return frames;").await.unwrap(), 1);

    evaluate::<()>(
        &runtime,
        "const keep = seen.push.bind(seen);
         seen.push = (event) => { term.requestFrame(); return keep(event); };",
    )
    .await
    .unwrap();
    display.send(motion());
    output.frames(&runtime, 2).await;

    evaluate::<()>(&runtime, "delete seen.push;").await.unwrap();
    display.send(motion());
    display.send(key('a'));
    output.frames(&runtime, 3).await;
}

#[tokio::test(flavor = "local")]
async fn a_mouse_event_gives_column_row_button_action_and_modifiers() {
    let (runtime, _reports, display, _output, _requests) = started("a_mouse_event_gives_column_row").await;
    display.send(DisplayInput::Event(Event::Mouse(Mouse {
        column: 3,
        row: 1,
        kind: MouseKind::Drag(Button::Left),
        modifiers: Modifiers::CTRL,
    })));
    kvik::wait_for_settled().await;
    assert!(evaluate::<bool>(&runtime, "return seen.length === 2;").await.unwrap());
    assert_eq!(
        evaluate::<String>(&runtime, "return JSON.stringify(seen[1]);")
            .await
            .unwrap(),
        r#"{"type":"mouse","column":3,"row":1,"button":"left","action":"drag","modifiers":{"shift":false,"alt":false,"ctrl":true,"super":false,"hyper":false,"meta":false}}"#
    );
}

#[tokio::test(flavor = "local")]
async fn a_throwing_handler_reports_and_the_next_event_runs() {
    let (runtime, mut reports, display, _output, _requests) =
        started("a_throwing_handler_reports_and_the_next_event_runs").await;
    evaluate::<()>(
        &runtime,
        "const keep = seen.push.bind(seen);
         let thrown = false;
         seen.push = (event) => { if (!thrown) { thrown = true; throw new Error('a broken handler'); } return keep(event); };",
    )
    .await
    .unwrap();
    display.send(key('a'));
    let fault = next_fault(&mut reports).await;
    assert!(fault.message.contains("a broken handler"), "{fault:?}");
    display.send(key('b'));
    kvik::wait_for_settled().await;
    assert!(evaluate::<bool>(&runtime, "return seen.length === 2;").await.unwrap());
    assert_eq!(
        evaluate::<String>(&runtime, "return seen[1].character;").await.unwrap(),
        "b"
    );
}

#[tokio::test(flavor = "local")]
async fn each_event_of_a_batch_comes_alone_with_the_state_of_its_time() {
    let folder = folder("each_event_of_a_batch_comes_alone_with_the_state_of_its_time");
    let (display, _requests) =
        Display::new(Size { columns: 20, rows: 3 }, Box::new(Output::default()), TRUECOLOR).unwrap();
    let (sender, _reports) = mpsc::unbounded_channel();
    let (runtime, mut tui) = on_display(&folder, Arc::clone(&display), sender).await;
    tui.show(None);
    global_term(&runtime).await;
    // The inputs wait for `term.run`, so they come in one batch after the start event.
    for input in [
        wheel(Direction::Up, 1),
        wheel(Direction::Up, 1),
        DisplayInput::Event(Event::Resize(window(30, 4))),
        DisplayInput::Event(Event::Resize(window(40, 5))),
    ] {
        display.send(input);
    }
    evaluate::<()>(
        &runtime,
        "globalThis.seen = [];
         term.run({ event: (event) => { seen.push(`${event.type}@${term.width}`); }, draw() {} });",
    )
    .await
    .unwrap();
    kvik::wait_for_settled().await;
    assert!(evaluate::<bool>(&runtime, "return seen.length === 5;").await.unwrap());
    let text = evaluate::<String>(&runtime, "return seen.join(' ');").await.unwrap();
    assert_eq!(text, "start@20 mouse@20 mouse@20 resize@30 resize@40");
}

#[tokio::test(flavor = "local")]
async fn a_resize_sets_the_size_before_its_event_and_writes_every_cell() {
    let (runtime, _reports, display, output, _requests) = started("a_resize_sets_the_size_before_its_event").await;
    evaluate::<()>(&runtime, "globalThis.widths = []; const keep = seen.push.bind(seen); seen.push = (event) => { widths.push(term.width); return keep(event); };")
        .await
        .unwrap();
    output.clear(&display);
    display.send(DisplayInput::Event(Event::Resize(window(30, 4))));
    kvik::wait_for_settled().await;
    assert!(
        evaluate::<bool>(&runtime, "return seen.length === 2 && frames === 2;")
            .await
            .unwrap()
    );
    let text = evaluate::<String>(
        &runtime,
        "return `${seen[1].w}x${seen[1].h} ${widths[0]} ${term.height}`;",
    )
    .await
    .unwrap();
    assert_eq!(text, "30x4 30 4");
    // The resize writes every cell of the new size: the frame text, and also row 4.
    let written = output.text(&display);
    assert!(written.contains("frame 2"), "{written:?}");
    assert!(written.contains("\x1b[4;1H"), "{written:?}");
}

#[tokio::test(flavor = "local")]
async fn quit_suspend_and_a_host_request_reach_the_host_and_a_scheme_change_asks_for_the_background() {
    let (runtime, _reports, display, output, mut requests) = started("quit_and_suspend_reach_the_host").await;
    evaluate::<()>(
        &runtime,
        "term.quit(); term.quit('bye'); term.suspend(); term.askHost({ kind: 'reload', snapshot: '{}' });",
    )
    .await
    .unwrap();
    assert_eq!(requests.recv().await, Some(DisplayRequest::Quit(None)));
    assert_eq!(
        requests.recv().await,
        Some(DisplayRequest::Quit(Some("bye".to_owned())))
    );
    assert_eq!(requests.recv().await, Some(DisplayRequest::Suspend));
    assert_eq!(
        requests.recv().await,
        Some(DisplayRequest::Host(
            serde_json::json!({ "kind": "reload", "snapshot": "{}" })
        ))
    );
    output.clear(&display);
    display.send(DisplayInput::Event(Event::SchemeChanged));
    // The scheme change gives the handler no event, so the key is the next event.
    display.send(key('x'));
    kvik::wait_for_settled().await;
    assert!(evaluate::<bool>(&runtime, "return seen.length === 2;").await.unwrap());
    assert!(
        output.text(&display).starts_with("\x1b]11;?\x1b\\"),
        "{:?}",
        output.text(&display)
    );
    assert_eq!(
        evaluate::<String>(&runtime, "return seen[1].type;").await.unwrap(),
        "key"
    );
}

#[tokio::test(flavor = "local")]
async fn a_background_event_comes_only_when_the_class_changes() {
    let (runtime, _reports, display, _output, _requests) =
        started("a_background_event_comes_only_when_the_class_changes").await;
    let black = Rgb {
        red: 0,
        green: 0,
        blue: 0,
    };
    let white = Rgb {
        red: 255,
        green: 255,
        blue: 255,
    };
    for color in [black, white, white] {
        display.send(DisplayInput::Event(Event::Background(color)));
    }
    display.send(key('x'));
    kvik::wait_for_settled().await;
    assert!(evaluate::<bool>(&runtime, "return seen.length === 3;").await.unwrap());
    let text = evaluate::<String>(
        &runtime,
        "return `${seen[1].background} ${term.background} ${seen[2].type}`;",
    )
    .await
    .unwrap();
    assert_eq!(text, "light light key");
}

#[tokio::test(flavor = "local")]
async fn a_frame_asked_before_the_run_waits_for_it() {
    let folder = folder("a_frame_asked_before_the_run_waits_for_it");
    let (display, _requests) =
        Display::new(Size { columns: 20, rows: 3 }, Box::new(Output::default()), TRUECOLOR).unwrap();
    let (sender, _reports) = mpsc::unbounded_channel();
    let (runtime, mut tui) = on_display(&folder, display, sender).await;
    tui.show(None);
    global_term(&runtime).await;
    evaluate::<()>(&runtime, "term.requestFrame();").await.unwrap();
    kvik::wait_for_settled().await;
    evaluate::<()>(
        &runtime,
        "globalThis.frames = 0; term.run({ event() {}, draw() { frames += 1; } });",
    )
    .await
    .unwrap();
    kvik::wait_for_settled().await;
    assert!(evaluate::<bool>(&runtime, "return frames === 1;").await.unwrap());
}

#[tokio::test(flavor = "local")]
async fn term_run_runs_once_and_draws_need_a_display() {
    let (runtime, _reports, _display, _output, _requests) = started("term_run_runs_once").await;
    let second = evaluate::<String>(
        &runtime,
        &format!("{NAMES} return names([() => term.run({{ event() {{}}, draw() {{}} }})]);"),
    )
    .await
    .unwrap();
    assert_eq!(second, "TypeError");

    let without = run_without_display(
        "draws_need_a_display",
        &format!(
            "{NAMES}
             return names([() => term.text(0, 0, 'a', undefined, 0, 9), () => term.run({{ event() {{}}, draw() {{}} }}), () => term.width]);"
        ),
    )
    .await;
    assert_eq!(without, "Error Error Error");
}

#[tokio::test(flavor = "local")]
async fn styles_take_indices_hex_colors_and_reset() {
    let (runtime, _reports, _display, _output, _requests) = started("styles_take_indices_hex_colors_and_reset").await;
    let names = evaluate::<String>(
        &runtime,
        &format!(
            "{NAMES}
             return names([
               () => term.text(0, 0, 'a', {{ fg: 256 }}, 0, 9), () => term.text(0, 0, 'a', {{ fg: '#12345' }}, 0, 9),
               () => term.text(0, 0, 'a', {{ fg: '#12+456' }}, 0, 9), () => term.text(0, 0, 'a', {{ fg: 'red' }}, 0, 9),
               () => term.text(0, 0, 'a', {{ bold: 1 }}, 0, 9),
               () => term.text(0, 0, 'a', {{ fg: 3, bg: '#102030', ul: 9, bold: true }}, 0, 9),
               () => term.text(0, 0, 'a', {{ bg: 'reset' }}, 0, 9), () => term.text(0, 0, 'a', null, 0, 9),
               () => term.text(0, 0, '\\ud800', undefined, 0, 9),
             ]);"
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        names,
        "TypeError TypeError TypeError TypeError none none none none none"
    );
}

/// A PNG of 4 × 2 pixels.
const PNG: &str = "137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 4, 0, 0, 0, 2, 8, 2, 0, 0, 0, 240, \
    202, 234, 52, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 71, 12, 72, 236, 255, 0, 103, 178, 7, 249, \
    38, 56, 227, 143, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130";

/// A runtime on a display of 20 × 3 cells with `capabilities`, the native module on the global `native`, and the
/// output of the display. Its folder is named `name`.
async fn image_runtime(name: &str, capabilities: Capabilities) -> (Runtime, Tui, Arc<Display>, Output) {
    let folder = folder(name);
    let output = Output::default();
    let size = Size { columns: 20, rows: 3 };
    let (display, _requests) = Display::new(size, Box::new(output.clone()), capabilities).unwrap();
    let (sender, _reports) = mpsc::unbounded_channel();
    let (runtime, tui) = on_display(&folder, Arc::clone(&display), sender).await;
    global_term(&runtime).await;
    runtime
        .handle()
        .with(async move |ctx: Ctx<'_>| {
            let promise = caught(&ctx, Module::import(&ctx, "kvik:internal/tui/native"))?;
            let native = caught(&ctx, promise.into_future::<Object<'_>>().await)?;
            caught(&ctx, ctx.globals().set("native", native))
        })
        .await
        .unwrap();
    (runtime, tui, display, output)
}

#[tokio::test(flavor = "local")]
async fn only_a_drawn_image_uploads_and_it_gets_a_placement_for_each_new_size_before_its_cells() {
    let images = Capabilities {
        kitty_images: true,
        ..TRUECOLOR
    };
    let (runtime, mut tui, display, output) = image_runtime("only_a_drawn_image_uploads", images).await;
    evaluate::<()>(
        &runtime,
        &format!(
            "const image = await native.termCreateImage(Uint8Array.from([{PNG}]));
             globalThis.hidden = await native.termCreateImage(Uint8Array.from([{PNG}]));
             globalThis.image = image;
             globalThis.width = 4;
             globalThis.frames = 0;
             term.run({{
               event() {{}},
               // The number makes each frame new, so each one reaches the output.
               draw: () => {{
                 frames += 1;
                 term.text(0, 2, String(frames), undefined, 0, 20);
                 native.termImage(0, 0, image.id, width, 1, [0, 0, 20, 3]);
               }},
             }});
             return [image.width, image.height];"
        ),
    )
    .await
    .unwrap();
    tui.show(None);
    // The first draw decodes the image, and the frame after the decode shows it.
    output.until("\u{10eeee}", 1).await;
    evaluate::<()>(&runtime, "width = 6; term.requestFrame();")
        .await
        .unwrap();
    output.until("c=6,r=1", 1).await;
    evaluate::<()>(
        &runtime,
        "native.termDeleteImage(image.id); native.termDeleteImage(hidden.id);",
    )
    .await
    .unwrap();
    let written = output.text(&display);
    let count = |part: &str| written.matches(part).count();
    // The hidden image never draws, so it never decodes, never uploads, and needs no delete.
    assert_eq!(
        [
            count("\x1b_Ga=t,f=100"),
            count("c=4,r=1"),
            count("c=6,r=1"),
            count("\x1b_Ga=d,d=I")
        ],
        [1, 1, 1, 1],
        "{written:?}"
    );
    let upload = written.find("\x1b_Ga=t").unwrap();
    let placement = written.find("\x1b_Ga=p,U=1").unwrap();
    assert!(
        upload < placement && placement < written.find('\u{10eeee}').unwrap(),
        "{written:?}"
    );
}

#[tokio::test(flavor = "local")]
async fn an_image_without_kitty_images_draws_half_blocks_of_two_pixels_for_each_cell() {
    let (runtime, mut tui, display, output) = image_runtime("an_image_draws_half_blocks", TRUECOLOR).await;
    // The PNG has a red row over a blue row, so each cell shows red over blue.
    evaluate::<()>(
        &runtime,
        &format!(
            "const image = await native.termCreateImage(Uint8Array.from([{PNG}]));
             globalThis.frames = 0;
             term.run({{
               event() {{}},
               draw: () => {{ frames += 1; native.termImage(1, 0, image.id, 4, 1, [0, 0, 3, 3]); }},
             }});"
        ),
    )
    .await
    .unwrap();
    tui.show(None);
    output.until("▀", 2).await;
    let written = output.text(&display);
    // The clip ends at the column 3, so 2 of the 4 cells show, and no kitty command goes.
    assert!(
        written.contains("\x1b[0;38;2;255;0;0;48;2;0;0;255m▀▀\x1b[0m"),
        "{written:?}"
    );
    assert!(!written.contains("\x1b_G"), "{written:?}");
}

#[tokio::test(flavor = "local")]
async fn after_a_suspend_only_a_drawn_kitty_image_uploads_again_before_its_placement() {
    let images = Capabilities {
        kitty_images: true,
        ..TRUECOLOR
    };
    let (runtime, mut tui, display, output) = image_runtime("after_a_suspend_only_a_drawn_image", images).await;
    let shown = evaluate::<u32>(
        &runtime,
        &format!(
            "const shown = await native.termCreateImage(Uint8Array.from([{PNG}]));
             const hidden = await native.termCreateImage(Uint8Array.from([{PNG}]));
             globalThis.both = true;
             globalThis.frames = 0;
             term.run({{
               event() {{}},
               draw: () => {{
                 frames += 1;
                 term.text(0, 2, String(frames), undefined, 0, 20);
                 native.termImage(0, 0, shown.id, 4, 1, [0, 0, 20, 3]);
                 if (both) native.termImage(5, 0, hidden.id, 4, 1, [0, 0, 20, 3]);
               }},
             }});
             return shown.id;"
        ),
    )
    .await
    .unwrap();
    tui.show(None);
    // Each image shows: a cell of each carries its row and its column.
    output.until("\u{10eeee}\u{0305}\u{0305}", 2).await;
    evaluate::<()>(&runtime, "both = false;").await.unwrap();
    output.clear(&display);
    display.forget_kitty_images();
    evaluate::<()>(&runtime, "term.requestFrame();").await.unwrap();
    output.until("\x1b_Ga=p,U=1", 1).await;
    let written = output.text(&display);
    // The hidden image does not draw, so it does not upload.
    let upload = format!("\x1b_Ga=t,f=100,q=2,i={shown},");
    assert_eq!(written.matches("\x1b_Ga=t,f=100").count(), 1, "{written:?}");
    assert!(
        written.find(&upload).expect(&written) < written.find("\x1b_Ga=p").unwrap(),
        "{written:?}"
    );
}

/// The bytes of a black PNG of `width` × `height` pixels, as a list for JavaScript.
fn png_of(width: u32, height: u32) -> String {
    let mut png = Vec::new();
    image::RgbImage::new(width, height)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    png.iter().map(u8::to_string).collect::<Vec<_>>().join(", ")
}

#[tokio::test(flavor = "local")]
async fn a_live_image_uploads_each_frame_again_with_its_id_in_a_synchronized_block_that_places_it() {
    let images = Capabilities {
        kitty_images: true,
        ..TRUECOLOR
    };
    let (runtime, mut tui, display, output) = image_runtime("a_live_image_uploads_each_frame", images).await;
    let id = evaluate::<u32>(
        &runtime,
        "globalThis.id = native.termCreateLiveImage();
         // The grid does not change after the first frame, so no render of the screen closes a synchronized block.
         term.run({
           event() {},
           draw: () => {
             term.text(0, 2, 'static', undefined, 0, 20);
             native.termImage(0, 0, id, 4, 1, [0, 0, 20, 3]);
           },
         });
         return id;",
    )
    .await
    .unwrap();
    tui.show(None);
    output.until("static", 1).await;
    // Before its first frame the image draws no cell and sends no command.
    let empty = output.text(&display);
    assert!(!empty.contains('\u{10eeee}') && !empty.contains("\x1b_G"), "{empty:?}");

    let sizes = evaluate::<Vec<Vec<u32>>>(
        &runtime,
        &format!(
            "const first = await native.termUpdateLiveImage(id, Uint8Array.from([{}]));
             const second = await native.termUpdateLiveImage(id, Uint8Array.from([{}]));
             return [[first.width, first.height], [second.width, second.height]];",
            png_of(4, 2),
            png_of(8, 4)
        ),
    )
    .await
    .unwrap();
    assert_eq!(sizes, [[4, 2], [8, 4]]);
    let written = output.text(&display);
    let upload = format!("\x1b[?2026h\x1b_Ga=t,f=100,q=2,i={id},");
    let placement = format!("\x1b_Ga=p,U=1,q=2,i={id},p=1,c=4,r=1\x1b\\");
    // Each upload is in a synchronized block that places it and ends. No delete goes.
    let blocks: Vec<&str> = written.split(&upload).skip(1).collect();
    assert_eq!(blocks.len(), 2, "{written:?}");
    for block in &blocks {
        let end = block.find("\x1b[?2026l").expect(block);
        assert!(block.find(&placement).expect(block) < end, "{block:?}");
    }
    assert_eq!(written.matches("\x1b_Ga=t").count(), 2, "{written:?}");
    assert!(!written.contains("\x1b_Ga=d"), "{written:?}");

    // After a suspend, the next draw gives the terminal the frame that shows.
    display.forget_kitty_images();
    evaluate::<()>(&runtime, "term.requestFrame();").await.unwrap();
    output.until(&format!("\x1b_Ga=t,f=100,q=2,i={id},"), 3).await;

    evaluate::<()>(&runtime, "native.termDeleteImage(id);").await.unwrap();
    assert_eq!(output.text(&display).matches("\x1b_Ga=d,d=I").count(), 1);
}

#[tokio::test(flavor = "local")]
async fn a_live_image_shows_only_the_newest_frame_and_the_replaced_updates_resolve_without_a_size() {
    let images = Capabilities {
        kitty_images: true,
        ..TRUECOLOR
    };
    let (runtime, mut tui, display, output) = image_runtime("a_live_image_shows_only_the_newest", images).await;
    tui.show(None);
    // No draw runs before `term.run`, so each later update replaces the frame of the update before.
    let results = evaluate::<String>(
        &runtime,
        &format!(
            "const id = native.termCreateLiveImage();
             const first = native.termUpdateLiveImage(id, Uint8Array.from([{}]));
             const second = native.termUpdateLiveImage(id, Uint8Array.from([{}]));
             const third = native.termUpdateLiveImage(id, Uint8Array.from([{}]));
             const replaced = [await second, await first];
             term.run({{ event() {{}}, draw: () => native.termImage(0, 0, id, 4, 1, [0, 0, 20, 3]) }});
             return JSON.stringify([...replaced, await third]);",
            png_of(4, 2),
            png_of(2, 4),
            png_of(6, 2)
        ),
    )
    .await
    .unwrap();
    assert_eq!(results, r#"[null,null,{"width":6,"height":2}]"#);
    let written = output.text(&display);
    assert_eq!(written.matches("\x1b_Ga=t").count(), 1, "{written:?}");
}

#[tokio::test(flavor = "local")]
async fn a_live_frame_whose_pixels_do_not_decode_resolves_without_a_size_and_a_later_frame_shows() {
    let images = Capabilities {
        kitty_images: true,
        ..TRUECOLOR
    };
    let (runtime, mut tui, display, output) = image_runtime("a_live_frame_whose_pixels_do_not_decode", images).await;
    tui.show(None);
    // The cut PNG keeps its header, so the update starts, and the decode of its pixels fails.
    let good = png_of(4, 2);
    let bytes: Vec<&str> = good.split(", ").collect();
    let cut = bytes[..bytes.len() - 20].join(", ");
    let results = evaluate::<String>(
        &runtime,
        &format!(
            "const id = native.termCreateLiveImage();
             term.run({{ event() {{}}, draw: () => native.termImage(0, 0, id, 4, 1, [0, 0, 20, 3]) }});
             const cut = await native.termUpdateLiveImage(id, Uint8Array.from([{cut}]));
             const good = await native.termUpdateLiveImage(id, Uint8Array.from([{good}]));
             return JSON.stringify([cut, good]);"
        ),
    )
    .await
    .unwrap();
    assert_eq!(results, r#"[null,{"width":4,"height":2}]"#);
    assert_eq!(output.text(&display).matches("\x1b_Ga=t").count(), 1);
}

#[tokio::test(flavor = "local")]
async fn a_live_frame_that_shows_already_uploads_after_the_cells_of_its_frame() {
    let images = Capabilities {
        kitty_images: true,
        ..TRUECOLOR
    };
    let (runtime, mut tui, display, output) = image_runtime("a_live_frame_uploads_after_the_cells", images).await;
    let id = evaluate::<u32>(
        &runtime,
        "globalThis.id = native.termCreateLiveImage();
         globalThis.frames = 0;
         // The number changes each frame, as a key that a frame shows does.
         term.run({
           event() {},
           draw: () => {
             frames += 1;
             term.text(0, 2, `frame ${frames}`, undefined, 0, 20);
             native.termImage(0, 0, id, 4, 1, [0, 0, 20, 3]);
           },
         });
         return id;",
    )
    .await
    .unwrap();
    tui.show(None);
    output.until("frame 1", 1).await;
    // No frame draws after the one that shows the second frame, so `frames` is the number of that frame.
    let frames = evaluate::<u32>(
        &runtime,
        &format!(
            "await native.termUpdateLiveImage(id, Uint8Array.from([{}]));
             await native.termUpdateLiveImage(id, Uint8Array.from([{}]));
             return frames;",
            png_of(4, 2),
            png_of(8, 4)
        ),
    )
    .await
    .unwrap();
    let written = output.text(&display);
    let upload = format!("\x1b[?2026h\x1b_Ga=t,f=100,q=2,i={id},");
    let uploads: Vec<usize> = written.match_indices(&upload).map(|(at, _)| at).collect();
    assert_eq!(uploads.len(), 2, "{written:?}");
    // The first upload comes before the cells that show it. The second comes right after the cells of its frame.
    let first_cells = written.find('\u{10eeee}').unwrap();
    assert!(uploads[0] < first_cells, "{written:?}");
    let before_second = &written[..uploads[1]];
    assert!(before_second.ends_with("\x1b[?2026l"), "{written:?}");
    // The cells before it are those of the frame that drew it: only its changed digit goes out, at the column 7.
    let frame_start = before_second.rfind("\x1b[?2026h").unwrap();
    assert!(
        before_second[frame_start..].contains(&format!("\x1b[3;7H{frames}")),
        "{written:?}"
    );
}

/// The size in pixels of the last PNG that `written` uploads as the image `id`, in one chunk or more.
fn last_upload_size(written: &str, id: u32) -> (u32, u32) {
    let upload = format!("\x1b_Ga=t,f=100,q=2,i={id},m=");
    let mut rest = &written[written.rfind(&upload).expect(written) + upload.len()..];
    let mut data = String::new();
    loop {
        let (more, after) = rest.split_at(1);
        let end = after.find("\x1b\\").unwrap();
        data.push_str(&after[1..end]);
        if more == "0" {
            break;
        }
        rest = after[end + 2..].strip_prefix("\x1b_Gm=").unwrap();
    }
    let png = base64::prelude::BASE64_STANDARD.decode(data).unwrap();
    let image = image::load_from_memory(&png).unwrap();
    (image.width(), image.height())
}

#[tokio::test(flavor = "local")]
async fn an_image_uploads_to_fit_the_cells_of_its_first_draw_but_not_past_the_longest_side() {
    let images = Capabilities {
        kitty_images: true,
        ..TRUECOLOR
    };
    let (runtime, mut tui, display, output) = image_runtime("an_image_uploads_to_fit_its_cells", images).await;
    // A terminal tells its cell size with a resize, which the frame loop takes before its first draw.
    display.send(DisplayInput::Event(Event::Resize(WindowSize {
        cells: Size { columns: 20, rows: 3 },
        cell_pixels: Some(Pixels { width: 10, height: 10 }),
    })));
    let ids = evaluate::<Vec<u32>>(
        &runtime,
        &format!(
            "const bytes = Uint8Array.from([{}]);
             const small = await native.termCreateImage(bytes);
             const large = await native.termCreateImage(bytes);
             term.run({{
               event() {{}},
               draw: () => {{
                 native.termImage(0, 0, small.id, 2, 1, [0, 0, 20, 3]);
                 native.termImage(0, 1, large.id, 200, 100, [0, 0, 20, 3]);
               }},
             }});
             return [small.id, large.id];",
            png_of(1000, 500)
        ),
    )
    .await
    .unwrap();
    tui.show(None);
    // Each upload ends with its last chunk.
    output.until("m=0;", 2).await;
    let (small, large) = (ids[0], ids[1]);
    let written = output.text(&display);
    // 2 × 1 cells of 10 × 10 pixels hold 20 × 10 pixels.
    assert_eq!(last_upload_size(&written, small), (20, 10));
    // 200 × 100 cells hold 2000 × 1000 pixels, but the upload stays in 768 × 768.
    assert_eq!(last_upload_size(&written, large), (768, 384));
}

#[tokio::test(flavor = "local")]
async fn a_live_frame_fits_the_last_draw_with_cells_and_an_empty_draw_does_not_shrink_it() {
    let images = Capabilities {
        kitty_images: true,
        ..TRUECOLOR
    };
    let (runtime, mut tui, display, output) = image_runtime("a_live_frame_fits_the_last_draw", images).await;
    // A terminal tells its cell size with a resize, which the frame loop takes before its first draw.
    display.send(DisplayInput::Event(Event::Resize(WindowSize {
        cells: Size { columns: 20, rows: 3 },
        cell_pixels: Some(Pixels { width: 10, height: 10 }),
    })));
    let id = evaluate::<u32>(
        &runtime,
        "globalThis.id = native.termCreateLiveImage();
         globalThis.frames = 0;
         globalThis.rows = 0;
         term.run({
           event() {},
           draw: () => {
             frames += 1;
             term.text(0, 2, `frame ${frames}`, undefined, 0, 20);
             native.termImage(0, 0, id, 2, rows, [0, 0, 20, 3]);
           },
         });
         return id;",
    )
    .await
    .unwrap();
    tui.show(None);
    output.frames(&runtime, 1).await;
    let update = format!(
        "await native.termUpdateLiveImage(id, Uint8Array.from([{}]));",
        png_of(100, 50)
    );

    // No draw had cells, so the frame fits the longest side and stays whole.
    evaluate::<()>(&runtime, &update).await.unwrap();
    assert_eq!(last_upload_size(&output.text(&display), id), (100, 50));

    // A draw of 2 × 1 cells of 10 × 10 pixels fits the next frame in 20 × 10 pixels.
    let drawn = evaluate::<i32>(&runtime, "rows = 1; term.requestFrame(); return frames;")
        .await
        .unwrap();
    output.frames(&runtime, drawn + 1).await;
    evaluate::<()>(&runtime, &update).await.unwrap();
    assert_eq!(last_upload_size(&output.text(&display), id), (20, 10));

    // A draw with no row keeps that fit.
    let drawn = evaluate::<i32>(&runtime, "rows = 0; term.requestFrame(); return frames;")
        .await
        .unwrap();
    output.frames(&runtime, drawn + 1).await;
    evaluate::<()>(&runtime, &update).await.unwrap();
    assert_eq!(last_upload_size(&output.text(&display), id), (20, 10));
}

#[tokio::test(flavor = "local")]
async fn run_gives_the_tui_of_the_program_and_its_keys_quit() {
    let folder = folder("run_gives_the_tui_of_the_program_and_its_keys_quit");
    let output = Output::default();
    let (display, mut requests) =
        Display::new(Size { columns: 20, rows: 3 }, Box::new(output.clone()), TRUECOLOR).unwrap();
    let (faults, _received) = mpsc::unbounded_channel();
    let (runtime, mut tui) = on_display(&folder, Arc::clone(&display), faults).await;
    evaluate::<()>(
        &runtime,
        "const { run } = await import('kvik:tui');
         const tui = run();
         tui.setMain(() => ({ draw: (canvas) => canvas.text(0, 0, `Hello ${tui.size.width}`) }));",
    )
    .await
    .unwrap();

    tui.show(None);
    output.until("Hello 20", 1).await;
    let mut ctrl_c = Key::new(Code::Char('c'));
    ctrl_c.modifiers = Modifiers::CTRL;
    display.send(DisplayInput::Event(Event::Key(ctrl_c.clone())));
    display.send(DisplayInput::Event(Event::Key(ctrl_c)));

    assert_eq!(requests.recv().await, Some(DisplayRequest::Quit(None)));
    assert_eq!(
        evaluate::<String>(
            &runtime,
            "try { (await import('kvik:tui')).run(); return 'none'; } catch (error) { return error.message; }"
        )
        .await
        .unwrap(),
        "term.run runs once in a runtime"
    );
}
