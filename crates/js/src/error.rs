//! The errors of the runtime, and the conversion of a thrown JavaScript value into a Rust value.

use std::cell::RefCell;
use std::fmt;
use std::io::{self, Write};
use std::rc::Rc;

use rquickjs::{
    CatchResultExt, CaughtError, Coerced, Constructor, Ctx, Exception, FromJs, Function, JobError, Object, Value,
};

use crate::native::find_state;
use crate::runtime::Interrupt;

/// The failure of a call into the runtime.
#[derive(Debug)]
pub enum Error {
    /// The JavaScript threw, or the engine refused the operation.
    Script(ScriptError),

    /// The engine task has ended.
    Stopped,

    /// The engine task panicked. The text is the message of the panic.
    Panicked(String),

    /// The workspace folder of a session is not UTF-8, so the JavaScript cannot name it.
    Folder(std::path::PathBuf),
}

/// The level of an entry of `console` or of a notice: `debug` for `console.log` and `console.debug`, and `info`,
/// `warn`, and `error` for the methods of those names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// `console.log` and `console.debug`.
    Debug,
    /// `console.info`.
    Info,
    /// `console.warn`.
    Warn,
    /// `console.error`.
    Error,
}

impl Level {
    /// The name of the level, as JavaScript writes it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    /// The level of the name `name`, as the console module sends it.
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "debug" => Some(Self::Debug),
            "info" => Some(Self::Info),
            "warn" => Some(Self::Warn),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// Receives each entry of `console`: its level and its formatted text. An error gives its stack frames on more lines.
pub(crate) type ConsoleFunction = Rc<dyn Fn(Level, String)>;

/// Receives each fault: a throw that belongs to no call, such as a throw in a timer callback or a promise rejection
/// with no handler.
pub(crate) type FaultFunction = Rc<dyn Fn(ScriptError)>;

/// Where the runtime sends what it reports outside of a call. Without a function of the host, each report is a line on
/// stdout or stderr.
#[derive(Clone)]
pub(crate) struct Reporter {
    /// Shared, so a function that the host sets later reaches each copy.
    functions: Rc<RefCell<ReportFunctions>>,
}

struct ReportFunctions {
    console: ConsoleFunction,
    fault: FaultFunction,
}

impl Reporter {
    pub(crate) fn new() -> Self {
        let functions = ReportFunctions {
            // As in Node, Deno, and Bun: `log`, `info`, and `debug` go to stdout, `warn` and `error` to stderr.
            console: Rc::new(|level, text| {
                // A closed stream has no reader.
                _ = match level {
                    Level::Debug | Level::Info => writeln!(io::stdout(), "{text}"),
                    Level::Warn | Level::Error => writeln!(io::stderr(), "{text}"),
                };
            }),
            fault: Rc::new(|fault| {
                // A closed stderr has no reader.
                _ = writeln!(io::stderr(), "{fault}");
            }),
        };
        Self {
            functions: Rc::new(RefCell::new(functions)),
        }
    }

    pub(crate) fn set_console(&self, console: ConsoleFunction) {
        self.functions.borrow_mut().console = console;
    }

    pub(crate) fn set_fault(&self, fault: FaultFunction) {
        self.functions.borrow_mut().fault = fault;
    }

    pub(crate) fn console(&self, level: Level, text: String) {
        // The copy ends the borrow, so the function can set a new one.
        let console = Rc::clone(&self.functions.borrow().console);
        console(level, text);
    }

    pub(crate) fn fault(&self, fault: ScriptError) {
        let report = Rc::clone(&self.functions.borrow().fault);
        report(fault);
    }
}

/// What yuke reports outside of a call: the reports of the runtime and the notices and the events of the plugins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// A timer callback threw, or a promise rejection got no handler in the drive that settled it.
    Fault(ScriptError),
    /// A plugin sent a notice, or the setup or the cleanup of the session of a plugin failed.
    Notice(yuke_protocol::NoticeParams),
    /// A plugin sent an event for the clients.
    Event(yuke_protocol::ExtensionEventParams),
    /// A script wrote an entry with `console`. The host shows it as a notice from the source `console`.
    Console {
        /// The level of the entry.
        level: Level,
        /// The formatted entry. An error gives its stack frames on more lines.
        text: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Script(error) => error.fmt(f),
            Self::Stopped => f.write_str("the JavaScript runtime has ended"),
            Self::Panicked(message) => write!(f, "the JavaScript runtime panicked: {message}"),
            Self::Folder(folder) => write!(f, "the workspace folder {} is not UTF-8", folder.display()),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            // The text is the text of the inner error, so the source is the source of the inner error.
            Self::Script(error) => error.source(),
            Self::Stopped | Self::Panicked(_) | Self::Folder(_) => None,
        }
    }
}

