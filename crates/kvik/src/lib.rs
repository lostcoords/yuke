//! kvik: a small JavaScript and TypeScript runtime for CLIs and TUIs, on QuickJS (rquickjs) and tokio.
//!
//! A [`Runtime`] runs its engine on a local tokio task. kvik gives what rquickjs lacks: the event loop (timers,
//! promise jobs, rejections), the module loader with the TypeScript strip cache, the web globals, the general natives
//! of `kvik:internal/native` (files, processes, HTTP, sockets, the terminal), the console and fault sinks, and the
//! terminal display. Everything else is the `Ctx` API of rquickjs: [`Runtime::with`] gives the context. A host adds
//! its own natives with [`Runtime::register_native_module`] and its state with [`Runtime::set_app_data`].
//!
//! The runtime checks the stack of the JavaScript, so a deep recursion throws and does not crash the thread. The
//! thread needs [`THREAD_STACK`]. It sets no heap limit and no default time limit.

mod baked;
pub mod bytes;
mod display;
pub mod error;
pub mod file;
pub mod json;
mod loader;
pub mod native;
pub mod programs;
mod runtime;
mod settled;
mod strip;
#[cfg(test)]
mod testing;
mod timers;

pub use display::{Display, DisplayInput, DisplayRequest, Interface, Notice};
pub use error::{Error, Level, ScriptError};
pub use loader::BakedModules;
pub use runtime::{Handle, NativeGroup, Options, Runtime, THREAD_STACK, Terminal};
pub use settled::wait_for_settled;
