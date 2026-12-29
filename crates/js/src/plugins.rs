//! The plugins of a runtime. Each plugin loads in the order of the list. A plugin without a loaded provider for each
//! service that it uses does not run.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::rc::Rc;

use rquickjs::{Ctx, Function, IntoJs, Module, Object, Promise};

use crate::error::{Error, caught};
use crate::tools::{Json, Registry};
use crate::{Handle, Runtime};

/// The name of the internal module that loads a plugin.
const LOADER: &str = "yuke:internal/plugins";

/// The name of the internal module that opens the sessions of the plugins and runs their hooks.
pub(crate) const HOOKS: &str = "yuke:internal/hooks";

/// Where a part of a plugin runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    /// With the sessions: tools, hooks, jobs, and the requests of the clients.
    Server,
    /// With the terminal interface: views, keys, and commands.
    Tui,
}

impl Part {
    /// The name of the part in a manifest and in the loader.
    const fn name(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Tui => "tui",
        }
    }
}

/// One part of a plugin of the list. The consumer checks the names and the order before the load, and the manifest of a
/// folder. A plugin with two parts is in the list twice, with its server part first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plugin {
    /// The name of the plugin. It is the source of its notices.
    pub name: String,
    /// The part of the plugin.
    pub part: Part,
    /// Where the code of the plugin comes from.
    pub origin: PluginCode,
    /// The data folder of the plugin. It must exist.
    pub data_dir: PathBuf,
    /// The options of the plugin. They are empty when the user gives none. The loader checks them against the
    /// `optionsSchema` export of the plugin.
    pub options: serde_json::Map<String, serde_json::Value>,
    /// The services that the part gets from the same part of earlier plugins.
    pub uses: Vec<String>,
    /// The services that the part publishes.
    pub provides: Vec<String>,
}

/// Where the code of a plugin comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginCode {
    /// A folder of the profile.
    Folder {
        /// The folder of the plugin.
        root: PathBuf,
        /// The entry module of the part, or `None` for a plugin without code.
        entry: Option<PathBuf>,
    },
    /// A module of the consumer, for example a `yuke:` name. The plugin has no folder.
    Bundled {
        /// The name of the entry module.
        module: String,
    },
    /// Exports that the runtime holds already: a test host gave them with the name of the plugin. The plugin has no
    /// folder.
    Given,
}

/// A plugin that did not load. Its text names the plugin and the reason.
#[derive(Debug)]
pub struct PluginFailure {
    /// The name of the plugin.
    pub(crate) name: String,
    /// Only the terminal part failed, and the server part of the plugin runs.
    pub(crate) terminal_only: bool,
    /// Why the plugin did not load.
    pub(crate) reason: PluginError,
}

/// Why a plugin did not load.
#[derive(Debug)]
pub(crate) enum PluginError {
    /// The import of the entry or its `apply` failed.
    Load(Error),
    /// The plugin uses `service`, and its provider `provider` did not load. The plugin did not run.
    Provider {
        /// The service that the plugin uses.
        service: String,
        /// The plugin that provides the service.
        provider: String,
    },
    /// The plugin uses `service`, and no plugin before it provides it. The plugin did not run.
    Missing {
        /// The service that the plugin uses.
        service: String,
    },
}

impl PluginFailure {
    /// The name of the plugin that did not load.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl fmt::Display for PluginFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.terminal_only {
            write!(f, "The terminal part of plugin {} did not load: ", self.name)?;
        } else {
            write!(f, "Plugin {} did not load: ", self.name)?;
        }
        match &self.reason {
            PluginError::Load(error) => write!(f, "{error}"),
            PluginError::Provider { service, provider } => write!(
                f,
                "it uses '{service}', and plugin {provider} that provides it did not load"
            ),
            PluginError::Missing { service } => write!(f, "it uses '{service}', and no plugin before it provides it"),
        }
    }
}

impl std::error::Error for PluginFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.reason {
            // The text holds the text of the error, so the source is the source of the error.
            PluginError::Load(error) => std::error::Error::source(error),
            PluginError::Provider { .. } | PluginError::Missing { .. } => None,
        }
    }
}