/// A thrown JavaScript value, copied out of the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptError {
    /// The `name` of a thrown `Error`, for example `TypeError`. A throw of another value and a failure of the engine
    /// have no name.
    pub name: Option<String>,

    /// The `message` of a thrown `Error`, or the string form of another thrown value.
    pub message: String,

    /// The `stack` of a thrown `Error`. Each frame names its module, line, and column.
    pub stack: Option<String>,
}

impl ScriptError {
    /// Throw this error again in `ctx`: an error of the global class of its name, with its message and its stack. An
    /// error without a name, or with the name of no class, is an `Error`.
    pub(crate) fn rethrow(&self, ctx: &Ctx<'_>) -> rquickjs::Error {
        let globals = ctx.globals();
        let built = self
            .name
            .as_deref()
            .and_then(|name| globals.get::<_, Constructor<'_>>(name).ok())
            .map_or_else(|| globals.get::<_, Constructor<'_>>("Error"), Ok)
            .and_then(|class| class.construct::<_, Object<'_>>((self.message.as_str(),)))
            .and_then(|error| {
                if let Some(stack) = &self.stack {
                    error.set("stack", stack.as_str())?;
                }
                Ok(error)
            });
        match built {
            Ok(error) => ctx.throw(error.into_value()),
            Err(error) => error,
        }
    }

    /// Copy the thrown `value` out of the engine.
    pub(crate) fn from_value<'js>(ctx: &Ctx<'js>, value: &Value<'js>) -> Self {
        match value.as_object().cloned().and_then(Exception::from_object) {
            // The error of `using` has an empty message, so its text names the error that it suppressed and its own.
            Some(exception) if text_of(ctx, &exception, "name").as_deref() == Some("SuppressedError") => {
                let part = |key: &str| {
                    if let Ok(value) = exception.get::<_, Value<'js>>(key) {
                        return Self::from_value(ctx, &value).to_string();
                    }
                    // The getter left its own exception, which belongs to no caller.
                    drop(ctx.catch());
                    String::new()
                };
                Self {
                    name: Some("SuppressedError".to_owned()),
                    message: format!("{}\nThen a disposal threw: {}", part("suppressed"), part("error")),
                    stack: None,
                }
            }
            Some(exception) => Self {
                name: text_of(ctx, &exception, "name"),
                message: text_of(ctx, &exception, "message").unwrap_or_default(),
                // An error that the host makes has no frame, and its stack is empty.
                stack: text_of(ctx, &exception, "stack").filter(|stack| !stack.trim().is_empty()),
            },
            None => Self {
                name: None,
                message: string_form(ctx, value),
                stack: None,
            },
        }
    }

    /// An error of the engine that is not a JavaScript throw, for example a failed conversion.
    pub(crate) fn from_engine(error: &rquickjs::Error) -> Self {
        Self {
            name: None,
            message: error.to_string(),
            stack: None,
        }
    }
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(name) = &self.name {
            write!(f, "{name}: ")?;
        }
        f.write_str(&self.message)?;
        if let Some(stack) = &self.stack {
            write!(f, "\n{}", stack.trim_end())?;
        }
        Ok(())
    }
}

impl std::error::Error for ScriptError {}

/// The text property `key` of a thrown `Error`. A getter that throws gives no text.
fn text_of<'js>(ctx: &Ctx<'js>, exception: &Exception<'js>, key: &str) -> Option<String> {
    if let Ok(text) = exception.get::<_, Option<String>>(key) {
        return text;
    }
    // The getter left its own exception, which belongs to no caller.
    drop(ctx.catch());
    None
}

