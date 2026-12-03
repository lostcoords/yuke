//! The terminal device in raw mode on the alternate screen, and its probe.

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, PipeReader, Write as _};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt as _;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rustix::event::{PollFd, PollFlags};
use rustix::termios::{self, OptionalActions, QueueSelector, Termios};
use signal_hook::SigId;
use signal_hook::consts::{SIGCONT, SIGWINCH};
use signal_hook::low_level::{pipe, unregister};

use crate::event::{Event, Input, Rgb};
use crate::parser::{Answer, Parsed, Parser};
use crate::reader::{Reader, read_input, wait, window_size};
use crate::screen::Size;

/// The alternate screen, bracketed paste, mouse reports in SGR form, focus reports, color scheme reports, kitty keys
/// with the disambiguate and alternate-key flags, and a push of the window title, so a leave brings back the title of
/// the shell. A terminal ignores each mode that it does not know. A later mouse mode replaces an earlier one, so `1003`
/// gives all motion, and a terminal without it, such as Termux, keeps `1002`.
const ENTER: &[u8] = b"\x1b[?1049h\x1b[?2004h\x1b[?1002;1003;1004;1006h\x1b[?2031h\x1b[>5u\x1b[22;2t";

/// The OSC 11 query of the background color. The answer is an [`Event::Background`].
pub const BACKGROUND_QUERY: &[u8] = b"\x1b]11;?\x1b\\";

/// The OSC 52 sequence that puts `text` on the clipboard, inside a tmux passthrough as well when `tmux` holds.
pub fn clipboard_copy(text: &str, tmux: bool) -> Vec<u8> {
    let encoded = STANDARD.encode(text);
    let mut bytes = b"\x1b]52;c;".to_vec();
    bytes.extend_from_slice(encoded.as_bytes());
    bytes.push(0x07);
    if tmux {
        bytes.extend_from_slice(b"\x1bPtmux;\x1b\x1b]52;c;");
        bytes.extend_from_slice(encoded.as_bytes());
        bytes.extend_from_slice(b"\x07\x1b\\");
    }
    bytes
}

/// After the background query: the kitty keyboard flags, the kitty graphics query of a 1×1 image (id 31), and the
/// primary device attributes. A terminal answers in order, so the device attributes end the probe. A terminal without
/// kitty graphics gives no answer to its query.
const PROBE: &[u8] = b"\x1b[?u\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c";

/// The longest wait for the probe answers. The answer of the device attributes ends the wait, so only a terminal that
/// does not answer waits this long. Over ssh or in tmux the answers can be slow.
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// What the probe and the environment say about a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities {
    /// The background color that the probe found, or `None` when the terminal did not answer in time. A later answer
    /// to [`BACKGROUND_QUERY`] comes as an [`Event::Background`] and does not change this value.
    pub background: Option<Rgb>,
    /// The terminal draws 24-bit color: `COLORTERM` is `truecolor` or `24bit`.
    pub truecolor: bool,
    /// The terminal is a pane of tmux: `TMUX` is set.
    pub tmux: bool,
    /// The terminal shows kitty images with Unicode placeholders: it answered the kitty graphics query, and it is not
    /// tmux, WezTerm, Konsole, or herdr. WezTerm and Konsole answer the query but draw placeholders wrong. herdr draws
    /// them, but a pane that shows one lags (herdrdev/herdr#6253).
    pub kitty_images: bool,
}

/// The size of a terminal: its cells, and the size of one cell in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowSize {
    /// The cells of the terminal.
    pub cells: Size,
    /// The size of one cell, or `None` when the device reports no pixels.
    pub cell_pixels: Option<Pixels>,
}

/// A size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Pixels {
    /// The pixels from left to right.
    pub width: u16,
    /// The pixels from top to bottom.
    pub height: u16,
}

