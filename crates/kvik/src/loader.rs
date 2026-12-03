//! The module names and the module loader. A built-in module has a name with a prefix, such as `kvik:fs`, and the
//! table of [`Modules`] holds each one. A user module has the absolute path of its file, so a stack trace names the
//! file.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{Ctx, Module};
use url::Url;

use crate::error::{ErrorClass, throw};
use crate::native;
use crate::strip::{Cache, StripError};

/// The bytecode of the built-in modules of a host, which `kvik_build::bake` wrote.
#[derive(Debug, Clone, Copy, Default)]
pub struct BakedModules(&'static [(&'static str, &'static [u8])]);

impl BakedModules {
    /// The modules of `table`: the name and the bytecode of each one.
    ///
    /// # Safety
    ///
    /// Each bytecode of `table` comes from `kvik_build::bake` of a build with the same rquickjs version, for a target of
    /// the same byte order. The engine reads bytecode without checks.
    #[expect(
        unsafe_code,
        reason = "the caller vouches for bytecode that the engine reads without checks"
    )]
    pub const unsafe fn new(table: &'static [(&'static str, &'static [u8])]) -> Self {
        Self(table)
    }
}

/// Where the code of a built-in module comes from.
#[derive(Debug, Clone, Copy)]
enum Source {
    /// Bytecode of [`BakedModules`].
    Bytecode(&'static [u8]),
    /// A native module.
    Native,
}

/// The modules of kvik whose feature this build leaves out. The build bakes them, and the runtime does not serve them,
/// so an import fails with the name of the module.
const LEFT_OUT: &[&str] = &[
    #[cfg(not(feature = "fetch"))]
    "kvik:internal/fetch",
    #[cfg(not(feature = "fetch"))]
    "kvik:internal/headers",
    #[cfg(not(feature = "fetch"))]
    "kvik:internal/web-fetch",
    #[cfg(not(feature = "fs"))]
    "kvik:fs",
    #[cfg(not(feature = "net"))]
    "kvik:net",
    #[cfg(not(feature = "net"))]
    "kvik:internal/net",
    #[cfg(not(feature = "process"))]
    "kvik:process",
];

/// The built-in modules by name, and their prefixes. Only a built-in module imports a module of
/// `<prefix>:internal/`.
#[derive(Debug)]
pub(crate) struct Modules {
    table: HashMap<&'static str, Source>,
    prefixes: HashSet<&'static str>,
}

impl Modules {
    /// The modules of kvik in `baked` for the features of this build, and the general native module.
    pub(crate) fn new(baked: BakedModules) -> Self {
        let mut modules = Self {
            table: HashMap::new(),
            prefixes: HashSet::new(),
        };
        for (name, bytes) in baked.0 {
            if !LEFT_OUT.contains(name) {
                modules.insert(name, Source::Bytecode(bytes));
            }
        }
        modules.insert_native(native::GENERAL);
        modules
    }

    /// Add the native module `name`.
    pub(crate) fn insert_native(&mut self, name: &'static str) {
        self.insert(name, Source::Native);
    }

    /// Add each module of `baked`.
    pub(crate) fn insert_baked(&mut self, baked: BakedModules) {
        for (name, bytes) in baked.0 {
            self.insert(name, Source::Bytecode(bytes));
        }
    }

    /// Add the module `name`.
    ///
    /// # Panics
    ///
    /// Panics when a module of the name exists already: two tables of the host give it, a fault of the host.
    fn insert(&mut self, name: &'static str, source: Source) {
        if let Some((prefix, _)) = name.split_once(':') {
            self.prefixes.insert(prefix);
        }
        assert!(
            self.table.insert(name, source).is_none(),
            "two tables give the built-in module {name}"
        );
    }

    /// The prefix of `name` when it is the prefix of the built-in modules.
    fn prefix<'n>(&self, name: &'n str) -> Option<&'n str> {
        name.split_once(':')
            .map(|(prefix, _)| prefix)
            .filter(|prefix| self.prefixes.contains(prefix))
    }
}

/// Declare the module of `bytes`, a bytecode of [`BakedModules`].
#[expect(unsafe_code, reason = "the engine reads bytecode without checks")]
fn load_bytecode<'js>(ctx: &Ctx<'js>, bytes: &'static [u8]) -> rquickjs::Result<Module<'js, Declared>> {
    // SAFETY: `BakedModules::new` requires bytecode from `kvik_build::bake` of the same rquickjs version for a target
    // of the same byte order, so the bytecode is valid for this engine.
    unsafe { Module::load(ctx.clone(), bytes) }
}

/// The resolver of every module name. A built-in name and an absolute path stay as they are. A `./` or `../` name
/// starts in the folder of the importer. One resolver holds every rule, because the engine tries a second resolver
/// only after a failure that is not a throw.
#[derive(Debug)]
pub(crate) struct NameResolver {
    pub(crate) modules: Rc<RefCell<Modules>>,
    /// Every module can import the `<prefix>:internal/` modules, as in the tests of a host.
    pub(crate) internal_imports: bool,
}

impl Resolver for NameResolver {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let modules = self.modules.borrow();
        if let Some(prefix) = modules.prefix(name) {
            // An empty base is an import of the host itself, such as a loader of the host.
            let internal = name[prefix.len() + 1..].starts_with("internal/");
            if internal && modules.prefix(base).is_none() && !base.is_empty() && !self.internal_imports {
                return Err(throw(
                    ctx,
                    ErrorClass::TypeError,
                    &format!(
                        "'{base}' cannot import '{name}': only a built-in module imports a {prefix}:internal module"
                    ),
                ));
            }
            // The loader refuses a built-in name that no built-in module has.
            return Ok(name.to_owned());
        }

