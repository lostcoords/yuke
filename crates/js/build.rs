//! Compile the built-in TypeScript modules of `modules/` to QuickJS bytecode with the names `yuke:…`. The crate embeds
//! the bytes through `OUT_DIR/baked.rs`.

use std::error::Error;
use std::path::{Path, PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=types");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let modules = manifest.join("modules");
    check_declarations(&modules, &manifest.join("types"))?;
    kvik_build::bake(&modules, "yuke", &PathBuf::from(std::env::var("OUT_DIR")?))
}

/// Check that each module of `modules/runtime/` has a declaration in `types/`, and each declaration of a public module
/// there has its code. Authors type-check against the declaration, so a module without one, or a declaration without
/// code, would let the type check and the runtime disagree.
fn check_declarations(modules: &Path, types: &Path) -> Result<(), Box<dyn Error>> {
    let names = |folder: &Path, suffix: &str| -> Result<Vec<String>, Box<dyn Error>> {
        let mut names = Vec::new();
        if folder.is_dir() {
            for entry in std::fs::read_dir(folder)? {
                let name = entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| "a file name is not UTF-8")?;
                if let Some(stem) = name.strip_suffix(suffix) {
                    names.push(stem.to_owned());
                }
            }
        }
        names.sort();
        Ok(names)
    };
    let runtime = names(&modules.join("runtime"), ".ts")?;
    // `globals.d.ts` declares the globals, and `native.d.ts` the internal native module.
    let declared: Vec<String> = names(types, ".d.ts")?
        .into_iter()
        .filter(|name| name != "globals" && name != "native")
        .collect();
    if runtime == declared {
        Ok(())
    } else {
        Err(format!("modules/runtime has {runtime:?}, and types declares {declared:?}: each needs the other").into())
    }
}
