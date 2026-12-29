//! The display of the terminal interface: the cell grid, its output, and the queues between the host and the
//! JavaScript. The host owns it, so it outlives a reload: each new runtime draws on the same display.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::{self, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::Duration;

use image::RgbaImage;
use serde::Serialize;
use tokio::sync::{Notify, mpsc, oneshot};
use yuke_protocol::{NoticeLevel, NoticeParams, SessionId};
use yuke_term::{Capabilities, Code, Event, Modifiers, Pixels, Rgb, Screen, Size};

use crate::runtime::Interrupt;

/// The terminal interface of a runtime: the display, and how yuke started. Give each runtime of a reload the same
/// display.
#[derive(Debug, Clone)]
pub struct Interface {
    /// The display that the frames draw on.
    pub display: Arc<Display>,
    /// The value of `tui.startup`.
    pub startup: Startup,
}

/// How the terminal interface started: the value of `tui.startup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Startup {
    /// The folder that yuke started in.
    pub folder: String,
    /// The session of `--continue` or `--resume`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// The version of yuke.
    pub version: String,
    /// The address of the server of another process, as `--connect` takes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
}

/// The time that the host has to take a quit before the interrupt stops the JavaScript of its thread.
const QUIT_WAIT: Duration = Duration::from_secs(1);

/// The time that the frame loop has to take a ctrl+c before the interrupt stops the JavaScript of its thread.
const BREAK_WAIT: Duration = Duration::from_secs(2);

/// What the host gives the display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayInput {
    /// An event of the terminal. After an [`Event::Resize`] the next frame writes every cell.
    Event(Event),
    /// A notice of the host or of a plugin, for the user.
    Notice(NoticeParams),
    /// Draw a frame at once, with no wait for the frame limit.
    Redraw,
}

/// What the JavaScript asks of the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayRequest {
    /// `termQuit(text)` ran. The host writes the text, when there is one, after it restores the terminal.
    Quit(Option<String>),
    /// `termSuspend()` ran: give the terminal to the shell until the shell resumes yuke.
    Suspend,
}

/// The cell grid of the terminal interface, its output, the queue of [`DisplayInput`], and the sender of [`DisplayRequest`]. Give it
/// to the runtimes in [`Options::interface`](crate::Options::interface).
///
/// A thread of the display writes the output, so a slow terminal does not stop the JavaScript. While a write runs, the
/// frame loop draws no frame. The end of the write then asks for one frame, which holds each change.
pub struct Display {
    frame: Mutex<Frame>,
    output: Arc<Output>,
    /// The terminal draws 24-bit color.
    pub(crate) truecolor: bool,
    /// A copy also needs the tmux passthrough.
    pub(crate) tmux: bool,
    /// How the terminal draws an image.
    pub(crate) image_mode: ImageMode,
    /// The images of the runtimes by id. A lock of their own lets a decode thread and a hold of the output reach them.
    pub(crate) images: Mutex<HashMap<u32, Image>>,
    inputs: Mutex<Inputs>,
    /// A new input wakes the frame loop of the runtime.
    pub(crate) arrived: Notify,
    requests: mpsc::UnboundedSender<DisplayRequest>,
    /// `termReload(false)` ran.
    reload: Notify,
    /// `termReload(true)` ran.
    server_reload: Notify,
    /// Stops the engine that holds the thread of the host after a quit.
    interrupt: Interrupt,
    /// Stops the engine that draws when it does not take a ctrl+c.
    drawing_interrupt: Interrupt,
}

/// The inputs that wait for the frame loop.
#[derive(Default)]
struct Inputs {
    queue: VecDeque<DisplayInput>,
    /// No frame loop follows, so a ctrl+c stops nothing.
    drawing_ended: bool,
}

/// The light or dark class of a terminal background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scheme {
    /// Light text on a dark background.
    Dark,
    /// Dark text on a light background.
    Light,
}

/// The state that each frame reads and draws.
pub(crate) struct Frame {
    pub(crate) screen: Screen,
    pub(crate) scheme: Scheme,
    /// The size of one cell, from the last resize, or `None` when the terminal reports no pixels.
    pub(crate) cell_pixels: Option<Pixels>,
    /// The bytes that go after the cells of the next frame, such as the upload of a live image that shows already: a
    /// key that the frame shows does not wait for them.
    pub(crate) after: Vec<u8>,
}

