use std::ffi::OsStr;
use std::io::Read as _;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, WaitOptions, kill_process, waitid, waitpid};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{LocalModes, Winsize, tcsetwinsize};

use super::*;
use crate::event::{Code, Key, Modifiers};

/// A spawn waits while a test opens a controller, so a child process gets no controller of another test. It would keep
/// the controller open after the close of the test.
static SPAWN: Mutex<()> = Mutex::new(());

/// A pseudo-terminal: the controller side, and the device that a program reads as its terminal.
fn pty() -> (File, File) {
    let spawn = SPAWN.lock().unwrap();
    let controller = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    rustix::io::fcntl_setfd(&controller, rustix::io::FdFlags::CLOEXEC).unwrap();
    drop(spawn);
    grantpt(&controller).unwrap();
    unlockpt(&controller).unwrap();
    let name = ptsname(&controller, Vec::new()).unwrap();
    let device = OpenOptions::new()
        .read(true)
        .write(true)
        .open(OsStr::from_bytes(name.as_bytes()))
        .unwrap();
    (File::from(controller), device)
}

/// Read from the controller until the output holds `end`. A missing `end` fails the test after a second.
fn read_until(controller: &mut File, end: &[u8]) -> Vec<u8> {
    let mut output = Vec::new();
    let mut buffer = [0; 1024];
    while !output.windows(end.len()).any(|window| window == end) {
        let mut fds = [PollFd::new(&*controller, PollFlags::IN)];
        let second = Timespec { tv_sec: 1, tv_nsec: 0 };
        assert_eq!(
            poll(&mut fds, Some(&second)).unwrap(),
            1,
            "no {end:?} in {:?}",
            String::from_utf8_lossy(&output)
        );
        let read = controller.read(&mut buffer).unwrap();
        assert_ne!(read, 0, "the device closed before {end:?}");
        output.extend_from_slice(&buffer[..read]);
    }
    output
}

fn canonical(device: &File) -> bool {
    termios::tcgetattr(device)
        .unwrap()
        .local_modes
        .contains(LocalModes::ICANON | LocalModes::ECHO)
}

/// Open a terminal on `device` outside tmux, and answer its probe with `answers` from the controller.
fn open(controller: &mut File, device: File, answers: &[u8]) -> Terminal {
    open_in(Environment::default(), controller, device, answers)
}

/// [`open`] in `environment`.
fn open_in(environment: Environment, controller: &mut File, device: File, answers: &[u8]) -> Terminal {
    let opening = thread::spawn(move || Terminal::from_file(device, environment).unwrap());
    read_until(controller, b"\x1b[c");
    controller.write_all(answers).unwrap();
    opening.join().unwrap()
}

const DEVICE_ATTRIBUTES: &[u8] = b"\x1b[?62c";

/// Start the reader of `terminal`, and give its events but the resizes. An end of the input ends the events. A
/// signal goes to the readers of all tests, so a test of other events skips the resizes.
fn events(terminal: &mut Terminal) -> mpsc::Receiver<Event> {
    let (send, events) = mpsc::channel();
    terminal
        .start_reader(move |input| match input {
            Input::Event(Event::Resize(_)) | Input::Ended(_) => {}
            Input::Event(event) => _ = send.send(event),
        })
        .unwrap();
    events
}

/// The numbers of each `CSI ? numbers <last>` sequence in `bytes`, sorted.
fn private_modes(bytes: &[u8], last: u8) -> Vec<u32> {
    let text = std::str::from_utf8(bytes).unwrap();
    let mut modes: Vec<u32> = text
        .split("\x1b[?")
        .skip(1)
        .filter_map(|sequence| {
            let end = sequence.find(|character: char| !character.is_ascii_digit() && character != ';')?;
            (sequence.as_bytes()[end] == last && end > 0).then(|| &sequence[..end])
        })
        .flat_map(|numbers| numbers.split(';').map(|number| number.parse::<u32>().unwrap()))
        .collect();
    modes.sort_unstable();
    modes
}

