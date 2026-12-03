//! The native modules: Rust functions for the built-in modules. `kvik:internal/native` holds the general natives, and a
//! host adds its own module with [`crate::Runtime::register_native_module`]. A native reads its state from the app data
//! when its group starts, so a function can hold Rust state.

mod console;
mod encoding;
pub mod fs;
mod http;
mod lines;
mod net;
mod process;
pub(crate) mod term;
mod url;

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rquickjs::module::{Declarations, Exports, ModuleDef};
use rquickjs::{Ctx, Function, IntoJs, Object};

use tokio_util::sync::CancellationToken;

use crate::error::{ErrorClass, throw};
use crate::runtime::NativeGroup;

/// Throw `record`, the value that the promise of a native rejects with.
pub fn reject<'js>(ctx: &Ctx<'js>, record: impl IntoJs<'js>) -> rquickjs::Error {
    match record.into_js(ctx) {
        Ok(value) => ctx.throw(value),
        Err(error) => error,
    }
}

/// Throw the record `{ cancelled: true }`, which the promise of a native rejects with after a call of `cancel`.
pub fn cancelled(ctx: &Ctx<'_>) -> rquickjs::Error {
    #[derive(IntoJs)]
    struct Cancelled {
        cancelled: bool,
    }
    reject(ctx, Cancelled { cancelled: true })
}

/// A started operation: the promise of its value, and the function that stops it. Rust gives one to JavaScript for a
/// native, and JavaScript gives one to Rust for work that the host starts in JavaScript.
#[derive(rquickjs::IntoJs, rquickjs::FromJs)]
pub struct Operation<'js> {
    /// Settles with the value of the operation.
    pub promise: rquickjs::Promise<'js>,
    /// Stops the operation.
    pub cancel: Function<'js>,
}

impl std::fmt::Debug for Operation<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Operation").finish_non_exhaustive()
    }
}

impl<'js> Operation<'js> {
    /// Start the future that `run` makes with a new token. A call of `cancel` cancels the token.
    ///
    /// # Errors
    ///
    /// Returns an error when the engine cannot make the promise or the cancel function.
    pub fn start<F, R>(ctx: &Ctx<'js>, run: impl FnOnce(Ctx<'js>, CancellationToken) -> F) -> rquickjs::Result<Self>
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
pub const GENERAL: &str = "kvik:internal/native";

/// The general native groups.
pub const GENERAL_GROUPS: [NativeGroup; 9] = [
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
///
/// # Errors
///
/// Returns an error when no native module has the name `module`.
pub fn names(ctx: &Ctx<'_>, module: &str) -> rquickjs::Result<Vec<String>> {
    exports_object(ctx, module)?.keys::<String>().collect()
}

/// The app data of a runtime: one value of each type, which the host and the natives share. The runtime holds it, and
/// the context holds the same store, so a native reads it with its context alone.
#[derive(Default)]
pub(crate) struct AppData(RefCell<HashMap<TypeId, Box<dyn Any>>>);

impl AppData {
    /// Store `value`. A later value of the same type replaces it.
    pub(crate) fn set<T: 'static>(&self, value: T) {
        self.0.borrow_mut().insert(TypeId::of::<T>(), Box::new(value));
    }

    /// Drop each value. A value can read the store while it drops, so the store is empty first.
    pub(crate) fn clear(&self) {
        let values = std::mem::take(&mut *self.0.borrow_mut());
        drop(values);
    }

    /// A copy of the value of type `T`, or `None` when the store has none.
    pub(crate) fn get<T: Clone + 'static>(&self) -> Option<T> {
        self.0
            .borrow()
            .get(&TypeId::of::<T>())
            .and_then(|value| value.downcast_ref::<T>())
            .cloned()
    }
}

/// The app data in the userdata of the context.
pub(crate) struct ContextAppData(pub(crate) Rc<AppData>);

#[expect(
    unsafe_code,
    reason = "context user data needs a lifetime, and the app data has none"
)]
// SAFETY: the app data holds only `'static` values, so it holds no value with the lifetime of the context.
unsafe impl rquickjs::JsLifetime<'_> for ContextAppData {
    type Changed<'to> = ContextAppData;
}

/// Store `value` in the app data of the context. A later value of the same type replaces it.
///
/// # Errors
///
/// Returns an error when the context has no app data.
pub fn store_state<T: 'static>(ctx: &Ctx<'_>, value: T) -> rquickjs::Result<()> {
    match ctx.userdata::<ContextAppData>() {
        Some(data) => {
            data.0.set(value);
            Ok(())
        }
        None => Err(throw(ctx, ErrorClass::Error, "the context has no app data")),
    }
}

/// A copy of the value of type `T` in the app data of the context, or `None` when it has none.
pub fn find_state<T: Clone + 'static>(ctx: &Ctx<'_>) -> Option<T> {
    ctx.userdata::<ContextAppData>().and_then(|data| data.0.get())
}

/// A copy of the stored value of type `T`. A native reads it at each call and keeps no copy, as a Deno op reads its
/// `OpState`: the engine drops the store before the context, and a copy in a function lives until the context drops.
///
/// # Errors
///
/// Returns an error when the app data holds no value of type `T`.
pub fn state<T: Clone + 'static>(ctx: &Ctx<'_>) -> rquickjs::Result<T> {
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
