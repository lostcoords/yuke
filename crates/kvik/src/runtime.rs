//! The JavaScript engine and the local task that drives it.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::pin;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::task::Poll;
use std::time::Instant;

use rquickjs::{AsyncContext, AsyncRuntime, Ctx, Module, Object, Persistent, Value};
use tokio::sync::{Notify, oneshot};

use crate::display::Interface;
use crate::error::{Error, Level, Reporter, ScriptError, caught, report_job};
use crate::loader::{BakedModules, ModuleLoader, Modules, NameResolver};
use crate::native;
use crate::native::term::{Frames, drive};
use crate::native::{AppData, ContextAppData};
use crate::strip::Cache;
use crate::timers::{self, Timers};

/// The stack that the engine gives the JavaScript. The engine checks it, so a deep recursion throws a catchable
/// `RangeError` instead of an overflow of the thread, which would abort the process.
const STACK: usize = 8 << 20;

/// The room above [`STACK`] for the Rust frames. The engine checks only its own frames.
const THREAD_HEADROOM: usize = 2 << 20;

/// The stack of a thread that runs an engine: the stack of the engine and the room for the Rust frames.
pub const THREAD_STACK: usize = STACK + THREAD_HEADROOM;

/// The built-in module that adds the web globals, such as `AbortController`. It runs before any other module.
const WEB: &str = "kvik:internal/web";

/// A native group: it puts its functions on the export object of the native module, and reads its state from the
/// context.
pub type NativeGroup = for<'js> fn(&Ctx<'js>, &Object<'js>) -> rquickjs::Result<()>;

/// The settings of a runtime that exist before its engine starts. Each one has a default.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// The folder that keeps the JavaScript of each TypeScript file. The runtime makes it when it is missing. The
    /// default is `kvik/js` in `$XDG_CACHE_HOME`, else in `~/.cache`.
    pub cache: Option<PathBuf>,
    /// The client of `fetch`, so a host shares its own. The default is a new client with the user agent
    /// `kvik/<version>`.
    pub http: Option<Arc<kvik_http::Client>>,
    /// Where the terminal interface draws.
    pub terminal: Terminal,
    /// The built-in modules of the host. The runtime imports `kvik:internal/web` from them at its start.
    pub modules: BakedModules,
    /// Let every module import the `<prefix>:internal/` modules. Only the runner of the tests of yuke sets it; a
    /// plugin can never import them.
    pub internal_imports: bool,
}

/// Where the terminal interface of a runtime draws.
#[derive(Debug, Clone, Default)]
pub enum Terminal {
    /// No view, as `yuke -p`.
    #[default]
    None,
    /// The display of a host, which outlives a reload.
    Host(Interface),
}

/// The cache folder of the default [`Options`].
fn default_cache() -> PathBuf {
    let home_cache = || std::env::home_dir().map(|home| home.join(".cache"));
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|folder| folder.is_absolute())
        .or_else(home_cache)
        .unwrap_or_else(std::env::temp_dir)
        .join("kvik")
        .join("js")
}

/// A QuickJS runtime with a local drive task. A drop of the runtime asks the task to stop and does not wait.
/// [`Runtime::shutdown`] waits.
pub struct Runtime {
    access: Handle,
    reporter: Reporter,
    app_data: Rc<AppData>,
    /// Its drop asks the drive task to stop. Handles can still exist.
    stop: oneshot::Sender<()>,
    /// Its drop stops each later stretch of JavaScript, so the task ends at its next poll.
    stopping: Stopping,
    /// The engine stops each stretch of JavaScript after this time. A busy loop holds the thread, so no timer can stop it.
    deadline: Rc<Cell<Option<Instant>>>,
    /// Starts the frame loop with the snapshot of the start event. [`Runtime::show`] takes it.
    show: Option<oneshot::Sender<Option<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl fmt::Debug for Runtime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Runtime")
            .field("access", &self.access)
            .finish_non_exhaustive()
    }
}

/// The flag of the interrupt handler. A drop sets it, and the engine then stops each stretch of JavaScript.
#[derive(Debug)]
struct Stopping(Rc<Cell<bool>>);