impl Runtime {
    /// Close the loaded plugins, as [`Handle::close_plugins`] does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] when the engine task has ended or ends during the close.
    pub async fn close_plugins(&self) -> Result<(), Error> {
        self.handle().close_plugins().await
    }
}

impl Handle {
    /// Close the loaded plugins: abort the signal of each one, then await the cleanup of each `apply`, newest plugin
    /// first. Each cleanup has 5 seconds. A cleanup that fails or takes longer is a notice. Call it after each session closed, before
    /// [`Runtime::shutdown`]; a second call waits for the first.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] when the engine task has ended or ends during the close.
    pub async fn close_plugins(&self) -> Result<(), Error> {
        self.access
            .run_close(async move |ctx: Ctx<'_>, _registry: Rc<Registry>| {
                let close: Function<'_> = caught(&ctx, loader(&ctx).await?.get("closePlugins"))?;
                let promise: Promise<'_> = caught(&ctx, close.call(()))?;
                caught(&ctx, promise.into_future::<()>().await)
            })
            .await
    }

    /// Load the server parts of `plugins` in their order. Run each `apply`, and run each `session` in each open session
    /// and each later one. A turn and a request of a client wait until this load ends, so they miss no plugin.
    ///
    /// A failed plugin runs no `session`. A part runs only when each service that it uses has a provider that loaded
    /// before it in `plugins`. The services of a part that does not run fail with it.
    pub async fn load_server_parts(&self, plugins: &[Plugin]) -> ServerLoad {
        self.loading.send_replace(true);
        let load = self.load_parts(plugins, Part::Server, &ServerParts::default()).await;
        self.loading.send_replace(false);
        load
    }

    /// Load the terminal parts of `plugins` in their order, after [`Handle::load_server_parts`] gave `server`, also of
    /// another runtime. Nothing waits for this load, so an `apply` can send a request to its server part and wait for the
    /// answer.
    ///
    /// Return each plugin whose terminal part did not load. The terminal part of a plugin whose server part failed does
    /// not run, and the result does not name that plugin again.
    pub async fn load_tui_parts(&self, plugins: &[Plugin], server: &ServerParts) -> Vec<PluginFailure> {
        self.load_parts(plugins, Part::Tui, server).await.failures
    }

    /// Load each part `part` of `plugins`, without the plugins that failed in `server`. `plugins` holds the other parts
    /// too, because the loader checks the options of a plugin by its number of parts.
    async fn load_parts(&self, plugins: &[Plugin], part: Part, server: &ServerParts) -> ServerLoad {
        let mut provided: HashSet<&str> = HashSet::new();
        let mut failed: HashMap<&str, &str> = HashMap::new();
        let mut load = ServerLoad::default();
        for plugin in plugins.iter().filter(|plugin| plugin.part == part) {
            let services = || plugin.provides.iter().map(String::as_str);
            if server.failed.contains(&plugin.name) {
                failed.extend(services().map(|service| (service, plugin.name.as_str())));
                continue;
            }
            let lost = plugin
                .uses
                .iter()
                .find_map(|service| match failed.get(service.as_str()) {
                    Some(provider) => Some(PluginError::Provider {
                        service: service.clone(),
                        provider: (*provider).to_owned(),
                    }),
                    None if !provided.contains(service.as_str()) => Some(PluginError::Missing {
                        service: service.clone(),
                    }),
                    None => None,
                });
            let reason = match lost {
                Some(reason) => reason,
                None => match self
                    .load_plugin(plugin, must_take_options(plugins, plugin, server))
                    .await
                {
                    Ok(takes_options) => {
                        if !takes_options {
                            load.parts.without_options.insert(plugin.name.clone());
                        }
                        provided.extend(services());
                        continue;
                    }
                    Err(error) => PluginError::Load(error),
                },
            };
            failed.extend(services().map(|service| (service, plugin.name.as_str())));
            load.parts.failed.insert(plugin.name.clone());
            load.failures.push(PluginFailure {
                name: plugin.name.clone(),
                terminal_only: part == Part::Tui && has_other_part(plugins, plugin),
                reason,
            });
        }
        load
    }

    /// Load `plugin` on the engine task, and tell whether it exports an `optionsSchema`. With `must_take_options`, no other part
    /// takes the options, so a part without the schema fails when options come.
    pub(crate) async fn load_plugin(&self, plugin: &Plugin, must_take_options: bool) -> Result<bool, Error> {
        let plugin = plugin.clone();
        self.access
            .run(async move |ctx: Ctx<'_>, _registry| {
                let load: Function<'_> = caught(&ctx, loader(&ctx).await?.get("load"))?;
                let path = |path: &PathBuf| path.to_string_lossy().into_owned();
                let entry = match &plugin.origin {
                    PluginCode::Folder { entry, .. } => entry.as_ref().map(path),
                    PluginCode::Bundled { module } => Some(module.clone()),
                    PluginCode::Given => None,
                };
                let spec = PluginSpec {
                    name: plugin.name,
                    part: plugin.part.name(),
                    must_take_options,
                    data_dir: path(&plugin.data_dir),
                    options: Json(plugin.options),
                    given: matches!(plugin.origin, PluginCode::Given),
                    entry,
                    provides: plugin.provides,
                };
                let promise: Promise<'_> = caught(&ctx, load.call((spec,)))?;
                caught(&ctx, promise.into_future::<bool>().await)
            })
            .await
    }
}

