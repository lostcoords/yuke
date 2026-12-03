//! kvik: a small JavaScript and TypeScript runtime for CLIs and TUIs, on QuickJS (rquickjs) and tokio.
//!
//! A [`Runtime`] runs its engine on a local tokio task. kvik gives what rquickjs lacks: the event loop (timers,
//! promise jobs, rejections), the module loader with the TypeScript strip cache, the web globals, the general natives
//! of `kvik:internal/native` (files, processes, HTTP, sockets), and the console and fault sinks. Everything else is the
//! `Ctx` API of rquickjs: [`Runtime::with`] gives the context. A host adds its own natives with
//! [`Runtime::register_native_module`], its built-in modules with [`Runtime::register_modules`], and its state with
//! [`Runtime::set_app_data`]. The crate `kvik-tui` adds the terminal interface this way.
//!
//! The runtime checks the stack of the JavaScript, so a deep recursion throws and does not crash the thread. The
//! thread needs [`THREAD_STACK`]. It sets no heap limit and no default time limit.
//!
//! The Cargo features select the optional parts. A build without a part does not serve its modules, so an import of
//! one fails with its name.
//! - `fetch` (default): the globals `fetch`, `Headers`, `Request`, and `Response`.
//! - `fs`: the module `kvik:fs`.
//! - `net`: the module `kvik:net`, Unix sockets.
//! - `process`: the module `kvik:process` and `kvik::programs`.

// `MODULES` and `modules()`: the built-in modules that `build.rs` baked from `modules/`.
mod baked {
    include!(concat!(env!("OUT_DIR"), "/baked.rs"));
}

// The baked modules name `kvik::BakedModules`, as in each other crate.
extern crate self as kvik;
pub mod bytes;
pub mod error;
pub mod file;
pub mod json;
mod loader;
pub mod native;
#[cfg(feature = "process")]
pub mod programs;
mod runtime;
mod settled;
mod strip;
#[cfg(test)]
mod testing;
mod timers;

pub use error::{Error, Level, ScriptError};
pub use loader::BakedModules;
pub use runtime::{Handle, NativeGroup, Options, Runtime, THREAD_STACK};
pub use settled::wait_for_settled;