impl Drop for Stopping {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

/// When the engine stops each stretch of JavaScript: after a stop, or after the deadline. The interrupt handler asks
/// it, and so does the check of an interrupt throw, because a script can throw an equal error itself.
#[derive(Debug, Clone)]
pub(crate) struct Interrupt {
    stopping: Rc<Cell<bool>>,
    deadline: Rc<Cell<Option<Instant>>>,
}

impl Interrupt {
    pub(crate) fn due(&self) -> bool {
        self.stopping.get() || self.deadline.get().is_some_and(|deadline| Instant::now() >= deadline)
    }
}

/// Weak access to the engine of a runtime, for code that can outlive the runtime: [`Handle::with`] runs code with
/// the context, and [`Handle::defer`] queues code from a place that cannot await, such as a drop.
#[derive(Debug, Clone)]
pub struct Handle {
    pub(crate) engine: Weak<Engine>,
}

impl Runtime {
    /// Start a runtime with the default [`Options`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::Script`] when the engine does not start.
    ///
    /// # Panics
    ///
    /// Panics outside a [`tokio::runtime::LocalRuntime`] or a [`tokio::task::LocalSet`].
    pub async fn new() -> Result<Self, Error> {
        Self::new_with(Options::default()).await
    }

    /// Build the engine with `options`, and start its local drive task.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Script`] when the engine does not start.
    ///
    /// # Panics
    ///
    /// Panics outside a [`tokio::runtime::LocalRuntime`] or a [`tokio::task::LocalSet`].
    pub async fn new_with(options: Options) -> Result<Self, Error> {
        let reporter = Reporter::new();
        let app_data = Rc::new(AppData::default());
        let (stop, stopped) = oneshot::channel();
        let (show, shown) = oneshot::channel();
        let stopping = Rc::new(Cell::new(false));
        let deadline = Rc::new(Cell::new(None));
        let engine = Rc::new(
            Engine::new(
                options,
                reporter.clone(),
                Rc::clone(&app_data),
                Rc::clone(&stopping),
                Rc::clone(&deadline),
                shown,
            )
            .await?,
        );
        let access = Handle {
            engine: Rc::downgrade(&engine),
        };
        let task = tokio::task::spawn_local(drive_engine(engine, stopped, reporter.clone()));

        Ok(Self {
            access,
            reporter,
            app_data,
            stop,
            stopping: Stopping(stopping),
            deadline,
            show: Some(show),
            task,
        })
    }

    /// Run `f` with the context of the engine, and return its answer. `f` uses the API of rquickjs.
    ///
    /// # Errors
    ///
    /// Returns the error of `f`, and [`Error::Stopped`] when the engine has ended.
    pub async fn with<F, R>(&self, f: F) -> Result<R, Error>
    where
        F: for<'js> AsyncFnOnce(Ctx<'js>) -> Result<R, Error> + 'static,
        R: 'static,
    {
        self.access.with(f).await
    }

