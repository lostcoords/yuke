//! The built-in modules of kvik: the QuickJS bytecode that `build.rs` wrote from `modules/`.

use crate::loader::BakedModules;

// `MODULES`: the name and the bytecode of each built-in module.
include!(concat!(env!("OUT_DIR"), "/baked.rs"));

/// The built-in modules of kvik.
pub(crate) fn modules() -> BakedModules {
    #[expect(unsafe_code, reason = "the engine reads the bytecode without checks")]
    // SAFETY: build.rs wrote the bytecode with `kvik_build::bake` and the rquickjs version of this build, for a target of
    // the byte order of the build host, which `bake` checks.
    unsafe {
        BakedModules::new(MODULES)
    }
}
