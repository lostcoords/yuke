//! The native module `yuke:internal/native`: Rust functions for the built-in modules. The engine builds its export
//! object at its start, so a function can hold Rust state.

pub(crate) mod ai;
pub(crate) mod call;
mod clipboard;
mod console;
pub(crate) mod delivery;
mod encoding;
mod exec;
pub(crate) mod fs;
mod http;
pub(crate) mod images;
mod lines;
mod net;
mod process;
mod sessions;
pub(crate) mod term;
mod tools;
mod url;

use std::rc::Rc;
use std::sync::Arc;

use rquickjs::module::{Declarations, Declared, Exports, ModuleDef};
use rquickjs::{Ctx, Function, IntoJs, Module, Object};

use tokio::sync::mpsc;
use yuke_engine::CancellationToken;

use crate::error::{ErrorClass, Report, throw};
use crate::runtime::Options;
use crate::tools::Registry;

/// Throw `record`, the value that the promise of a native rejects with.
pub(crate) fn reject<'js>(ctx: &Ctx<'js>, record: impl IntoJs<'js>) -> rquickjs::Error {
    match record.into_js(ctx) {
        Ok(value) => ctx.throw(value),
        Err(error) => error,
    }
}

/// Throw the record `{ cancelled: true }`, which the promise of a native rejects with after a call of `cancel`.
pub(crate) fn cancelled(ctx: &Ctx<'_>) -> rquickjs::Error {
    #[derive(IntoJs)]
    struct Cancelled {
        cancelled: bool,
    }
    reject(ctx, Cancelled { cancelled: true })
}

/// A started operation: the promise of its value, and the function that stops it. Rust gives one to JavaScript for a
/// native, and JavaScript gives one to Rust for a tool call or a hook run.
#[derive(rquickjs::IntoJs, rquickjs::FromJs)]
pub(crate) struct Operation<'js> {
    pub(crate) promise: rquickjs::Promise<'js>,
    pub(crate) cancel: Function<'js>,
}

impl<'js> Operation<'js> {
    /// Start the future that `run` makes with a new token. A call of `cancel` cancels the token.
    pub(crate) fn start<F, R>(
        ctx: &Ctx<'js>,
        run: impl FnOnce(Ctx<'js>, CancellationToken) -> F,
    ) -> rquickjs::Result<Self>
    where
        F: Future<Output = rquickjs::Result<R>> + 'js,
        R: IntoJs<'js>,
    {
        let token = CancellationToken::new();
        let promise = rquickjs::Promise::wrap_future(ctx, run(ctx.clone(), token.clone()))?;
        let cancel = Function::new(ctx.clone(), move || token.cancel())?;
        Ok(Self { promise, cancel })
    }
}

/// The name of the native module.
const NAME: &str = "yuke:internal/native";

/// The module definition of the native module. Its exports are the functions of the object that the engine built, so
/// one place names each function.
struct Native;

impl ModuleDef for Native {
    fn declare(declarations: &Declarations<'_>) -> rquickjs::Result<()> {
        for name in names(declarations.module().ctx())? {
            declarations.declare(name)?;
        }
        Ok(())
    }

    fn evaluate<'js>(ctx: &Ctx<'js>, exports: &Exports<'js>) -> rquickjs::Result<()> {
        let object = exports_object(ctx)?;
        for name in names(ctx)? {
            let function = object.get::<_, Function<'js>>(name.as_str())?;
            exports.export(name, function)?;
        }
        Ok(())
    }
}

/// The protocol notice level of `name`: `debug`, `info`, `warn`, or `error`.
pub(crate) fn notice_level(name: &str) -> Option<yuke_protocol::NoticeLevel> {
    serde_json::from_value(serde_json::Value::String(name.to_owned())).ok()
}

/// The export object that [`install`] built. It is the only `Object` that the context keeps as user data.
fn exports_object<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Object<'js>> {
    ctx.userdata::<Object<'js>>()
        .map(|object| object.clone())
        .ok_or_else(|| throw(ctx, ErrorClass::Error, "the native module has no exports"))
}

/// The names of the functions of the native module.
pub(crate) fn names(ctx: &Ctx<'_>) -> rquickjs::Result<Vec<String>> {
    exports_object(ctx)?.keys::<String>().collect()
}

/// Declare the native module when `name` names it, or `None` otherwise.
pub(crate) fn declare<'js>(ctx: &Ctx<'js>, name: &str) -> Option<rquickjs::Result<Module<'js, Declared>>> {
    (name == NAME).then(|| Module::declare_def::<Native, _>(ctx.clone(), name))
}

/// A value of the host in the userdata of the context. The context keeps one value of each type.
struct State<T>(T);

#[expect(
    unsafe_code,
    reason = "context user data needs a lifetime, and a host value has none"
)]
// SAFETY: `T` is `'static`, so it holds no value with the lifetime of the context.
unsafe impl<T: 'static> rquickjs::JsLifetime<'_> for State<T> {
    type Changed<'to> = State<T>;
}

/// Store `value` for the natives. A later value of the same type replaces it.
pub(crate) fn store_state<T: 'static>(ctx: &Ctx<'_>, value: T) -> rquickjs::Result<()> {
    match ctx.store_userdata(State(value)) {
        Ok(_) => Ok(()),
        Err(_) => Err(throw(ctx, ErrorClass::Error, "the context is reading its state")),
    }
}

/// A copy of the stored value of type `T`, or `None` when the engine stored none.
pub(crate) fn find_state<T: Clone + 'static>(ctx: &Ctx<'_>) -> Option<T> {
    ctx.userdata::<State<T>>().map(|stored| stored.0.clone())
}

/// A copy of the stored value of type `T`. A native group reads it once, when the engine adds the group.
pub(crate) fn state<T: Clone + 'static>(ctx: &Ctx<'_>) -> rquickjs::Result<T> {
    match find_state(ctx) {
        Some(stored) => Ok(stored),
        None => Err(throw(
            ctx,
            ErrorClass::Error,
            &format!("the engine has no state {}", std::any::type_name::<T>()),
        )),
    }
}

/// Store the state of the natives, and build the export object of the native module.
pub(crate) fn install(
    ctx: &Ctx<'_>,
    registry: &Rc<Registry>,
    options: &Options,
    frames: &Rc<term::Frames>,
    reports: mpsc::UnboundedSender<Report>,
) -> rquickjs::Result<()> {
    store_state(ctx, Rc::clone(registry))?;
    store_state(ctx, Rc::clone(frames))?;
    store_state(ctx, Rc::clone(&options.models))?;
    store_state(ctx, Rc::clone(&options.sessions))?;
    store_state(ctx, Arc::clone(&options.http))?;
    store_state(ctx, options.test_host.clone())?;
    store_state(ctx, reports)?;

    let object = Object::new(ctx.clone())?;
    let queue = delivery::Queue::new(ctx, &object)?;
    for add in [
        sessions::add,
        term::add,
        ai::add,
        fs::add,
        clipboard::add,
        images::add,
        http::add,
        process::add,
        net::add,
        lines::add,
        encoding::add,
        url::add,
        console::add,
        tools::add,
        crate::test_host::add,
    ] {
        add(ctx, &object)?;
    }
    if ctx.store_userdata(queue).is_err() {
        return Err(throw(ctx, ErrorClass::Error, "the delivery queue cannot be stored"));
    }
    match ctx.store_userdata(object) {
        Ok(_) => Ok(()),
        Err(_) => Err(throw(ctx, ErrorClass::Error, "the native module cannot be stored")),
    }
}