/// How a terminal draws an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageMode {
    /// Unicode placeholders of kitty images.
    Kitty,
    /// Half-blocks with two pixels for each cell, in 24-bit color.
    HalfBlocks,
    /// No image: the terminal has no 24-bit color.
    None,
}

/// An image of the display. The first draw of an image decodes it, so an image that no frame shows costs only its file.
pub(crate) enum Image {
    /// The file, which the first draw decodes.
    Waiting(Vec<u8>),
    Decoding,
    Decoded(Decoded),
    /// The decode failed, so the image draws nothing.
    Failed,
    /// An image whose frames a plugin replaces.
    Live(Live),
}

impl Image {
    /// The decoded pixels that a draw shows, or `None` before a decode and before the first frame of a live image.
    pub(crate) fn decoded_mut(&mut self) -> Option<&mut Decoded> {
        match self {
            Self::Decoded(decoded) => Some(decoded),
            Self::Live(live) => live.shown.as_mut(),
            Self::Waiting(_) | Self::Decoding | Self::Failed => None,
        }
    }
}

/// The pixels of an image in the form that the terminal draws.
pub(crate) enum Decoded {
    /// A kitty image: its PNG, and the size in cells of its placement. The placement is `None` while the terminal
    /// does not hold the image: before its first draw, and after a suspend. The next draw then uploads it.
    Kitty {
        png: Vec<u8>,
        placed: Option<(u16, u16)>,
    },
    HalfBlocks(HalfBlocks),
}

/// The state of a live image. A kitty image keeps one id: each frame uploads again with it.
#[derive(Default)]
pub(crate) struct Live {
    /// The frame that a draw shows, or `None` before the first frame.
    pub(crate) shown: Option<Decoded>,
    /// The decoded frame that the next draw shows, and the promise of its update.
    pub(crate) next: Option<(Decoded, oneshot::Sender<()>)>,
    /// The bytes of the newest update while a decode runs, and the promise of that update. A newer update replaces
    /// them, and a drop of a sender resolves its promise as replaced.
    pub(crate) waiting: Option<(Vec<u8>, oneshot::Sender<()>)>,
    pub(crate) decoding: bool,
    /// The pixels of the cells of the last draw, or `None` before a draw or without a cell size.
    pub(crate) area_pixels: Option<(u32, u32)>,
}

/// The pixels of an image for half-blocks: a small copy, and the copy scaled to the last size that a frame drew.
pub(crate) struct HalfBlocks {
    pub(crate) pixels: RgbaImage,
    /// Two pixels for each cell: the top one and the bottom one.
    pub(crate) scaled: Option<RgbaImage>,
}

/// The output of a display and the state of its writer thread.
struct Output {
    state: Mutex<OutputState>,
    /// The state changed: bytes wait for the writer, a write ended, or the display dropped.
    changed: Condvar,
}

struct OutputState {
    /// A write runs.
    busy: bool,
    /// The bytes that wait for the writer.
    waiting: Vec<u8>,
    /// The frame loop skipped a frame for a busy output. The end of the write asks for a redraw.
    skipped: bool,
    /// The display dropped. The writer writes the bytes that wait, then ends.
    closed: bool,
}

impl OutputState {
    fn idle(&self) -> bool {
        !self.busy && self.waiting.is_empty()
    }
}

impl fmt::Debug for Display {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Display").finish_non_exhaustive()
    }
}

