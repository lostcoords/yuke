//! The native module `yuke:internal/native`: Rust functions for the built-in modules. The engine builds its export
//! object at its start, so a function can hold Rust state.

pub(crate) mod ai;
pub(crate) mod call;
pub(crate) mod clipboard;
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
pub(crate) mod sessions;
pub(crate) mod term;
pub(crate) mod tools;
mod url;

use std::cell::RefCell;
use std::collections::HashMap;

use rquickjs::module::{Declarations, Exports, ModuleDef};
use rquickjs::{Ctx, Function, IntoJs, Object};

use yuke_engine::CancellationToken;

use crate::error::{ErrorClass, throw};
use crate::runtime::NativeGroup;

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

/// The name of the native module of the general natives.
pub(crate) const GENERAL: &str = "kvik:internal/native";

/// The name of the native module of the natives of yuke.
pub(crate) const YUKE: &str = "yuke:internal/native";

/// The general native groups.
pub(crate) const GENERAL_GROUPS: [NativeGroup; 9] = [
    term::add,
    fs::add,
    http::add,
    process::add,
    net::add,
    lines::add,
    encoding::add,
    url::add,
    console::add,
];

/// The export object of each native module, by the name of the module.
type NativeExports<'js> = RefCell<HashMap<String, Object<'js>>>;

/// The module definition of each native module. Its exports are the functions of the object that [`install`] built
/// for its name, so one place names each function.
pub(crate) struct Native;

impl ModuleDef for Native {
    fn declare(declarations: &Declarations<'_>) -> rquickjs::Result<()> {
        let module = declarations.module();
        let name: String = module.name()?;
        for function in names(module.ctx(), &name)? {
            declarations.declare(function)?;
        }
        Ok(())
    }

    fn evaluate<'js>(ctx: &Ctx<'js>, exports: &Exports<'js>) -> rquickjs::Result<()> {
        let name: String = exports.module().name()?;
        let object = exports_object(ctx, &name)?;
        for function in names(ctx, &name)? {
            let value = object.get::<_, Function<'js>>(function.as_str())?;
            exports.export(function, value)?;
        }
        Ok(())
    }
}

/// The protocol notice level of `name`: `debug`, `info`, `warn`, or `error`.
pub(crate) fn notice_level(name: &str) -> Option<yuke_protocol::NoticeLevel> {
    serde_json::from_value(serde_json::Value::String(name.to_owned())).ok()
}

/// The export object that [`install`] built for the native module `module`.
fn exports_object<'js>(ctx: &Ctx<'js>, module: &str) -> rquickjs::Result<Object<'js>> {
    ctx.userdata::<NativeExports<'js>>()
        .and_then(|exports| exports.borrow().get(module).cloned())
        .ok_or_else(|| {
            throw(
                ctx,
                ErrorClass::Error,
                &format!("the native module {module} has no exports"),
            )
        })
}

/// The names of the functions of the native module `module`.
pub(crate) fn names(ctx: &Ctx<'_>, module: &str) -> rquickjs::Result<Vec<String>> {
    exports_object(ctx, module)?.keys::<String>().collect()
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

/// Build the export object of the native module `module` from `groups`.
pub(crate) fn install(ctx: &Ctx<'_>, module: &str, groups: &[NativeGroup]) -> rquickjs::Result<()> {
    let object = Object::new(ctx.clone())?;
    for add in groups {
        add(ctx, &object)?;
    }
    if ctx.userdata::<NativeExports<'_>>().is_none() && ctx.store_userdata(NativeExports::default()).is_err() {
        return Err(throw(ctx, ErrorClass::Error, "the native modules cannot be stored"));
    }
    match ctx.userdata::<NativeExports<'_>>() {
        Some(exports) => {
            exports.borrow_mut().insert(module.to_owned(), object);
            Ok(())
        }
        None => Err(throw(ctx, ErrorClass::Error, "the native modules cannot be stored")),
    }
}