/// What the environment variables say about the terminal. [`Terminal::open`] reads them once, so a test can give its
/// own.
#[derive(Debug, Clone, Copy, Default)]
struct Environment {
    /// `COLORTERM` is `truecolor` or `24bit`.
    truecolor: bool,
    /// `TMUX` is set.
    tmux: bool,
    /// The terminal is WezTerm (`TERM_PROGRAM`), Konsole (`KONSOLE_VERSION`), or herdr (`HERDR_ENV`): it answers the
    /// kitty graphics query, but draws Unicode placeholders wrong or slowly.
    bad_placeholders: bool,
}

impl Environment {
    fn read() -> Self {
        Self {
            truecolor: matches!(std::env::var("COLORTERM").as_deref(), Ok("truecolor" | "24bit")),
            tmux: std::env::var_os("TMUX").is_some(),
            bad_placeholders: std::env::var("TERM_PROGRAM").as_deref() == Ok("WezTerm")
                || std::env::var_os("KONSOLE_VERSION").is_some()
                || std::env::var_os("HERDR_ENV").is_some(),
        }
    }
}

/// The terminal device in raw mode. A drop tries to turn off each mode that the terminal turned on and to restore the
/// saved settings.
#[derive(Debug)]
#[must_use = "a drop of the terminal restores the device at once"]
pub struct Terminal {
    file: File,
    saved: Termios,
    capabilities: Capabilities,
    modify_other_keys: bool,
    /// What the reader gets: the parser of the probe, the input that came during the probe, and the read end of the
    /// pipe of the signals.
    for_reader: Option<(Parser, Vec<Event>, PipeReader)>,
    reader: Option<Reader>,
    /// The handlers of SIGWINCH and SIGCONT, which the drop removes.
    handlers: Vec<SigId>,
}

impl Terminal {
    /// Open the terminal of the process: enter raw mode and the alternate screen, and probe the terminal. The wait for
    /// the answers ends at the answer of the device attributes, or 1 s after the probe. Then the call turns on xterm
    /// modifyOtherKeys unless the terminal reports kitty flags.
    ///
    /// # Errors
    ///
    /// Returns the error of the system when no terminal device opens, a setting fails, or a write fails.
    pub fn open() -> io::Result<Self> {
        Self::from_file(device()?, Environment::read())
    }

    /// [`Terminal::open`] on `file`, a terminal device, in `environment`.
    fn from_file(file: File, environment: Environment) -> io::Result<Self> {
        let saved = termios::tcgetattr(&file)?;
        let mut terminal = Self {
            file,
            saved,
            capabilities: Capabilities {
                background: None,
                truecolor: environment.truecolor,
                tmux: environment.tmux,
                kitty_images: false,
            },
            modify_other_keys: false,
            for_reader: None,
            reader: None,
            handlers: Vec::new(),
        };
        // The handlers come before the probe, so the reader sees a resize during the probe. A stopped process gets
        // no SIGWINCH, because the shell is in the foreground then, so SIGCONT gives the size after a resume.
        let (signals, signal) = io::pipe()?;
        for number in [SIGWINCH, SIGCONT] {
            terminal.handlers.push(pipe::register(number, signal.try_clone()?)?);
        }
        terminal.enter()?;
        terminal.write_all(BACKGROUND_QUERY)?;
        terminal.write_all(PROBE)?;
        let (parser, early) = terminal.probe()?;
        terminal.capabilities.kitty_images &= !environment.tmux && !environment.bad_placeholders;
        terminal.for_reader = Some((parser, early, signals));
        Ok(terminal)
    }

    /// What the probe and the environment say about the terminal.
    pub fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    /// The size of the terminal.
    ///
    /// # Errors
    ///
    /// Returns the error of the system when the device does not report its size.
    pub fn size(&self) -> io::Result<WindowSize> {
        window_size(&self.file)
    }