impl Display {
    /// A display of `size` that writes its frames to `output`, and the one receiver of the requests of the
    /// JavaScript. Without a background in `capabilities`, the scheme is dark. A copy in tmux also needs the tmux
    /// passthrough.
    ///
    /// # Errors
    ///
    /// Returns the error of the system when the writer thread does not start.
    pub fn new(
        size: Size,
        output: Box<dyn Write + Send>,
        capabilities: Capabilities,
        interrupt: Interrupt,
    ) -> io::Result<(Arc<Self>, mpsc::UnboundedReceiver<DisplayRequest>)> {
        let device = output;
        let (requests, received) = mpsc::unbounded_channel();
        let output = Arc::new(Output {
            state: Mutex::new(OutputState {
                busy: false,
                waiting: Vec::new(),
                skipped: false,
                closed: false,
            }),
            changed: Condvar::new(),
        });
        let display = Arc::new(Self {
            frame: Mutex::new(Frame {
                screen: Screen::new(size),
                scheme: capabilities.background.map_or(Scheme::Dark, scheme_of),
                cell_pixels: None,
                after: Vec::new(),
            }),
            output: Arc::clone(&output),
            truecolor: capabilities.truecolor,
            tmux: capabilities.tmux,
            image_mode: if capabilities.kitty_images {
                ImageMode::Kitty
            } else if capabilities.truecolor {
                ImageMode::HalfBlocks
            } else {
                ImageMode::None
            },
            images: Mutex::default(),
            inputs: Mutex::default(),
            arrived: Notify::new(),
            requests,
            reload: Notify::new(),
            server_reload: Notify::new(),
            interrupt,
            drawing_interrupt: Interrupt::default(),
        });
        let weak = Arc::downgrade(&display);
        thread::Builder::new()
            .name("yuke-display".to_owned())
            .spawn(move || write_output(&output, &weak, device))?;
        Ok((display, received))
    }

    /// Give `input` to the frame loop. A call from any thread works.
    pub fn send(&self, input: DisplayInput) {
        let mut inputs = lock(&self.inputs);
        if let DisplayInput::Event(Event::Key(key)) = &input
            && key.code == Code::Char('c')
            && key.modifiers.without(Modifiers::CAPS_LOCK | Modifiers::NUM_LOCK) == Modifiers::CTRL
            && !inputs.drawing_ended
        {
            // A loop of a plugin blocks each key of the user, and this one is the way out.
            self.drawing_interrupt.arm(BREAK_WAIT);
        }
        inputs.queue.push_back(input);
        drop(inputs);
        self.arrived.notify_one();
    }

    /// Ask for a reload of the terminal parts, or of the server parts with `server`.
    pub(crate) fn request_reload(&self, server: bool) {
        let reload = if server { &self.server_reload } else { &self.reload };
        reload.notify_one();
    }

    /// Wait for `termReload(true)`. Many calls before the wait count as one.
    pub async fn server_reload_requested(&self) {
        self.server_reload.notified().await;
    }

    /// Wait for `termReload(false)`. Many calls before the wait count as one.
    pub async fn reload_requested(&self) {
        self.reload.notified().await;
    }

    /// Wait until the output wrote each frame, then run `f`, such as a write of the host to the terminal. A frame waits
    /// for `f`, so its escape sequences do not mix with those of `f`.
    pub fn hold<R>(&self, f: impl FnOnce() -> R) -> R {
        let mut state = lock(&self.output.state);
        while !state.idle() {
            state = self.output.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
        f()
    }

    /// Take the notices that no frame loop took, such as those of the shutdown, and drop the other inputs.
    pub fn take_notices(&self) -> Vec<NoticeParams> {
        self.take_inputs()
            .into_iter()
            .filter_map(|input| match input {
                DisplayInput::Notice(notice) => Some(notice),
                DisplayInput::Event(_) | DisplayInput::Redraw => None,
            })
            .collect()
    }

    /// The interrupt of the engine that shares the thread of the host. A quit arms it, because that engine can hold the
    /// thread in a loop. The host disarms it when it takes the quit.
    pub fn interrupt(&self) -> &Interrupt {
        &self.interrupt
    }

    /// Tell that no frame loop follows. The cleanups of the engine then run without the interrupt of a ctrl+c.
    pub fn end_drawing(&self) {
        lock(&self.inputs).drawing_ended = true;
        self.drawing_interrupt.disarm();
    }

    /// The interrupt of the engine that draws on this display.
    pub fn drawing_interrupt(&self) -> &Interrupt {
        &self.drawing_interrupt
    }

    /// Ask the host to quit, and to write `text` after it restores the terminal.
    pub fn quit(&self, text: Option<String>) {
        self.interrupt.arm(QUIT_WAIT);
        self.ask(DisplayRequest::Quit(text));
    }

    pub(crate) fn ask(&self, request: DisplayRequest) {
        // The host dropped the receiver, so it answers no request.
        _ = self.requests.send(request);
    }

    pub(crate) fn take_inputs(&self) -> VecDeque<DisplayInput> {
        // The lock is held across the disarm, so a ctrl+c that comes now arms the interrupt again.
        let mut inputs = lock(&self.inputs);
        let mut taken = std::mem::take(&mut inputs.queue);
        if self.drawing_interrupt.disarm() {
            taken.push_front(DisplayInput::Notice(NoticeParams {
                session_id: None,
                level: NoticeLevel::Error,
                source: "host:yuke".to_owned(),
                text: "A plugin blocked the interface, and ctrl+c stopped its code. /reload tui starts it again."
                    .to_owned(),
            }));
        }
        taken
    }

    pub(crate) fn frame(&self) -> MutexGuard<'_, Frame> {
        lock(&self.frame)
    }

