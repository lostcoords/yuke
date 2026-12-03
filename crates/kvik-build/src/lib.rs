//! The build side of kvik: the removal of TypeScript types, and the bake of the built-in modules of a program to
//! QuickJS bytecode. The runtime strips a user file with the same [`strip`], so a built-in module and a user file
//! lose their types the same way.

mod typescript;

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{CatchResultExt, Context, Ctx, Module, Runtime, WriteOptions};

pub use typescript::strip;

/// The sources that decide the output of [`strip`]: the oxc versions of `Cargo.toml` and the stripper. A cache key
/// holds them, so a change of either one makes new cache entries.
pub const STRIP_SOURCES: [&str; 2] = [include_str!("../Cargo.toml"), include_str!("typescript.rs")];

/// Compile each `.ts` file below `modules` to QuickJS bytecode, and write the table `static MODULES: &[(&str, &[u8])]`
/// to `output/baked.rs`, for an `include!`. The name of a module is `prefix:` and its path below `modules` without
/// `.ts`. A module below `modules/runtime/` is the code of a public module, so its name drops `runtime/`:
/// `modules/runtime/fs.ts` is `prefix:fs`. Call it from a build script: it prints the `rerun-if-changed` line of
/// `modules`.
///
/// # Errors
///
/// Returns an error when a file is not valid erasable TypeScript, when two files give one module name, when a module
/// does not compile, or when the target has another byte order than the build host.
pub fn bake(modules: &Path, prefix: &str, output: &Path) -> Result<(), Box<dyn Error>> {
    #[expect(clippy::print_stdout, reason = "a build script talks to cargo on stdout")]
    {
        println!("cargo::rerun-if-changed={}", modules.display());
    }

    // The bytecode holds numbers in the byte order of the build host, and the engine reads it without a check.
    let host = if cfg!(target_endian = "little") {
        "little"
    } else {
        "big"
    };
    if std::env::var("CARGO_CFG_TARGET_ENDIAN")? != host {
        return Err("the built-in modules need a target with the byte order of the build host".into());
    }

    let mut sources = Vec::new();
    collect(modules, modules, prefix, &mut sources)?;
    sources.sort();

    let runtime = Runtime::new()?;
    runtime.set_loader(KeepName, EmptyModule);
    let mut table = String::from("static MODULES: &[(&str, &[u8])] = &[\n");
    for (name, path) in sources {
        let source = std::fs::read_to_string(&path)?;
        let javascript = strip(&path, &source)?;
        let bytes = compile(&runtime, &name, &javascript)?;
        let file = output.join(format!("{}.qjsbc", name.replace([':', '/'], "_")));
        std::fs::write(&file, bytes)?;
        let file = file.to_str().ok_or("the output folder is not UTF-8")?;
        writeln!(table, "    ({name:?}, include_bytes!({file:?})),")?;
    }
    table.push_str("];\n");
    std::fs::write(output.join("baked.rs"), table)?;
    Ok(())
}

/// Add each `.ts` file below `folder` to `sources`, with its module name.
fn collect(
    root: &Path,
    folder: &Path,
    prefix: &str,
    sources: &mut Vec<(String, PathBuf)>,
) -> Result<(), Box<dyn Error>> {
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(root, &path, prefix, sources)?;
        } else if path.extension().is_some_and(|extension| extension == "ts") {
            let relative = path.strip_prefix(root)?.with_extension("");
            let relative = relative
                .to_str()
                .ok_or("a module path is not UTF-8")?
                .replace('\\', "/");
            let name = format!("{prefix}:{}", relative.strip_prefix("runtime/").unwrap_or(&relative));
            if sources.iter().any(|(known, _)| *known == name) {
                return Err(format!("two files give the module {name}").into());
            }
            sources.push((name, path));
        }
    }
    Ok(())
}

/// The bytecode of the module `name`. Each module gets its own context, so the empty modules of the imports of one
/// module do not stand in for another module.
fn compile(runtime: &Runtime, name: &str, javascript: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    let context = Context::full(runtime)?;
    context.with(|ctx| {
        let module = Module::declare(ctx.clone(), name, javascript)
            .catch(&ctx)
            .map_err(|error| format!("{name}: {error}"))?;
        // The source text goes, and the lines stay: a stack names them, and `import()` needs them.
        let options = WriteOptions {
            strip_source: true,
            ..WriteOptions::default()
        };
        Ok(module.write(options)?)
    })
}

/// Keep each name: the bytecode stores the name of an import as the source wrote it.
struct KeepName;

impl Resolver for KeepName {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        _base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        Ok(name.to_owned())
    }
}

/// An empty module for each import, because the engine loads the imports of a module that it declares.
struct EmptyModule;

impl Loader for EmptyModule {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        Module::declare(ctx.clone(), name, "")
    }
}

/// Check that each module of `modules/runtime/` has a declaration `declare module "<prefix>:<name>"` in `types/`, and
/// each such declaration has its code. Authors type-check against the declaration, so a module without one, or a
/// declaration without code, would let the type check and the runtime disagree. A name with a `/`, such as
/// `<prefix>:internal/native`, is not public, and a declaration of another prefix is an augmentation.
///
/// # Errors
///
/// Returns an error when the two lists differ, or when a file cannot be read.
pub fn check_declarations(modules: &Path, types: &Path, prefix: &str) -> Result<(), Box<dyn Error>> {
    #[expect(clippy::print_stdout, reason = "a build script talks to cargo on stdout")]
    {
        println!("cargo::rerun-if-changed={}", types.display());
    }
    let mut runtime = BTreeSet::new();
    for path in files_with_suffix(&modules.join("runtime"), ".ts")? {
        if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
            runtime.insert(stem.to_owned());
        }
    }
    let opening = format!("declare module \"{prefix}:");
    let mut declared = BTreeSet::new();
    for path in files_with_suffix(types, ".d.ts")? {
        for line in std::fs::read_to_string(&path)?.lines() {
            if let Some(rest) = line.strip_prefix(&opening)
                && let Some((name, _)) = rest.split_once('"')
                && !name.contains('/')
            {
                declared.insert(name.to_owned());
            }
        }
    }
    if runtime == declared {
        Ok(())
    } else {
        Err(format!("modules/runtime has {runtime:?}, and types declares {declared:?}: each needs the other").into())
    }
}

/// The files of `folder` whose names end with `suffix`, or none when the folder is missing.
fn files_with_suffix(folder: &Path, suffix: &str) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut files = Vec::new();
    if folder.is_dir() {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(suffix))
            {
                files.push(path);
            }
        }
    }
    Ok(files)
}
