//! The built-in modules: the QuickJS bytecode that `build.rs` wrote from `modules/`.

// `MODULES`: the name and the bytecode of each built-in module.
include!(concat!(env!("OUT_DIR"), "/baked.rs"));

/// The name and the bytecode of each built-in module of yuke.
#[cfg(test)]
pub(crate) fn table() -> &'static [(&'static str, &'static [u8])] {
    MODULES
}

/// The built-in modules of yuke, for [`kvik::Options::modules`].
pub fn modules() -> kvik::BakedModules {
    #[expect(unsafe_code, reason = "kvik reads the bytecode without checks")]
    // SAFETY: build.rs wrote the bytecode with `kvik_build::bake`, which uses the rquickjs version of kvik, for a target
    // of the byte order of the build host, which `bake` checks.
    unsafe {
        kvik::BakedModules::new(MODULES)
    }
}