    /// Whether a frame can draw now. While the output writes, the frame waits for the end of the write, which asks for
    /// a redraw.
    pub(crate) fn start_frame(&self) -> bool {
        let mut state = lock(&self.output.state);
        if state.idle() {
            return true;
        }
        state.skipped = true;
        false
    }

    /// Render the next frame of `frame` for the writer, then the bytes that go after its cells.
    pub(crate) fn render(&self, frame: &mut Frame) {
        let mut state = lock(&self.output.state);
        frame.screen.render(&mut state.waiting);
        state.waiting.append(&mut frame.after);
        self.output.changed.notify_all();
    }

    /// Forget the kitty images of the terminal, as after a suspend: the entry of the alternate screen clears them. The
    /// next draw of each image uploads it again.
    pub fn forget_kitty_images(&self) {
        for image in lock(&self.images).values_mut() {
            if let Some(Decoded::Kitty { placed, .. }) = image.decoded_mut() {
                *placed = None;
            }
        }
    }

    /// Give `bytes` to the writer after the bytes that wait, such as a copy. A failed write repaints the next frame.
    pub(crate) fn write(&self, bytes: &[u8]) {
        lock(&self.output.state).waiting.extend_from_slice(bytes);
        self.output.changed.notify_all();
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        lock(&self.output.state).closed = true;
        self.output.changed.notify_all();
    }
}

/// The writer thread of a display: write each batch of waiting bytes to the device, until the display drops. A frame
/// that a write held back gets a redraw.
fn write_output(output: &Output, display: &Weak<Display>, mut device: Box<dyn Write + Send>) {
    let mut bytes = Vec::new();
    loop {
        let mut state = lock(&output.state);
        while state.waiting.is_empty() && !state.closed {
            state = output.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
        if state.waiting.is_empty() {
            return;
        }
        state.busy = true;
        // A swap keeps both buffers, so the frames reuse their memory.
        std::mem::swap(&mut bytes, &mut state.waiting);
        drop(state);
        let written = device.write_all(&bytes).and_then(|()| device.flush());
        bytes.clear();
        // The upgrade comes before the lock: the drop of the last display locks the state too.
        let display = display.upgrade();
        // The terminal shows an unknown part of the frame, so the next frame writes every cell. A render locks the
        // frame before the state, so this lock comes before the lock of the state.
        if written.is_err()
            && let Some(display) = &display
        {
            display.frame().screen.repaint();
        }
        let mut state = lock(&output.state);
        state.busy = false;
        // The redraw goes in before the output is idle, so a `hold` that ends finds it in the queue.
        if std::mem::take(&mut state.skipped)
            && let Some(display) = &display
        {
            display.send(DisplayInput::Redraw);
        }
        drop(state);
        output.changed.notify_all();
    }
}

/// The class of a background color. A color below half of the full BT.601 luma is dark, as in Neovim.
pub(crate) fn scheme_of(color: Rgb) -> Scheme {
    let luma = 299 * u32::from(color.red) + 587 * u32::from(color.green) + 114 * u32::from(color.blue);
    if luma * 2 < 1000 * 255 {
        Scheme::Dark
    } else {
        Scheme::Light
    }
}

/// Lock `mutex`. A panic of another holder leaves state that a frame can still read, so a poisoned lock goes on.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