        let path = if Path::new(name).is_absolute() {
            PathBuf::from(name)
        } else if name.starts_with("./") || name.starts_with("../") {
            match Path::new(base).parent() {
                Some(folder) if Path::new(base).is_absolute() => folder.join(name),
                _ => {
                    return Err(throw(
                        ctx,
                        ErrorClass::TypeError,
                        &format!("'{base}' cannot import '{name}' by a relative path"),
                    ));
                }
            }
        } else {
            return Err(throw(
                ctx,
                ErrorClass::TypeError,
                &format!(
                    "cannot resolve '{name}': a module name is a built-in name or starts with './', '../', or '/'"
                ),
            ));
        };

        // The input is `&str`, and `normal` only moves its components, so the path is UTF-8.
        Ok(normal(&path).to_string_lossy().into_owned())
    }
}

/// The path without `.` and `..` parts, so two names of one file give one module. Symbolic links stay.
fn normal(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normal.pop();
            }
            other => normal.push(other),
        }
    }
    normal
}

/// Load a native module, the bytecode of a built-in module, a `.ts` file through the strip cache, or a `.js` file as
/// it is. A bytecode module gets its built-in name as `import.meta.url`. A file module gets its `file:` URL, its
/// `filename`, and its `dirname`.
#[derive(Debug)]
pub(crate) struct ModuleLoader {
    modules: Rc<RefCell<Modules>>,
    cache: Cache,
}

impl ModuleLoader {
    pub(crate) fn new(modules: Rc<RefCell<Modules>>, cache: Cache) -> Self {
        Self { modules, cache }
    }
}

impl Loader for ModuleLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        // The copy ends the borrow before the engine runs.
        let source = self.modules.borrow().table.get(name).copied();
        match source {
            Some(Source::Native) => return Module::declare_def::<native::Native, _>(ctx.clone(), name),
            Some(Source::Bytecode(bytes)) => {
                let module = load_bytecode(ctx, bytes)?;
                module.meta()?.set("url", name)?;
                return Ok(module);
            }
            None => {}
        }
        if self.modules.borrow().prefix(name).is_some() {
            return Err(throw(
                ctx,
                ErrorClass::TypeError,
                &format!("no built-in module has the name '{name}'"),
            ));
        }

        let path = Path::new(name);
        let source = std::fs::read_to_string(path)
            .map_err(|error| throw(ctx, ErrorClass::Error, &format!("cannot read {name}: {error}")))?;

        let code = match path.extension().and_then(|extension| extension.to_str()) {
            Some("ts") => match self.cache.javascript(path, &source) {
                Ok(code) => code,
                Err(error @ StripError::Syntax(_)) => {
                    return Err(throw(ctx, ErrorClass::SyntaxError, &error.to_string()));
                }
                Err(error @ StripError::Cache(..)) => return Err(throw(ctx, ErrorClass::Error, &error.to_string())),
            },
            Some("js") => source,
            _ => {
                return Err(throw(
                    ctx,
                    ErrorClass::TypeError,
                    &format!("cannot load {name}: a module is a .ts or .js file"),
                ));
            }
        };

        let module = Module::declare(ctx.clone(), name, code)?;
        let url = Url::from_file_path(path)
            .map_err(|()| throw(ctx, ErrorClass::TypeError, &format!("{name} has no file URL")))?;
        let meta = module.meta()?;
        meta.set("url", url.as_str())?;
        meta.set("filename", name)?;
        meta.set("dirname", path.parent().and_then(Path::to_str))?;
        Ok(module)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use rquickjs::loader::Loader;
    use rquickjs::{Context, Module, Runtime, WriteOptions};

    use super::{BakedModules, ModuleLoader, Modules};
    use crate::strip::Cache;

    #[test]
    #[should_panic(expected = "two tables give the built-in module kvik:internal/web")]
    fn a_second_table_with_a_name_of_kvik_panics() {
        static TABLE: [(&str, &[u8]); 1] = [("kvik:internal/web", &[])];
        // SAFETY: the test reads no bytecode: the insert panics first.
        #[expect(unsafe_code, reason = "the test needs a table")]
        let table = unsafe { BakedModules::new(&TABLE) };
        let mut modules = Modules::new(crate::baked::modules());

        modules.insert_baked(table);
    }

    #[test]
    fn a_built_in_module_has_its_name_as_its_url_and_no_folder() {
        let folder = crate::testing::folder("a_built_in_module_has_its_name_as_its_url_and_no_folder");
        let runtime = Runtime::new().unwrap();
        let context = Context::full(&runtime).unwrap();
        let bytes = context.with(|ctx| {
            let module = Module::declare(ctx, "test:module", "export const answer = 42;").unwrap();
            module.write(WriteOptions::default()).unwrap()
        });
        let table = Box::leak(Box::new([("test:module", &*Box::leak(bytes.into_boxed_slice()))]));
        // SAFETY: the engine of this test wrote the bytecode.
        #[expect(unsafe_code, reason = "the test gives the bytecode that it wrote")]
        let baked = unsafe { BakedModules::new(table) };

        let (url, dirname) = context.with(|ctx| {
            let module = ModuleLoader::new(Rc::new(RefCell::new(Modules::new(baked))), Cache::new(folder))
                .load(&ctx, "test:module", None)
                .unwrap();
            let meta = module.meta().unwrap();
            (
                meta.get::<_, String>("url").unwrap(),
                meta.contains_key("dirname").unwrap(),
            )
        });

        assert_eq!((url.as_str(), dirname), ("test:module", false));
    }
}