    /// Store `value` in the app data, which the host and the natives share: a native reads it with its type. A later
    /// value of the same type replaces it.
    pub fn set_app_data<T: 'static>(&self, value: T) {
        self.app_data.set(value);
    }

    /// A copy of the app data of type `T`, or `None` when the runtime has none.
    pub fn app_data<T: Clone + 'static>(&self) -> Option<T> {
        self.app_data.get()
    }

    /// Send each entry of `console` to `console`, in place of a line on stdout (`log`, `info`, `debug`) or stderr
    /// (`warn`, `error`).
    pub fn set_console_function(&self, console: impl Fn(Level, String) + 'static) {
        self.reporter.set_console(Rc::new(console));
    }

    /// Send each fault to `fault`, in place of a line on stderr. A fault is a throw that belongs to no call, such as a
    /// throw in a timer callback or a promise rejection with no handler.
    pub fn set_fault_function(&self, fault: impl Fn(ScriptError) + 'static) {
        self.reporter.set_fault(Rc::new(fault));
    }

    /// Add the native module `name`: its exports are the functions that each group of `groups` puts on its object. A
    /// group reads its state from the app data, so store the state first. Call it before the first import of `name`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] when the engine has ended, and [`Error::Script`] when a group fails.
    pub async fn register_native_module(
        &self,
        name: &'static str,
        groups: &'static [NativeGroup],
    ) -> Result<(), Error> {
        let engine = self.access.engine.upgrade().ok_or(Error::Stopped)?;
        engine.modules.borrow_mut().insert_native(name);
        self.with(async move |ctx: Ctx<'_>| caught(&ctx, native::install(&ctx, name, groups)))
            .await
    }

    /// Run `cleanup` when the engine drops, before the context: it drops the saved JavaScript values of a state.
    pub fn add_cleanup(&self, cleanup: impl FnOnce() + 'static) {
        if let Some(engine) = self.access.engine.upgrade() {
            engine.on_drop.borrow_mut().push(Box::new(cleanup));
        }
    }

    /// Import the module `name`: a built-in module such as `yuke:tools`, or the absolute path of a file. Wait for its
    /// evaluation, top-level `await` included.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Script`] when a module of the import graph fails to resolve, to load, or to evaluate.
    /// Returns [`Error::Stopped`] when the task has ended or ends during the import.
    pub async fn import(&self, name: &str) -> Result<(), Error> {
        let name = name.to_owned();
        self.access
            .with(async move |ctx: Ctx<'_>| {
                let promise = caught(&ctx, Module::import(&ctx, name))?;
                caught(&ctx, promise.into_future::<Value<'_>>().await)?;
                Ok(())
            })
            .await
    }

    /// Stop each later stretch of JavaScript. The task stays until [`Runtime::shutdown`].
    /// A test that runs past its time limit calls it, so a cleanup does not wait for the loop of the test.
    pub fn interrupt(&self) {
        self.stopping.0.set(true);
    }

    /// Stop each stretch of JavaScript after `deadline`, or never with `None`.
    pub fn set_deadline(&self, deadline: Option<Instant>) {
        self.deadline.set(deadline);
    }

    /// Weak access to the engine, for code that can outlive this runtime.
    pub fn handle(&self) -> Handle {
        self.access.clone()
    }

    /// Start the frame loop on the display. Its start event has `snapshot` when the argument is `Some`. The inputs and
    /// the frames follow. Until this call, the runtime draws nothing and takes no input, so a reload can load a new
    /// runtime while the old one draws. A second call, or a call without a display, does nothing.
    pub fn show(&mut self, snapshot: Option<String>) {
        if let Some(show) = self.show.take() {
            // The frame loop has ended: the runtime has no display, or it stopped.
            _ = show.send(snapshot);
        }
    }

    /// Stop the JavaScript and wait for the end of the task.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Panicked`] when the task panicked, and [`Error::Stopped`] when the tokio runtime of the caller
    /// ends during the wait.
    pub async fn shutdown(self) -> Result<(), Error> {
        let Self {
            access: _,
            reporter: _,
            app_data: _,
            stop,
            stopping,
            deadline: _,
            show: _,
            task,
        } = self;
        drop(stopping);
        drop(stop);
        task.await.map_err(|error| {
            if !error.is_panic() {
                return Error::Stopped;
            }
            let panic = error.into_panic();
            let message = match panic.downcast::<String>() {
                Ok(text) => *text,
                Err(panic) => panic
                    .downcast_ref::<&str>()
                    .map_or_else(String::new, |text| (*text).to_owned()),
            };
            Error::Panicked(message)
        })
    }
}

impl Handle {
    /// Whether the engine has ended, so no code runs on it.
    pub fn has_ended(&self) -> bool {
        self.engine.strong_count() == 0
    }