#[test]
fn the_drop_turns_off_each_mode_that_the_open_turned_on_and_restores_the_device() {
    let (mut controller, device) = pty();
    let probe = device.try_clone().unwrap();
    assert!(canonical(&probe));

    let opening = thread::spawn(move || Terminal::from_file(device, Environment::default()).unwrap());
    let entry = read_until(&mut controller, b"\x1b[c");
    controller.write_all(b"\x1b[?5u\x1b[?62c").unwrap();
    let terminal = opening.join().unwrap();
    assert!(!canonical(&probe));

    drop(terminal);
    assert!(canonical(&probe));
    // The pop of the window title ends the leave.
    let leave = read_until(&mut controller, b"\x1b[23;2t");
    assert_eq!(private_modes(&leave, b'l'), private_modes(&entry, b'h'));
    // The kitty keys and the window title go back to the stack of the shell.
    let has = |bytes: &[u8], part: &[u8]| bytes.windows(part.len()).any(|window| window == part);
    assert!(has(&entry, b"\x1b[>5u") && has(&leave, b"\x1b[<u"));
    assert!(has(&entry, b"\x1b[22;2t"));
    // Kitty keys need no modifyOtherKeys, so the drop does not reset it.
    assert!(!has(&leave, b"\x1b[>4m"));
}

#[test]
fn the_probe_turns_on_the_modes_that_the_answers_allow_and_the_drop_turns_them_off() {
    let (mut controller, device) = pty();
    // A second handle keeps the device open after the drop, so its output stays readable.
    let _open = device.try_clone().unwrap();
    // A late kitty answer after the last answer changes nothing.
    let answers = b"\x1b]11;rgb:1e1e/1e1e/2e2e\x07\x1b[?0u\x1b[?62c\x1b[?5u";
    let terminal = open(&mut controller, device, answers);
    assert_eq!(
        terminal.capabilities().background,
        Some(Rgb {
            red: 0x1e,
            green: 0x1e,
            blue: 0x2e
        })
    );
    terminal.write_all(b"|").unwrap();
    // Kitty flags 0 mean no kitty keys, so modifyOtherKeys comes on.
    assert_eq!(read_until(&mut controller, b"|"), b"\x1b[>4;2m|");

    drop(terminal);
    let output = read_until(&mut controller, b"\x1b[?1049l");
    assert!(output.starts_with(b"\x1b[<u\x1b[>4m\x1b[?2031l"));
}

#[test]
fn a_graphics_answer_gives_images_except_in_tmux_and_terminals_with_bad_placeholders() {
    let graphics = b"\x1b_Gi=31;OK\x1b\\\x1b[?62c";
    let (mut controller, device) = pty();
    assert!(open(&mut controller, device, graphics).capabilities().kitty_images);

    let tmux = Environment {
        tmux: true,
        ..Environment::default()
    };
    let bad = Environment {
        bad_placeholders: true,
        ..Environment::default()
    };
    for environment in [tmux, bad] {
        let (mut controller, device) = pty();
        let terminal = open_in(environment, &mut controller, device, graphics);
        assert!(!terminal.capabilities().kitty_images, "{environment:?}");
    }
}

#[test]
fn a_silent_terminal_gives_no_background_no_images_and_modify_other_keys() {
    let (mut controller, device) = pty();
    let terminal = open(&mut controller, device, b"");
    assert_eq!(terminal.capabilities().background, None);
    assert!(!terminal.capabilities().kitty_images);
    terminal.write_all(b"|").unwrap();
    assert_eq!(read_until(&mut controller, b"|"), b"\x1b[>4;2m|");
}