    /// Write `bytes` to the terminal, such as the output of [`Screen::render`](crate::Screen::render).
    ///
    /// # Errors
    ///
    /// Returns the error of the write.
    pub fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        (&self.file).write_all(bytes)
    }

    /// Read the answers until the device attributes come or the timeout ends, and turn on the modes that they allow.
    /// Give the parser and the other input, for the reader, so no typed key gets lost.
    fn probe(&mut self) -> io::Result<(Parser, Vec<Event>)> {
        let deadline = Instant::now() + PROBE_TIMEOUT;
        let mut parser = Parser::new();
        let mut early = Vec::new();
        let (mut kitty_keyboard, mut complete) = (false, false);
        let mut buffer = [0; 4096];
        while !complete {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let mut fds = [PollFd::new(&self.file, PollFlags::IN)];
            wait(&mut fds, Some(left))?;
            if fds[0].revents().is_empty() {
                continue;
            }
            let Some(read) = read_input(&self.file, &mut buffer)? else {
                break;
            };
            for parsed in parser.feed(&buffer[..read]) {
                match parsed {
                    // An answer after the last one is late and changes nothing.
                    Parsed::Answer(_) if complete => {}
                    Parsed::Event(Event::Background(color)) => self.capabilities.background = Some(color),
                    Parsed::Event(event) => early.push(event),
                    Parsed::Answer(Answer::KittyKeyboard(flags)) => kitty_keyboard = flags != 0,
                    Parsed::Answer(Answer::KittyGraphics) => self.capabilities.kitty_images = true,
                    Parsed::Answer(Answer::DeviceAttributes) => complete = true,
                }
            }
        }
        if !kitty_keyboard {
            self.write_all(b"\x1b[>4;2m")?;
            self.modify_other_keys = true;
        }
        Ok((parser, early))
    }

    /// A second handle of the device, for writes that do not go through this terminal, such as the frames of a
    /// [`Screen`](crate::Screen).
    ///
    /// # Errors
    ///
    /// Returns the error of the system when the handle does not open.
    pub fn writer(&self) -> io::Result<File> {
        self.file.try_clone()
    }

    /// Give the device back to the shell and stop the process group, as ctrl+z does in a shell. The call returns when
    /// the shell resumes the process: then the device is raw again, the modes are on, and the background query is
    /// out. The reader goes on, because the stop stops all threads of the process. The shell does not see the screen
    /// of the terminal while it waits, so redraw every cell after the call.
    ///
    /// # Errors
    ///
    /// Returns the error of the system when a setting, a write, or the signal fails.
    pub fn suspend(&mut self) -> io::Result<()> {
        self.leave()?;
        stop_process_group()?;
        self.enter()?;
        self.write_all(BACKGROUND_QUERY)
    }

    /// Enter raw mode and turn on the modes: the screen modes, and modifyOtherKeys when the probe turned it on.
    fn enter(&self) -> io::Result<()> {
        let mut raw = self.saved.clone();
        raw.make_raw();
        set(&self.file, &raw)?;
        self.write_all(ENTER)?;
        if self.modify_other_keys {
            self.write_all(b"\x1b[>4;2m")?;
        }
        Ok(())
    }

    /// Turn off each mode that the terminal turned on, pop the window title, and restore the saved settings.
    fn leave(&self) -> io::Result<()> {
        let mut leave = b"\x1b[<u".to_vec();
        if self.modify_other_keys {
            // No value resets modifyOtherKeys to the initial value of the terminal.
            leave.extend_from_slice(b"\x1b[>4m");
        }
        leave.extend_from_slice(
            b"\x1b[?2031l\x1b[?1002;1003;1004;1006l\x1b[?2004l\x1b[0m\x1b[0 q\x1b[?25h\x1b[?1049l\x1b[23;2t",
        );
        let written = self.write_all(&leave);
        // The settings come back also after a failed write, so the shell does not stay raw.
        let restored = set(&self.file, &self.saved);
        written.and(restored)
    }

    /// Start a thread that reads the terminal and calls `callback` with each event. The first event reports the
    /// available size with [`Event::Resize`], and the input that came during the probe follows it. When the input ends
    /// or a read fails, the last call gives [`Input::Ended`]. The drop of the terminal stops the thread and gives no such
    /// call. The thread sees the stop only between two calls, so a call that blocks for ever blocks the drop too.
    ///
    /// # Errors
    ///
    /// Returns an error of kind [`io::ErrorKind::AlreadyExists`] for a second reader, also when the first one ended.
    /// Other errors come from the system.
    pub fn start_reader(&mut self, callback: impl FnMut(Input) + Send + 'static) -> io::Result<()> {
        let input = self.file.try_clone()?;
        // The first reader takes what the probe kept, and a second one would split the bytes of a key with it.
        let Some((parser, early, signals)) = self.for_reader.take() else {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the terminal has a reader",
            ));
        };
        self.reader = Some(Reader::spawn(input, signals, parser, early, callback)?);
        Ok(())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // The reader stops first, so it reads nothing after the settings come back.
        if let Some(reader) = self.reader.take() {
            reader.stop();
        }
        for handler in &self.handlers {
            unregister(*handler);
        }
        // The drop cannot report the failure, and a terminal that refuses the write or the settings stays raw.
        _ = self.leave();
    }
}

