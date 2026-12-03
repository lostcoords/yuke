//! Compile the built-in TypeScript modules of `modules/` to QuickJS bytecode with the names `yuke:…`. The crate embeds
//! the bytes through `OUT_DIR/baked.rs`.

use std::error::Error;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let modules = manifest.join("modules");
    kvik_build::check_declarations(&modules, &manifest.join("types"), "yuke")?;
    kvik_build::bake(&modules, "yuke", &PathBuf::from(std::env::var("OUT_DIR")?))
}