#[test]
fn input_during_the_probe_reaches_the_first_reader() {
    let (mut controller, device) = pty();
    // A key, the last answer, and the start of an arrow key that the next read completes.
    let mut terminal = open(&mut controller, device, b"h\x1b[?62c\x1b[");
    let events = events(&mut terminal);
    controller.write_all(b"A").unwrap();

    let second = Duration::from_secs(1);
    let mut h = Key::new(Code::Char('h'));
    h.text = "h".to_owned();
    assert_eq!(events.recv_timeout(second).unwrap(), Event::Key(h));
    assert_eq!(events.recv_timeout(second).unwrap(), Event::Key(Key::new(Code::Up)));
}

/// Give the device of `controller` the size `columns` × `rows`, and `width` × `height` pixels for all cells.
fn set_size(controller: &File, columns: u16, rows: u16, width: u16, height: u16) {
    let size = Winsize {
        ws_row: rows,
        ws_col: columns,
        ws_xpixel: width,
        ws_ypixel: height,
    };
    tcsetwinsize(controller, size).unwrap();
}

#[test]
fn the_reader_gives_the_size_at_its_start_and_after_a_resize_or_a_resume() {
    let (mut controller, device) = pty();
    // A padding of 5 and 8 pixels does not count.
    set_size(&controller, 80, 24, 725, 440);
    let mut terminal = open(&mut controller, device, DEVICE_ATTRIBUTES);
    let (send, sizes) = mpsc::channel();
    terminal
        .start_reader(move |input| {
            if let Input::Event(Event::Resize(size)) = input {
                _ = send.send(size);
            }
        })
        .unwrap();
    let second = Duration::from_secs(1);
    let first = WindowSize {
        cells: Size { columns: 80, rows: 24 },
        cell_pixels: Some(Pixels { width: 9, height: 18 }),
    };
    assert_eq!(sizes.recv_timeout(second), Ok(first));

    // The process is no member of the session of the device, so the test sends the signals itself. A device without
    // pixels gives no cell size.
    for (signal, columns, rows) in [(Signal::WINCH, 100, 30), (Signal::CONT, 120, 40)] {
        set_size(&controller, columns, rows, 0, 0);
        kill_process(rustix::process::getpid(), signal).unwrap();
        let size = WindowSize {
            cells: Size { columns, rows },
            cell_pixels: None,
        };
        assert_eq!(sizes.recv_timeout(second), Ok(size), "{signal:?}");
    }
}

#[test]
fn the_reader_passes_the_events_and_drops_a_late_probe_answer() {
    let (mut controller, device) = pty();
    let mut terminal = open(&mut controller, device, DEVICE_ATTRIBUTES);
    let events = events(&mut terminal);

    // A key, a later background answer, a late probe answer that no one reads, and a key.
    controller
        .write_all(b"\x1b[A\x1b]11;rgb:ffff/ffff/ffff\x07\x1b[?62cx")
        .unwrap();
    let second = Duration::from_secs(1);
    assert_eq!(events.recv_timeout(second).unwrap(), Event::Key(Key::new(Code::Up)));
    let white = Rgb {
        red: 255,
        green: 255,
        blue: 255,
    };
    assert_eq!(events.recv_timeout(second).unwrap(), Event::Background(white));
    let mut x = Key::new(Code::Char('x'));
    x.text = "x".to_owned();
    assert_eq!(events.recv_timeout(second).unwrap(), Event::Key(x));
}

#[test]
fn a_second_reader_fails_and_the_first_goes_on() {
    let (mut controller, device) = pty();
    let mut terminal = open(&mut controller, device, DEVICE_ATTRIBUTES);
    let events = events(&mut terminal);
    let error = terminal.start_reader(|_| {}).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    controller.write_all(b"\x1b[A").unwrap();
    assert_eq!(
        events.recv_timeout(Duration::from_secs(1)).unwrap(),
        Event::Key(Key::new(Code::Up))
    );
}