/// Stop the process group with SIGTSTP, so a wrapper such as `mise exec` stops too and the shell gets the terminal
/// back. Return after the process continues.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn stop_process_group() -> io::Result<()> {
    // XNU, the kernel of macOS, stops the process before the call returns.
    Ok(rustix::process::kill_current_process_group(
        rustix::process::Signal::TSTP,
    )?)
}

/// Stop the process group with SIGTSTP, so a wrapper such as `mise exec` stops too and the shell gets the terminal
/// back. Return after the process continues.
///
/// Linux gives the signal of the group to any thread, and this thread runs on until that thread stops the process. So
/// a second signal goes to this thread. A SIGCONT removes only the stop signals that came before it, so the mask holds
/// the second signal until the signal of the group is out, and the process stops once.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[expect(
    unsafe_code,
    reason = "the calls write only the local signal sets and the mask of this thread"
)]
fn stop_process_group() -> io::Result<()> {
    let check = |result: libc::c_int| match result {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error)),
    };
    let mut stop = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
    let mut previous = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
    unsafe {
        if libc::sigemptyset(stop.as_mut_ptr()) != 0 || libc::sigaddset(stop.as_mut_ptr(), libc::SIGTSTP) != 0 {
            return Err(io::Error::last_os_error());
        }
        check(libc::pthread_sigmask(
            libc::SIG_BLOCK,
            stop.as_ptr(),
            previous.as_mut_ptr(),
        ))?;
    }
    let sent = check(unsafe { libc::pthread_kill(libc::pthread_self(), libc::SIGTSTP) }).and_then(|()| {
        Ok(rustix::process::kill_current_process_group(
            rustix::process::Signal::TSTP,
        )?)
    });
    // The stop comes here at the latest.
    let restored = check(unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, previous.as_ptr(), std::ptr::null_mut()) });
    sent.and(restored)
}

/// Drop the input that waits, such as a late probe answer, and apply `settings` at once. A wait for the output to
/// drain could block on a reader that never reads.
fn set(file: &File, settings: &Termios) -> io::Result<()> {
    let flushed = termios::tcflush(file, QueueSelector::IFlush);
    let applied = termios::tcsetattr(file, OptionalActions::Now, settings);
    Ok(flushed.and(applied)?)
}

/// The device of the first standard stream that is a terminal, else `/dev/tty`. macOS `poll` refuses `/dev/tty`, so
/// the real device name comes first.
fn device() -> io::Result<File> {
    let open = |path: &OsStr| OpenOptions::new().read(true).write(true).open(path);
    let (stdin, stdout, stderr) = (io::stdin(), io::stdout(), io::stderr());
    for stream in [stdin.as_fd(), stdout.as_fd(), stderr.as_fd()] {
        let Ok(name) = termios::ttyname(stream, Vec::new()) else {
            continue;
        };
        // A stream redirected from `/dev/tty` names it, and that name is the one to avoid.
        let path = OsStr::from_bytes(name.as_bytes());
        if path != "/dev/tty"
            && let Ok(file) = open(path)
        {
            return Ok(file);
        }
    }
    open(OsStr::new("/dev/tty"))
}

#[cfg(test)]
mod tests;
