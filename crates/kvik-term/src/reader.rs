//! The thread that reads the terminal and parses its bytes, and the poll, read, and size steps that the terminal
//! shares.

use std::fs::File;
use std::io::{self, PipeReader, PipeWriter, Read as _};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::termios;

use crate::event::{Event, Input};
use crate::parser::{Parsed, Parser};
use crate::screen::Size;
use crate::terminal::{Pixels, WindowSize};

/// The longest wait for the rest of a cut sequence, from its first byte, as the default `ttimeoutlen` of Neovim. Kitty
/// sends the escape key as a whole sequence, so a kitty escape key does not wait, and a legacy one waits this long.
const ASSEMBLY_TIMEOUT: Duration = Duration::from_millis(50);

/// The thread that passes each event of the terminal to a callback. It ends at a stop, at the end of the input, or
/// at a read error. [`Terminal`](crate::Terminal) owns it and stops it.
#[derive(Debug)]
pub(crate) struct Reader {
    /// The write end of a pipe that the thread polls. Its close stops the thread.
    stop: PipeWriter,
    thread: JoinHandle<()>,
}

impl Reader {
    /// Start a thread that reads `input` with `parser`, and calls `callback` first with the available size of `input`,
    /// then with `early`, and then with each event. A byte on `signals` gives the size again. An end of the input or a
    /// read error gives a last call with [`Input::Ended`]. A stop gives none.
    pub(crate) fn spawn(
        input: File,
        signals: PipeReader,
        parser: Parser,
        early: Vec<Event>,
        mut callback: impl FnMut(Input) + Send + 'static,
    ) -> io::Result<Self> {
        // The close of the write end stops the thread. The pipe of the standard library closes on exec, so a child
        // process does not keep the stop open.
        let (stopped, stop) = io::pipe()?;
        let thread = thread::Builder::new()
            .name("kvik-term input".to_owned())
            .spawn(move || {
                if let Err(error) = read_events(&input, &signals, &stopped, parser, early, &mut callback) {
                    callback(Input::Ended(error));
                }
            })?;
        Ok(Self { stop, thread })
    }

    /// Stop the thread and wait for it.
    pub(crate) fn stop(self) {
        drop(self.stop);
        // A panic of the callback already ended the thread, and the stop has nothing to add.
        _ = self.thread.join();
    }
}

/// Give the size of `input` and `early`, then read and parse `input` until a stop, which gives `Ok`. The end of the
/// input is an error of kind [`io::ErrorKind::UnexpectedEof`].
fn read_events(
    input: &File,
    signals: &PipeReader,
    stopped: &PipeReader,
    mut parser: Parser,
    early: Vec<Event>,
    callback: &mut impl FnMut(Input),
) -> io::Result<()> {
    // The terminal can close before this thread starts. Its input then reports the end, not a size error.
    if let Ok(size) = window_size(input) {
        callback(Input::Event(Event::Resize(size)));
    }
    for event in early {
        callback(Input::Event(event));
    }
    let mut buffer = [0; 4096];
    // The time when the kept bytes of the parser stop waiting for the rest of their sequence.
    let mut deadline = None;
    let mut parsed = Vec::new();
    loop {
        // A cut sequence keeps the deadline of its first byte, so later bytes cannot hold it back for ever. A signal
        // can end the wait early, so only the deadline flushes.
        if parser.waits() {
            let now = Instant::now();
            match deadline {
                None => deadline = Some(now + ASSEMBLY_TIMEOUT),
                Some(at) if at <= now => {
                    parsed.extend(parser.flush());
                    deadline = None;
                }
                Some(_) => {}
            }
        } else {
            deadline = None;
        }
        for result in parsed.drain(..) {
            // An answer that comes after the probe has no reader.
            if let Parsed::Event(event) = result {
                callback(Input::Event(event));
            }
        }
        let mut fds = [
            PollFd::new(&input, PollFlags::IN),
            PollFd::new(stopped, PollFlags::IN),
            PollFd::new(signals, PollFlags::IN),
        ];
        wait(
            &mut fds,
            deadline.map(|deadline| deadline.saturating_duration_since(Instant::now())),
        )?;
        // The close of the write end wakes the poll with a hang-up.
        if !fds[1].revents().is_empty() {
            return Ok(());
        }
        if !fds[2].revents().is_empty() {
            // One read takes the bytes of all signals so far, and one size answers them all, so the count is of no use.
            let _count = (&*signals).read(&mut [0; 64])?;
            // A terminal that hung up gives no size, and the read after it gives the end of the input.
            if let Ok(size) = window_size(input) {
                callback(Input::Event(Event::Resize(size)));
            }
        }
        if fds[0].revents().is_empty() {
            continue;
        }
        let Some(read) = read_input(input, &mut buffer)? else {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the terminal input ended"));
        };
        let kept = parser.kept();
        parsed = parser.feed(&buffer[..read]);
        // A read that ends the cut sequence also ends its deadline, so a new cut sequence gets its own.
        if parser.kept() != kept + read {
            deadline = None;
        }
    }
}

/// Wait until a file of `fds` is ready, or until `timeout` ends. A signal ends the wait early, so the caller checks
/// the ready flags again.
pub(crate) fn wait(fds: &mut [PollFd<'_>], timeout: Option<Duration>) -> io::Result<()> {
    let timeout = timeout.map(|timeout| Timespec {
        tv_sec: i64::try_from(timeout.as_secs()).unwrap_or(i64::MAX),
        tv_nsec: i64::from(timeout.subsec_nanos()),
    });
    match poll(fds, timeout.as_ref()) {
        Ok(_) | Err(Errno::INTR) => {}
        Err(error) => return Err(error.into()),
    }
    if fds.iter().any(|fd| fd.revents().contains(PollFlags::NVAL)) {
        return Err(io::Error::other("the terminal device refuses poll"));
    }
    Ok(())
}

/// The size of the terminal device `device`. The size of a cell is the floor of the pixels of the device over its
/// cells, so the padding of a terminal does not count.
pub(crate) fn window_size(device: &File) -> io::Result<WindowSize> {
    let size = termios::tcgetwinsize(device)?;
    // A device with no cells has no cell size either.
    let width = size.ws_xpixel.checked_div(size.ws_col).unwrap_or(0);
    let height = size.ws_ypixel.checked_div(size.ws_row).unwrap_or(0);
    Ok(WindowSize {
        cells: Size {
            columns: size.ws_col,
            rows: size.ws_row,
        },
        cell_pixels: (width > 0 && height > 0).then_some(Pixels { width, height }),
    })
}

/// Read once from the ready `input`. `None` is the end of the input.
pub(crate) fn read_input(mut input: &File, buffer: &mut [u8]) -> io::Result<Option<usize>> {
    loop {
        match input.read(buffer) {
            Ok(0) => return Ok(None),
            Ok(read) => return Ok(Some(read)),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            // Linux gives EIO, not an end of file, to a read of a terminal that hung up.
            Err(error) if error.raw_os_error() == Some(Errno::IO.raw_os_error()) => return Ok(None),
            Err(error) => return Err(error),
        }
    }
}
