//! The built-in modules: the QuickJS bytecode that `build.rs` wrote from `modules/`.

use rquickjs::module::Declared;
use rquickjs::{Ctx, Module};

// `MODULES`: the name and the bytecode of each built-in module.
include!(concat!(env!("OUT_DIR"), "/baked.rs"));

/// The name and the bytecode of each built-in module.
pub(crate) fn modules() -> &'static [(&'static str, &'static [u8])] {
    MODULES
}

/// Declare the module of `bytes`, one of the bytecodes of [`modules`].
#[expect(
    unsafe_code,
    reason = "the engine reads bytecode without checks, and build.rs of this build wrote these bytes"
)]
pub(crate) fn load<'js>(ctx: &Ctx<'js>, bytes: &'static [u8]) -> rquickjs::Result<Module<'js, Declared>> {
    // SAFETY: build.rs wrote `bytes` with `Module::write` of the same rquickjs version for a target of the same byte
    // order, so the bytecode is valid for this engine.
    unsafe { Module::load(ctx.clone(), bytes) }
}