#[test]
fn the_drop_stops_the_reader_before_it_restores_the_device() {
    let (mut controller, device) = pty();
    let probe = device.try_clone().unwrap();
    let mut terminal = open(&mut controller, device, DEVICE_ATTRIBUTES);
    let (entered, entry) = mpsc::channel();
    let (send, modes) = mpsc::channel();
    terminal
        .start_reader(move |_| {
            entered.send(()).unwrap();
            // The drop runs now. It must wait for this call before it restores the device.
            thread::sleep(Duration::from_millis(100));
            send.send(canonical(&probe)).unwrap();
        })
        .unwrap();
    controller.write_all(b"a").unwrap();
    entry.recv_timeout(Duration::from_secs(1)).unwrap();
    drop(terminal);
    assert_eq!(modes.recv_timeout(Duration::from_secs(1)), Ok(false));
}

/// Start the reader of `terminal`, and give the kind of each end of its input.
fn ends(terminal: &mut Terminal) -> mpsc::Receiver<io::ErrorKind> {
    let (send, ends) = mpsc::channel();
    terminal
        .start_reader(move |input| {
            if let Input::Ended(error) = input {
                _ = send.send(error.kind());
            }
        })
        .unwrap();
    ends
}

#[test]
fn an_input_that_ends_before_the_reader_starts_gives_the_end() {
    let (mut controller, device) = pty();
    let mut terminal = open(&mut controller, device, DEVICE_ATTRIBUTES);
    drop(controller);
    let ended = ends(&mut terminal);
    assert_eq!(
        ended.recv_timeout(Duration::from_secs(5)),
        Ok(io::ErrorKind::UnexpectedEof)
    );
}

