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
use tokio::sync::{Notify, oneshot, watch};

use crate::display::Interface;
use crate::error::{ConsoleFunction, Error, FaultFunction, Level, Reporter, ScriptError, caught, report_job};
use crate::loader::{ModuleLoader, Modules, NameResolver};
use crate::native;
use crate::native::term::{Frames, drive};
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
const WEB: &str = "yuke:internal/web";

/// A native group: it puts its functions on the export object of the native module, and reads its state from the
/// context.
pub(crate) type NativeGroup = for<'js> fn(&Ctx<'js>, &Object<'js>) -> rquickjs::Result<()>;

/// Stores one state value in the context.
type StoreState = Box<dyn for<'js> FnOnce(&Ctx<'js>) -> rquickjs::Result<()>>;

/// The settings and the parts of a runtime. [`Runtime::builder`] makes one, and [`Builder::build`] starts the runtime.
pub struct Builder {
    cache: PathBuf,
    http: Arc<yuke_http::Client>,
    display: Option<Interface>,
    internal_imports: bool,
    states: Vec<StoreState>,
    natives: Vec<NativeGroup>,
    on_drop: Vec<Box<dyn FnOnce()>>,
    console: Option<ConsoleFunction>,
    fault: Option<FaultFunction>,
}

impl fmt::Debug for Builder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Builder")
            .field("cache", &self.cache)
            .field("display", &self.display)
            .field("internal_imports", &self.internal_imports)
            .finish_non_exhaustive()
    }
}

/// A part that a program adds to a runtime: its state, its natives, and its cleanups. Each `FnOnce(&mut Builder)` is
/// an extension.
pub trait Extension {
    /// Add the part to `builder`.
    fn build(self, builder: &mut Builder);
}

impl<F: FnOnce(&mut Builder)> Extension for F {
    fn build(self, builder: &mut Builder) {
        self(builder);
    }
}

impl Builder {
    /// Draw the frames of the terminal interface on `interface`. With `None`, the default, the runtime has no view, as
    /// `yuke -p`.
    pub fn display(&mut self, interface: Option<Interface>) -> &mut Self {
        self.display = interface;
        self
    }

    /// Let every module import the `yuke:internal/` modules when `allowed` is true. The default is false. Only the
    /// runner of the tests of yuke allows it; a plugin can never import them.
    pub fn internal_imports(&mut self, allowed: bool) -> &mut Self {
        self.internal_imports = allowed;
        self
    }

    /// Add the part `extension`.
    pub fn extension(&mut self, extension: impl Extension) -> &mut Self {
        extension.build(self);
        self
    }

    /// Send each entry of `console` to `console`, in place of a line on stdout (`log`, `info`, `debug`) or stderr
    /// (`warn`, `error`).
    pub fn set_console_function(&mut self, console: impl Fn(Level, String) + 'static) -> &mut Self {
        self.console = Some(Rc::new(console));
        self
    }

    /// Send each fault to `fault`, in place of a line on stderr. A fault is a throw that belongs to no call, such as
    /// a throw in a timer callback or a promise rejection with no handler.
    pub fn set_fault_function(&mut self, fault: impl Fn(ScriptError) + 'static) -> &mut Self {
        self.fault = Some(Rc::new(fault));
        self
    }

    /// Store `value` in the context before the natives start. A later value of the same type replaces it.
    pub(crate) fn state<T: 'static>(&mut self, value: T) -> &mut Self {
        self.states.push(Box::new(move |ctx| native::store_state(ctx, value)));
        self
    }

    /// Add the functions of `group` to the native module.
    pub(crate) fn native(&mut self, group: NativeGroup) -> &mut Self {
        self.natives.push(group);
        self
    }

    /// Run `cleanup` when the engine drops, before the context: it drops the saved values of a state.
    pub(crate) fn on_drop(&mut self, cleanup: impl FnOnce() + 'static) -> &mut Self {
        self.on_drop.push(Box::new(cleanup));
        self
    }

    /// Build the engine and start its local drive task. The parts of the extensions go to this runtime, and the
    /// builder keeps only its settings.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Script`] when the engine does not start.
    ///
    /// # Panics
    ///
    /// Panics outside a [`tokio::runtime::LocalRuntime`] or a [`tokio::task::LocalSet`].
    pub async fn build(&mut self) -> Result<Runtime, Error> {
        let parts = Parts {
            cache: self.cache.clone(),
            http: Arc::clone(&self.http),
            display: self.display.clone(),
            internal_imports: self.internal_imports,
            states: std::mem::take(&mut self.states),
            natives: std::mem::take(&mut self.natives),
            on_drop: std::mem::take(&mut self.on_drop),
            reporter: Reporter::new(self.console.take(), self.fault.take()),
        };
        Runtime::start(parts).await
    }
}

/// What [`Builder::build`] gives the engine.
struct Parts {
    cache: PathBuf,
    http: Arc<yuke_http::Client>,
    display: Option<Interface>,
    internal_imports: bool,
    states: Vec<StoreState>,
    natives: Vec<NativeGroup>,
    on_drop: Vec<Box<dyn FnOnce()>>,
    reporter: Reporter,
}