/// Whether the plugin of `plugin` has another part in `plugins`.
fn has_other_part(plugins: &[Plugin], plugin: &Plugin) -> bool {
    plugins
        .iter()
        .any(|other| other.name == plugin.name && other.part != plugin.part)
}

/// Whether no other part of the plugin of `plugin` can take its options. A server part loads first, so it cannot know what
/// the terminal part takes. A terminal part knows what its server part did not take.
fn must_take_options(plugins: &[Plugin], plugin: &Plugin, server: &ServerParts) -> bool {
    !has_other_part(plugins, plugin) || server.without_options.contains(&plugin.name)
}

/// What the load of the server parts gives.
#[derive(Debug, Default)]
pub struct ServerLoad {
    /// Each plugin whose server part did not load.
    pub failures: Vec<PluginFailure>,
    /// What the load of the terminal parts needs of it.
    pub parts: ServerParts,
}

/// What the terminal parts need to know of their server parts.
#[derive(Debug, Clone, Default)]
pub struct ServerParts {
    /// The plugins whose server part did not load.
    failed: HashSet<String>,
    /// The plugins whose part exports no `optionsSchema`.
    without_options: HashSet<String>,
}

impl ServerParts {
    /// The server parts of a server in another process. It does not run the ones of the plugins `failed`, and the ones of
    /// the plugins `without_options` do not take their options.
    #[must_use]
    pub fn new(failed: HashSet<String>, without_options: HashSet<String>) -> ServerParts {
        ServerParts {
            failed,
            without_options,
        }
    }

    /// Whether the server part of `plugin` runs and does not take its options.
    #[must_use]
    pub fn ignores_options(&self, plugin: &str) -> bool {
        self.without_options.contains(plugin)
    }
}

/// One plugin as `load` of the loader gets it.
#[derive(IntoJs)]
#[qjs(rename_all = "camelCase")]
struct PluginSpec {
    name: String,
    /// `server` or `tui`.
    part: &'static str,
    must_take_options: bool,
    data_dir: String,
    options: Json<serde_json::Map<String, serde_json::Value>>,
    entry: Option<String>,
    /// The runtime holds the exports, given with the name of the plugin.
    given: bool,
    /// The services that the plugin may publish.
    provides: Vec<String>,
}

/// The internal module that loads the plugins.
pub(crate) async fn loader<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>, Error> {
    let promise = caught(ctx, Module::import(ctx, LOADER))?;
    caught(ctx, promise.into_future().await)
}

/// The internal module that opens the sessions of the plugins and runs their hooks.
pub(crate) async fn hooks<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>, Error> {
    let promise = caught(ctx, Module::import(ctx, HOOKS))?;
    caught(ctx, promise.into_future().await)
}