/// The string form of a thrown value that is not an `Error`. A conversion that throws gives the debug form.
fn string_form<'js>(ctx: &Ctx<'js>, value: &Value<'js>) -> String {
    if let Ok(Coerced(text)) = Coerced::<String>::from_js(ctx, value.clone()) {
        return text;
    }
    // The conversion left its own exception, which belongs to no caller.
    drop(ctx.catch());
    format!("{value:?}")
}

/// The message of the throw of the interrupt handler, in `JS_ThrowInterrupted` of the engine.
const INTERRUPTED: &str = "interrupted";

/// Whether `value` is the throw of the interrupt handler, which stops the JavaScript. The engine makes each
/// `InternalError` uncatchable, such as `out of memory`, so the message tells the interrupt apart. A script can throw
/// an equal error, so the interrupt must also be due.
fn is_interrupt(ctx: &Ctx<'_>, value: &Value<'_>) -> bool {
    value.is_uncatchable_error()
        && value
            .as_object()
            .and_then(|error| error.get::<_, String>("message").ok())
            .is_some_and(|message| message == INTERRUPTED)
        && find_state::<Interrupt>(ctx).is_some_and(|interrupt| interrupt.due())
}

/// Turn the result of an engine call into a runtime result. An interrupt, at the shutdown of the runtime or at a
/// deadline, becomes [`Error::Stopped`].
pub(crate) fn caught<T>(ctx: &Ctx<'_>, result: rquickjs::Result<T>) -> Result<T, Error> {
    result.catch(ctx).map_err(|error| match error {
        CaughtError::Exception(exception) if is_interrupt(ctx, exception.as_value()) => Error::Stopped,
        CaughtError::Exception(exception) => Error::Script(ScriptError::from_value(ctx, exception.as_value())),
        CaughtError::Value(value) if is_interrupt(ctx, &value) => Error::Stopped,
        CaughtError::Value(value) => Error::Script(ScriptError::from_value(ctx, &value)),
        CaughtError::Error(error) => Error::Script(ScriptError::from_engine(&error)),
    })
}

/// Run each pending job, and send the exception of each failed job as a fault.
pub(crate) fn drain_jobs(ctx: &Ctx<'_>, reporter: &Reporter) {
    while let Err(job) = ctx.drain_jobs() {
        report_job(ctx, &job, reporter);
    }
}

/// Send the exception of the failed job `job` as a fault. An interrupt is no fault: a stop or a deadline makes it.
pub(crate) fn report_job(ctx: &Ctx<'_>, job: &JobError, reporter: &Reporter) {
    let fault = match job.into_value(ctx) {
        Ok(value) if is_interrupt(ctx, &value) => return,
        Ok(value) => ScriptError::from_value(ctx, &value),
        Err(error) => ScriptError::from_engine(&error),
    };
    reporter.fault(fault);
}

/// Add the global `reportError(error)` of the web: it reports `error` as a fault without a throw.
pub(crate) fn install_report_error<'js>(ctx: &Ctx<'js>, reporter: Reporter) -> rquickjs::Result<()> {
    let report = Function::new(ctx.clone(), move |ctx: Ctx<'js>, error: Value<'js>| {
        reporter.fault(ScriptError::from_value(&ctx, &error));
    })?;
    ctx.globals().set("reportError", report)
}

/// The class of an error that a native throws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorClass {
    Error,
    TypeError,
    SyntaxError,
}

impl ErrorClass {
    /// The name of the global constructor of the class.
    fn name(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::TypeError => "TypeError",
            Self::SyntaxError => "SyntaxError",
        }
    }
}

/// Throw a new error of `class` with `message`. A constructed error keeps the whole message, and a typed throw of the
/// engine cuts it at 255 bytes.
pub(crate) fn throw(ctx: &Ctx<'_>, class: ErrorClass, message: &str) -> rquickjs::Error {
    let built = ctx
        .globals()
        .get::<_, Constructor<'_>>(class.name())
        .and_then(|constructor| constructor.construct::<_, Value<'_>>((message,)));
    match built {
        Ok(error) => ctx.throw(error),
        Err(error) => error,
    }
}