/// A QuickJS runtime with a local drive task. A drop of the runtime asks the task to stop and does not wait.
/// [`Runtime::shutdown`] waits.
pub struct Runtime {
    access: EngineAccess,
    /// True while [`Handle::load_plugins`] runs. A turn waits for its end.
    loading: watch::Sender<bool>,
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
            .field("access", &self.access())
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

/// A weak handle that opens sessions on a runtime.
#[derive(Clone)]
pub struct Handle {
    pub(crate) access: EngineAccess,
    pub(crate) loading: watch::Sender<bool>,
}

impl fmt::Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handle")
            .field("access", &self.access)
            .finish_non_exhaustive()
    }
}

/// Weak access to the engine. Script handles can outlive the engine.
#[derive(Debug, Clone)]
pub(crate) struct EngineAccess {
    pub(crate) engine: Weak<Engine>,
}

impl Runtime {
    /// A builder of a runtime that keeps the JavaScript of each TypeScript file in `cache` and fetches with `http`. The
    /// runtime makes `cache` when it is missing. The consumer chooses the idle timeout of `http`.
    pub fn builder(cache: PathBuf, http: Arc<yuke_http::Client>) -> Builder {
        Builder {
            cache,
            http,
            display: None,
            internal_imports: false,
            states: Vec::new(),
            natives: Vec::new(),
            on_drop: Vec::new(),
            console: None,
            fault: None,
        }
    }

    async fn start(parts: Parts) -> Result<Self, Error> {
        let reporter = parts.reporter.clone();
        let (stop, stopped) = oneshot::channel();
        let (show, shown) = oneshot::channel();
        let stopping = Rc::new(Cell::new(false));
        let deadline = Rc::new(Cell::new(None));
        let engine = Rc::new(Engine::new(parts, Rc::clone(&stopping), Rc::clone(&deadline), shown).await?);
        let access = EngineAccess {
            engine: Rc::downgrade(&engine),
        };
        let task = tokio::task::spawn_local(drive_engine(engine, stopped, reporter));

        let runtime = Self {
            access,
            loading: watch::Sender::new(false),
            stop,
            stopping: Stopping(stopping),
            deadline,
            show: Some(show),
            task,
        };
        Ok(runtime)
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
        self.access()
            .run(async move |ctx: Ctx<'_>| {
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
    pub(crate) fn set_deadline(&self, deadline: Option<Instant>) {
        self.deadline.set(deadline);
    }

    pub(crate) fn access(&self) -> EngineAccess {
        self.access.clone()
    }

    /// A handle that opens sessions on this runtime.
    pub fn handle(&self) -> Handle {
        Handle {
            access: self.access(),
            loading: self.loading.clone(),
        }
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
            loading: _,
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

impl EngineAccess {
    /// Run `f` on the engine before each later [`post`](Self::post), with no wait. A drop, which cannot await the
    /// context, starts its cleanup this way. Nothing runs when the engine has ended.
    pub(crate) fn defer(&self, f: impl for<'js> FnOnce(&Ctx<'js>) + 'static) {
        let Some(engine) = self.engine.upgrade() else {
            return;
        };
        engine.deferred.borrow_mut().push(Box::new(f));
        engine.deferred_added.notify_one();
    }

    /// Launch `f` on the engine with no result. The engine runs `f` until it ends or the engine stops.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] when the engine has ended.
    pub(crate) async fn post<F>(&self, f: F) -> Result<(), Error>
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
    pub(crate) async fn run<F, R>(&self, f: F) -> Result<R, Error>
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
    /// The work of [`EngineAccess::defer`] that has not run yet.
    deferred: RefCell<Vec<Deferred>>,
    deferred_added: Notify,
    /// The cleanups that drop the saved values of the host state before the context drops.
    on_drop: Vec<Box<dyn FnOnce()>>,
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
        parts: Parts,
        stopping: Rc<Cell<bool>>,
        deadline: Rc<Cell<Option<Instant>>>,
        shown: oneshot::Receiver<Option<String>>,
    ) -> Result<Self, Error> {
        let reporter = parts.reporter;
        let engine_error = |error: rquickjs::Error| Error::Script(ScriptError::from_engine(&error));
        let runtime = AsyncRuntime::new().map_err(engine_error)?;
        let modules = Rc::new(Modules::new());
        runtime.set_max_stack_size(STACK).await;
        runtime
            .set_loader(
                NameResolver {
                    modules: Rc::clone(&modules),
                    internal_imports: parts.internal_imports,
                },
                ModuleLoader::new(modules, Cache::new(parts.cache)),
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
        let frames = Rc::new(Frames::new(parts.display));
        let engine = Self {
            context,
            runtime,
            rejections,
            timers,
            frames,
            deferred: RefCell::new(Vec::new()),
            deferred_added: Notify::new(),
            on_drop: parts.on_drop,
        };
        engine
            .context
            .with(|ctx| {
                native::store_state(&ctx, interrupt)?;
                native::store_state(&ctx, Rc::clone(&engine.frames))?;
                native::store_state(&ctx, parts.http)?;
                native::store_state(&ctx, reporter.clone())?;
                for store in parts.states {
                    store(&ctx)?;
                }
                timers::install(&ctx, &engine.timers, reporter.clone())?;
                crate::error::install_report_error(&ctx, reporter.clone())?;
                native::install(&ctx, native::GENERAL, &native::GENERAL_GROUPS)?;
                native::install(&ctx, native::YUKE, &parts.natives)?;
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
        for cleanup in self.on_drop.drain(..) {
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