    /// Run `f` on the engine before each later [`post`](Self::post), with no wait. A drop, which cannot await the
    /// context, starts its cleanup this way. Nothing runs when the engine has ended.
    pub fn defer(&self, f: impl for<'js> FnOnce(&Ctx<'js>) + 'static) {
        let Some(engine) = self.engine.upgrade() else {
            return;
        };
        engine.deferred.borrow_mut().push(Box::new(f));
        engine.deferred_added.notify_one();
    }

    /// Launch `f` on the engine with no result. The engine runs `f` until it ends or the engine stops. Each work of
    /// [`Handle::defer`] runs first.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] when the engine has ended.
    pub async fn post<F>(&self, f: F) -> Result<(), Error>
    where
        F: for<'js> AsyncFnOnce(Ctx<'js>) + 'static,
    {
        let engine = self.engine.upgrade().ok_or(Error::Stopped)?;
        engine
            .context
            .with(|ctx| {
                engine.run_deferred(&ctx);
                ctx.clone().spawn(async move { f(ctx).await });
            })
            .await;
        Ok(())
    }

    /// Run `f` on the engine task, and return its answer. A drop of the returned future drops the future of `f` at
    /// its next await. Only an interrupt or a deadline stops a loop without an await.
    ///
    /// # Errors
    ///
    /// Returns the error of `f`, and [`Error::Stopped`] when the engine has ended.
    pub async fn with<F, R>(&self, f: F) -> Result<R, Error>
    where
        F: for<'js> AsyncFnOnce(Ctx<'js>) -> Result<R, Error> + 'static,
        R: 'static,
    {
        let (mut reply, answer) = oneshot::channel();
        self.post(async move |ctx: Ctx<'_>| {
            tokio::select! {
                result = f(ctx) => {
                    // The caller has left.
                    _ = reply.send(result);
                }
                () = reply.closed() => {}
            }
        })
        .await?;
        answer.await.map_err(|_| Error::Stopped)?
    }
}

async fn drive_engine(engine: Rc<Engine>, mut stopped: oneshot::Receiver<()>, reporter: Reporter) {
    // The drive runs the promise reactions and the spawned futures. It holds the runtime, so it drops before the engine.
    let mut drive = pin!(engine.runtime.drive());
    loop {
        engine.context.with(|ctx| engine.run_deferred(&ctx)).await;
        tokio::select! {
            _ = &mut stopped => break,
            () = engine.deferred_added.notified() => {},
            job = std::future::poll_fn(|context| {
                // The drive ends only with the runtime, and the runtime outlives it. So a ready drive has a failed job,
                // and the next poll goes on with the rest of the queue.
                if let Poll::Ready(Err(job)) = drive.as_mut().poll(context) {
                    return Poll::Ready(job);
                }
                // A poll can end before it runs each job: the lock is busy, or the futures yield. So a rejection gets
                // the next poll too, and a handler that comes in it is in time. A rejection that waits wakes the drive.
                let mut pending = engine.rejections.pending.borrow_mut();
                for (_, error, _) in pending.extract_if(.., |(_, _, seen)| *seen) {
                    reporter.fault(error);
                }
                if !pending.is_empty() {
                    for (_, _, seen) in pending.iter_mut() {
                        *seen = true;
                    }
                    context.waker().wake_by_ref();
                }
                Poll::Pending
            }) => engine.context.with(|ctx| report_job(&ctx, &job, &reporter)).await,
        }
    }
}

/// The engine of the task, and the state that its callbacks share.
pub(crate) struct Engine {
    context: AsyncContext,
    runtime: AsyncRuntime,
    rejections: Rc<Rejections>,
    timers: Rc<Timers>,
    frames: Rc<Frames>,
    /// The work of [`Handle::defer`] that has not run yet.
    deferred: RefCell<Vec<Deferred>>,
    deferred_added: Notify,
    /// The cleanups that drop the saved values of the host state before the context drops.
    on_drop: RefCell<Vec<Box<dyn FnOnce()>>>,
    /// The built-in modules, which the loader reads and a host adds to.
    modules: Rc<RefCell<Modules>>,
}

/// Work that runs on the engine with the context.
type Deferred = Box<dyn for<'js> FnOnce(&Ctx<'js>)>;

impl Engine {
    fn run_deferred(&self, ctx: &Ctx<'_>) {
        let deferred = self.deferred.take();
        for f in deferred {
            f(ctx);
        }
    }