#[test]
fn the_end_of_the_input_ends_the_reader_and_the_drop_gives_no_end() {
    let (mut controller, device) = pty();
    let mut terminal = open(&mut controller, device, DEVICE_ATTRIBUTES);
    let ended = ends(&mut terminal);
    // The close of the controller ends the input of the device. A busy macOS gives the hang-up after more than a
    // second.
    drop(controller);
    assert_eq!(
        ended.recv_timeout(Duration::from_secs(5)),
        Ok(io::ErrorKind::UnexpectedEof)
    );

    let (mut controller, device) = pty();
    let mut terminal = open(&mut controller, device, DEVICE_ATTRIBUTES);
    let ended = ends(&mut terminal);
    drop(terminal);
    // The thread ended without an end, so the channel closes empty.
    assert_eq!(
        ended.recv_timeout(Duration::from_secs(1)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
}

#[test]
fn a_child_process_does_not_keep_the_reader_from_its_stop() {
    let (mut controller, device) = pty();
    let mut terminal = open(&mut controller, device, DEVICE_ATTRIBUTES);
    terminal.start_reader(|_| {}).unwrap();
    let spawn = SPAWN.lock().unwrap();
    let mut child = Command::new("sleep").arg("30").spawn().unwrap();
    drop(spawn);
    // A thread reads the output, so the drop does not wait for a reader of the device output.
    let output = controller.try_clone().unwrap();
    thread::spawn(move || while (&output).read(&mut [0; 1024]).is_ok_and(|read| read > 0) {});
    let started = Instant::now();
    drop(terminal);
    let waited = started.elapsed();
    child.kill().unwrap();
    child.wait().unwrap();
    // A child that holds the write end of the stop pipe makes the stop wait for the child. The limit leaves room for a
    // busy machine.
    assert!(waited < Duration::from_secs(10), "the stop waited {waited:?}");
}

#[test]
fn more_bytes_of_a_cut_sequence_do_not_hold_back_its_flush() {
    let (mut controller, device) = pty();
    let mut terminal = open(&mut controller, device, DEVICE_ATTRIBUTES);
    let (send, events) = mpsc::channel();
    terminal
        .start_reader(move |input| match input {
            Input::Event(Event::Resize(_)) | Input::Ended(_) => {}
            Input::Event(event) => _ = send.send((event, Instant::now())),
        })
        .unwrap();
    // A CSI that never ends: a byte each 20 ms for 400 ms. A busy wait, because a macOS sleep overshoots.
    controller.write_all(b"\x1b[").unwrap();
    let started = Instant::now();
    let mut last = started;
    while started.elapsed() < Duration::from_millis(400) {
        if last.elapsed() >= Duration::from_millis(20) {
            controller.write_all(b"1").unwrap();
            last = Instant::now();
        }
    }
    let (first, at) = events.recv_timeout(Duration::from_secs(1)).unwrap();
    let mut alt = Key::new(Code::Char('['));
    alt.modifiers = Modifiers::ALT;
    assert_eq!(first, Event::Key(alt));
    assert!(at < last, "the flush came {:?} after the last byte", at - last);
}

#[test]
fn a_lone_escape_byte_of_the_probe_input_reaches_the_first_reader() {
    let (mut controller, device) = pty();
    let mut terminal = open(&mut controller, device, b"\x1b[?62c\x1b");
    let events = events(&mut terminal);
    assert_eq!(
        events.recv_timeout(Duration::from_secs(1)).unwrap(),
        Event::Key(Key::new(Code::Escape))
    );
}

/// The environment variable that makes the test binary the child of
/// [`the_device_stays_canonical_while_a_suspend_stops_the_process`].
const SUSPEND_CHILD: &str = "KVIK_TERM_SUSPEND_CHILD";

/// The kernel gives a signal of the group to any thread, so a suspend from a thread other than the main thread can
/// enter raw mode before the stop. Then the shell sees a raw device, and after `fg` nothing makes it raw again.
#[test]
fn the_device_stays_canonical_while_a_suspend_stops_the_process() {
    if std::env::var_os(SUSPEND_CHILD).is_some() {
        let device = File::from(io::stdin().as_fd().try_clone_to_owned().unwrap());
        // The main thread waits for this thread, as the main thread of a host waits for the thread of its runtime.
        let suspend = move || Terminal::from_file(device, Environment::default())?.suspend();
        thread::spawn(suspend).join().unwrap().unwrap();
        return;
    }
    // One run catches the race only sometimes.
    for _ in 0..20 {
        let (mut controller, device) = pty();
        let spawn = SPAWN.lock().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "terminal::tests::the_device_stays_canonical_while_a_suspend_stops_the_process",
            ])
            .env(SUSPEND_CHILD, "1")
            .stdin(device.try_clone().unwrap())
            .stdout(Stdio::piped())
            // The stop of the child group does not stop this test.
            .process_group(0)
            .spawn()
            .unwrap();
        drop(spawn);
        let pid = Pid::from_child(&child);
        read_until(&mut controller, b"\x1b[c");
        controller.write_all(DEVICE_ATTRIBUTES).unwrap();
        // A close of the device waits while its output is unread, on macOS about 600 ms for each exit of the child.
        let output = controller.try_clone().unwrap();
        thread::spawn(move || while (&output).read(&mut [0; 1024]).is_ok_and(|read| read > 0) {});
        let (_, status) = waitpid(Some(pid), WaitOptions::UNTRACED).unwrap().unwrap();
        assert!(status.stopped());
        assert!(canonical(&device));
        kill_process(pid, Signal::CONT).unwrap();
        // The options keep the exit for the wait of `child`.
        let end = waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::STOPPED | WaitIdOptions::NOWAIT,
        )
        .unwrap()
        .unwrap();
        if end.stopped() {
            child.kill().unwrap();
        }
        let output = child.wait_with_output().unwrap();
        assert!(!end.stopped(), "the process stopped a second time");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    }
}

#[test]
fn a_copy_is_osc_52_and_also_a_tmux_passthrough_in_tmux() {
    assert_eq!(clipboard_copy("hi", false), b"\x1b]52;c;aGk=\x07");
    assert_eq!(
        clipboard_copy("hi", true),
        b"\x1b]52;c;aGk=\x07\x1bPtmux;\x1b\x1b]52;c;aGk=\x07\x1b\\"
    );
}