    async fn new(
        options: Options,
        reporter: Reporter,
        app_data: Rc<AppData>,
        stopping: Rc<Cell<bool>>,
        deadline: Rc<Cell<Option<Instant>>>,
        shown: oneshot::Receiver<Option<String>>,
    ) -> Result<Self, Error> {
        let engine_error = |error: rquickjs::Error| Error::Script(ScriptError::from_engine(&error));
        let runtime = AsyncRuntime::new().map_err(engine_error)?;
        let modules = Rc::new(RefCell::new(Modules::new(&[crate::baked::modules(), options.modules])));
        runtime.set_max_stack_size(STACK).await;
        runtime
            .set_loader(
                NameResolver {
                    modules: Rc::clone(&modules),
                    internal_imports: options.internal_imports,
                },
                ModuleLoader::new(
                    Rc::clone(&modules),
                    Cache::new(options.cache.unwrap_or_else(default_cache)),
                ),
            )
            .await;
        let interrupt = Interrupt { stopping, deadline };
        let handler = interrupt.clone();
        // The engine asks once for each 10,000 interrupt checks.
        runtime
            .set_interrupt_handler(Some(Box::new(move || handler.due())))
            .await;

        let rejections = Rc::new(Rejections::default());
        let tracker_rejections = Rc::clone(&rejections);
        runtime
            .set_host_promise_rejection_tracker(Some(Box::new(move |ctx, promise, reason, handled| {
                tracker_rejections.track(&ctx, promise, &reason, handled);
            })))
            .await;

        let context = AsyncContext::full(&runtime).await.map_err(engine_error)?;
        let timers = Rc::new(Timers::default());
        let display = match options.terminal {
            Terminal::None => None,
            Terminal::Host(interface) => Some(interface),
        };
        let frames = Rc::new(Frames::new(display));
        let http = options.http.unwrap_or_else(|| {
            let agent = concat!("kvik/", env!("CARGO_PKG_VERSION"));
            Arc::new(kvik_http::Client::new(kvik_http::http::HeaderValue::from_static(agent)))
        });
        let engine = Self {
            context,
            runtime,
            rejections,
            timers,
            frames,
            deferred: RefCell::new(Vec::new()),
            deferred_added: Notify::new(),
            on_drop: RefCell::new(Vec::new()),
            modules,
        };
        engine
            .context
            .with(|ctx| {
                if ctx.store_userdata(ContextAppData(app_data)).is_err() {
                    return Err(rquickjs::Error::Unknown);
                }
                native::store_state(&ctx, interrupt)?;
                native::store_state(&ctx, Rc::clone(&engine.frames))?;
                native::store_state(&ctx, http)?;
                native::store_state(&ctx, reporter.clone())?;
                timers::install(&ctx, &engine.timers, reporter.clone())?;
                crate::error::install_report_error(&ctx, reporter.clone())?;
                native::install(&ctx, native::GENERAL, &native::GENERAL_GROUPS)?;
                ctx.spawn(drive(ctx.clone(), Rc::clone(&engine.frames), shown, reporter));
                Ok(())
            })
            .await
            .map_err(engine_error)?;
        engine
            .context
            .with(|ctx| {
                let promise = caught(&ctx, Module::import(&ctx, WEB))?;
                caught(&ctx, promise.finish::<Value<'_>>()).map(drop)
            })
            .await?;

        Ok(engine)
    }
}

impl Drop for Engine {
    /// Drop each saved value before the fields drop the context and the runtime: a saved value that outlives the
    /// runtime aborts the process. A panic of the task drops the engine this way too.
    fn drop(&mut self) {
        self.timers.clear();
        for cleanup in self.on_drop.take() {
            cleanup();
        }
        self.frames.clear();
        self.rejections.pending.borrow_mut().clear();
    }
}

/// The promise rejections that no handler took yet, each with a mark that one poll of the drive ended after it.
#[derive(Debug, Default)]
struct Rejections {
    pending: RefCell<Vec<(Persistent<Value<'static>>, ScriptError, bool)>>,
}

impl Rejections {
    fn track<'js>(&self, ctx: &Ctx<'js>, promise: Value<'js>, reason: &Value<'js>, handled: bool) {
        let promise = Persistent::save(ctx, promise);
        if handled {
            self.pending
                .borrow_mut()
                .retain(|(rejected, _, _)| *rejected != promise);
        } else {
            // The conversion can run a getter that rejects another promise and calls this function again. So the
            // conversion comes before the borrow of `pending`.
            let error = ScriptError::from_value(ctx, reason);
            self.pending.borrow_mut().push((promise, error, false));
        }
    }
}
