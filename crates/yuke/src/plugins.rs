//! The plugins of yuke and of the profile: the bundled plugins, then the `plugins` list of `config.json` and the Agent
//! Plugins `plugin.json` of each folder. The checks run before any plugin code. A plugin that fails a check does not
//! load, and the other plugins load. A bad `config.json` or `plugins.lock` stops the whole list.

mod git;
mod lock;
pub(crate) mod manager;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value};
use yuke_js::{Part, Plugin, PluginCode};
use yuke_protocol::{FailedPlugin, ManagedPlugin, PluginLoad, PluginOrigin, PluginSource, PluginState};

use self::lock::Lock;
use crate::config::{Config, ConfigPlugin, read_json};
use crate::paths::Paths;

/// The name of the manifest in each plugin folder.
const MANIFEST: &str = "plugin.json";

/// The extension of yuke in a manifest (Agent Plugins 1.1.0, section 8).
const EXTENSION: &str = "sh.yuke";

/// The fields of `plugin.json` that yuke reads. It ignores the other portable fields.
#[derive(Deserialize)]
struct Manifest {
    name: String,
    #[serde(default)]
    extensions: Map<String, Value>,
}

/// The fields of yuke in `extensions["sh.yuke"]`: the parts of the plugin. Another field, such as `activation`, is an
/// error.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct YukeFields {
    server: Option<PartFields>,
    tui: Option<PartFields>,
}

/// One part of a plugin: the path of its entry module alone, or an object with its services too.
#[derive(Deserialize)]
#[serde(try_from = "Value")]
struct PartFields {
    entry: String,
    uses: Vec<String>,
    provides: Vec<String>,
}

impl TryFrom<Value> for PartFields {
    type Error = serde_json::Error;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            entry: String,
            #[serde(default)]
            uses: Vec<String>,
            #[serde(default)]
            provides: Vec<String>,
        }
        let Fields { entry, uses, provides } = match value {
            Value::String(entry) => Fields {
                entry,
                uses: Vec::new(),
                provides: Vec::new(),
            },
            value => Fields::deserialize(value)?,
        };
        Ok(Self { entry, uses, provides })
    }
}

/// A plugin of the binary.
struct Bundled {
    name: &'static str,
    part: Part,
    /// The `yuke:` name of its entry module.
    module: &'static str,
    uses: &'static [&'static str],
    provides: &'static [&'static str],
}

impl Bundled {
    /// The plugin to load, with its data folder below `data` and the options `options`.
    fn plugin(&self, data: &Path, options: Map<String, Value>) -> Plugin {
        Plugin {
            name: self.name.to_owned(),
            part: self.part,
            origin: PluginCode::Bundled {
                module: self.module.to_owned(),
            },
            data_dir: data.join("plugins").join(self.name),
            options,
            uses: self.uses.iter().map(|&service| service.to_owned()).collect(),
            provides: self.provides.iter().map(|&service| service.to_owned()).collect(),
        }
    }
}

/// The bundled plugin `name` with the options `options`, for a test host.
///
/// # Errors
///
/// Returns a text that names the bundled plugins when none has the name `name`.
pub(crate) fn bundled_plugin(name: &str, data: &Path, options: Map<String, Value>) -> Result<Plugin, String> {
    let plugin = BUNDLED.iter().find(|plugin| plugin.name == name).ok_or_else(|| {
        let names: Vec<&str> = BUNDLED.iter().map(|plugin| plugin.name).collect();
        format!(
            "'{name}' is not a bundled plugin: the bundled plugins are {}",
            names.join(", ")
        )
    })?;
    Ok(plugin.plugin(data, options))
}

/// The plugins of the binary, in list order.
const BUNDLED: &[Bundled] = &[
    Bundled {
        name: "compaction",
        part: Part::Server,
        module: "yuke:internal/bundled/compaction",
        uses: &[],
        provides: &[],
    },
    // The saved theme comes before the plugins that draw, so their first frame has its look.
    Bundled {
        name: "themes",
        part: Part::Tui,
        module: "yuke:internal/bundled/themes",
        uses: &[],
        provides: &[],
    },
    Bundled {
        name: "chat",
        part: Part::Tui,
        module: "yuke:internal/bundled/chat",
        uses: &[],
        provides: &["chat"],
    },
    Bundled {
        name: "sessions",
        part: Part::Tui,
        module: "yuke:internal/bundled/sessions",
        uses: &["chat"],
        provides: &[],
    },
    Bundled {
        name: "files",
        part: Part::Tui,
        module: "yuke:internal/bundled/files",
        uses: &["chat"],
        provides: &[],
    },
    Bundled {
        name: "bar",
        part: Part::Tui,
        module: "yuke:internal/bundled/bar",
        uses: &[],
        provides: &[],
    },
    Bundled {
        name: "toasts",
        part: Part::Tui,
        module: "yuke:internal/bundled/toasts",
        uses: &[],
        provides: &[],
    },
    Bundled {
        name: "login",
        part: Part::Tui,
        module: "yuke:internal/bundled/login",
        uses: &[],
        provides: &[],
    },
    Bundled {
        name: "mcp",
        part: Part::Tui,
        module: "yuke:internal/bundled/mcp",
        uses: &["chat"],
        provides: &[],
    },
    Bundled {
        name: "plugins",
        part: Part::Tui,
        module: "yuke:internal/bundled/plugins",
        uses: &[],
        provides: &[],
    },
];

/// The plugins of a profile: the plugins to load, and the outcome of each plugin of `config.json`.
#[derive(Debug)]
pub(crate) struct PluginList {
    /// The plugins to load, in load order.
    pub(crate) load: Vec<Plugin>,
    /// One outcome for each plugin of `config.json`, in its order.
    pub(crate) outcomes: Vec<Outcome>,
}

/// A plugin of `config.json` at a load.
#[derive(Debug)]
pub(crate) struct Outcome {
    /// The plugin as `config.json` names it.
    pub(crate) source: PluginOrigin,
    /// The name of its manifest, when the manifest reads.
    pub(crate) name: Option<String>,
    /// The commit of a Git plugin in `plugins.lock`, when the lock has one.
    pub(crate) commit: Option<String>,
    /// Why the plugin does not load. `None` for a plugin that loads.
    pub(crate) failure: Option<Failure>,
    /// Its server part runs and does not take the options of `config.json`.
    pub(crate) ignores_options: bool,
}

/// Why a plugin of `config.json` does not load.
#[derive(Debug, PartialEq)]
pub(crate) enum Failure {
    /// A Git plugin without its commit in `plugins.lock` or on disk. A sync installs it.
    NotInstalled,
    /// The text of the problem, which names the plugin.
    Invalid(String),
}

impl Outcome {
    /// The name of the plugin, else the last part of its folder or of its URL.
    pub(crate) fn label(&self) -> &str {
        label(self.name.as_deref(), &self.source)
    }

    /// The text of the failure, which names the plugin. `None` for a plugin that loads.
    pub(crate) fn failure_text(&self) -> Option<String> {
        Some(match self.failure.as_ref()? {
            Failure::NotInstalled => not_installed(self.label()),
            Failure::Invalid(text) => text.clone(),
        })
    }
}

/// The name `name` of the plugin of `source`, else the last part of its folder or of its URL.
fn label<'a>(name: Option<&'a str>, source: &'a PluginOrigin) -> &'a str {
    name.unwrap_or_else(|| match source {
        PluginOrigin::Folder(folder) => last_part(folder),
        PluginOrigin::Git(source) => git_label(source),
    })
}

/// The failure text of the Git plugin `label` that is not installed.
fn not_installed(label: &str) -> String {
    format!("Plugin {label} did not load: it is not installed · /plugins or `yuke plugin sync` installs it")
}

/// The name and the failure of `plugin`, or `None` when it runs or the next load can run it.
pub(crate) fn failure_of(plugin: &ManagedPlugin) -> Option<FailedPlugin> {
    let name = label(plugin.name.as_deref(), &plugin.source);
    let error = match (&plugin.load, &plugin.state) {
        (PluginLoad::Failed { error }, _) => error.clone(),
        (PluginLoad::Pending, PluginState::NotInstalled) => not_installed(name),
        _ => return None,
    };
    Some(FailedPlugin {
        name: name.to_owned(),
        error,
    })
}

/// The label of the Git plugin `source` before its manifest reads: the last part of its folder, else of its URL.
pub(crate) fn git_label(source: &PluginSource) -> &str {
    last_part(source.folder.as_deref().unwrap_or(&source.git))
}

/// The last part of the folder or the URL `text`, without a `.git` end.
fn last_part(text: &str) -> &str {
    let last = text.trim_end_matches('/').rsplit(['/', ':']).next().unwrap_or_default();
    last.strip_suffix(".git").unwrap_or(last)
}

/// The settings of `config.json` in the config folder of `paths`, and the plugins that they name.
///
/// # Errors
///
/// Returns a text for the user for a bad `config.json` or `plugins.lock`.
pub(crate) fn of_profile(paths: &Paths) -> Result<(Config, PluginList), String> {
    let config = read_config(paths)?;
    let list = plugins(&paths.config, &config, &paths.data)?;
    Ok((config, list))
}

/// The settings of `config.json`. A missing file has no plugins.
fn read_config(paths: &Paths) -> Result<Config, String> {
    Ok(read_json(&paths.config.join("config.json"))?.unwrap_or_default())
}

/// The plugins of the profile. The bundled plugins come first, without the ones that `config.disable` names. Each one
/// gets its options from `config.bundled`. Then the plugins of `config.plugins` follow in their order. [`load_order`]
/// moves each provider before the plugins that use it. A relative folder starts in `config_folder`. A Git plugin loads
/// from [`git_folder`] at its commit in `plugins.lock`, with no network. A plugin that is not installed, that has a bad
/// folder or manifest, or that fails [`check_conflicts`] does not load. The data folder of each plugin is
/// `<data>/plugins/<name>`. [`create_data_folders`] makes these folders.
///
/// # Errors
///
/// Returns a text for a `disable` or `bundled` name that no bundled plugin has, or for a bad `plugins.lock`.
fn plugins(config_folder: &Path, config: &Config, data: &Path) -> Result<PluginList, String> {
    with_bundled(BUNDLED, config_folder, config, data)
}

/// [`plugins`] with the bundled plugins `bundled`.
fn with_bundled(bundled: &[Bundled], config_folder: &Path, config: &Config, data: &Path) -> Result<PluginList, String> {
    let known = |name: &str| bundled.iter().any(|plugin| plugin.name == name);
    if let Some(name) = config.disable.iter().find(|name| !known(name)) {
        return Err(format!(
            "config.json: disable names '{name}', which is not a bundled plugin"
        ));
    }
    if let Some(name) = config.bundled.keys().find(|name| !known(name)) {
        return Err(format!(
            "config.json: bundled names '{name}', which is not a bundled plugin"
        ));
    }
    let mut plugins: Vec<Plugin> = bundled
        .iter()
        .filter(|plugin| !config.disable.iter().any(|disabled| disabled == plugin.name))
        .map(|plugin| plugin.plugin(data, config.bundled.get(plugin.name).cloned().unwrap_or_default()))
        .collect();
    let lock = Lock::read(config_folder)?;
    let mut outcomes = Vec::with_capacity(config.plugins.len());
    for ConfigPlugin { source, options } in &config.plugins {
        let commit = match source {
            PluginOrigin::Git(git) => lock.commits.get(git).cloned(),
            PluginOrigin::Folder(_) => None,
        };
        let root = match source {
            PluginOrigin::Folder(folder) => Some(config_folder.join(folder)),
            PluginOrigin::Git(git) => (commit.as_ref())
                .map(|commit| git_folder(data, &git.git, commit))
                .filter(|installed| installed.is_dir())
                .map(|installed| installed.join(git.folder.as_deref().unwrap_or_default())),
        };
        let mut outcome = Outcome {
            source: source.clone(),
            name: None,
            commit,
            failure: Some(Failure::NotInstalled),
            ignores_options: false,
        };
        if let Some(root) = root {
            let checked = (root.canonicalize().map_err(|error| error.to_string()))
                .and_then(|root| {
                    let manifest = read_manifest(&root)?;
                    // A plugin with bad fields still has a name, so the list and a remove can find it.
                    outcome.name = Some(manifest.name.clone());
                    parts_of(&root, &manifest, data, options)
                })
                .and_then(|parts| {
                    // The parts of one plugin share its name, so each one meets only the plugins before it.
                    parts.iter().try_for_each(|part| check_conflicts(&plugins, part))?;
                    Ok(parts)
                });
            outcome.failure = match checked {
                Ok(parts) => {
                    plugins.extend(parts);
                    None
                }
                Err(error) => Some(Failure::Invalid(format!(
                    "Plugin {} did not load: {error}",
                    outcome.label()
                ))),
            };
        }
        outcomes.push(outcome);
    }
    Ok(PluginList {
        load: load_order(plugins),
        outcomes,
    })
}

/// The folder name of the repository `url` in `<data>/git` and `<cache>/git`. The name is the last part of the URL, and
/// the hash of the whole URL keeps two repositories of one name apart.
pub(crate) fn repository_key(url: &str) -> String {
    // The URL is not a safe folder name, so each other character becomes `-`.
    let name = last_part(url).replace(|c: char| !c.is_ascii_alphanumeric() && !"-_.".contains(c), "-");
    let hash = yuke_agent::blob_of(url.as_bytes()).digest.to_string();
    format!("{name}-{}", &hash[..16])
}

/// The install of the commit `commit` of the repository `url`: `<data>/git/<key>/<commit>`.
pub(crate) fn git_folder(data: &Path, url: &str, commit: &str) -> PathBuf {
    data.join("git").join(repository_key(url)).join(commit)
}

/// Make the data folder of each plugin of `plugins`.
///
/// # Errors
///
/// Returns a text that names the folder that yuke cannot make.
pub(crate) fn create_data_folders(plugins: &[Plugin]) -> Result<(), String> {
    for plugin in plugins {
        std::fs::create_dir_all(&plugin.data_dir).map_err(|error| format!("{}: {error}", plugin.data_dir.display()))?;
    }
    Ok(())
}

/// The services of yuke itself, as `HostService` of `yuke:plugins` names them.
const HOST_SERVICES: [&str; 2] = ["sessions", "catalog"];

/// Check `plugin` against `plugins`, the plugins before it. Its name and each service that it provides must be new, and
/// no plugin provides a service of yuke. The services of the server parts and of the terminal parts are separate.
///
/// # Errors
///
/// Returns the text of the first rule that `plugin` breaks.
pub(crate) fn check_conflicts(plugins: &[Plugin], plugin: &Plugin) -> Result<(), String> {
    match plugins.iter().find(|other| other.name == plugin.name) {
        Some(Plugin {
            origin: PluginCode::Bundled { .. },
            ..
        }) => {
            return Err(format!(
                "a bundled plugin has this name: add \"{}\" to \"disable\" in config.json to replace it",
                plugin.name
            ));
        }
        Some(_) => return Err("another plugin of the list has this name".to_owned()),
        None => {}
    }
    for service in &plugin.provides {
        if HOST_SERVICES.contains(&service.as_str()) {
            return Err(format!("'{service}' is a service of yuke, and no plugin provides it"));
        }
        if let Some(provider) = plugins
            .iter()
            .find(|other| other.part == plugin.part && other.provides.contains(service))
        {
            return Err(format!("plugin {} provides '{service}' already", provider.name));
        }
    }
    Ok(())
}

/// The load order of `plugins`: the server parts, then the terminal parts. In each, a provider comes before each plugin
/// that uses it, else the order of the list stays. The plugins whose services no plugin can give first go last, and the
/// runtime does not run them.
pub(crate) fn load_order(plugins: Vec<Plugin>) -> Vec<Plugin> {
    let (server, tui) = plugins.into_iter().partition(|plugin| plugin.part == Part::Server);
    let mut order = providers_first(server);
    order.extend(providers_first(tui));
    order
}

/// The parts `plugins` of one kind in their load order.
fn providers_first(plugins: Vec<Plugin>) -> Vec<Plugin> {
    // Each step takes the first plugin of the list whose services loaded. A plugin moves only for its providers.
    let mut waiting = plugins;
    let mut loaded: HashSet<String> = HashSet::new();
    let mut order = Vec::with_capacity(waiting.len());
    while let Some(index) = waiting
        .iter()
        .position(|plugin| plugin.uses.iter().all(|service| loaded.contains(service)))
    {
        let plugin = waiting.remove(index);
        loaded.extend(plugin.provides.iter().cloned());
        order.push(plugin);
    }
    order.extend(waiting);
    order
}

/// Read the manifest of `root` and check its name.
fn read_manifest(root: &Path) -> Result<Manifest, String> {
    let path = root.join(MANIFEST);
    let manifest: Manifest = read_json(&path)?.ok_or_else(|| format!("{}: the file does not exist", path.display()))?;
    valid_name(&manifest.name)?;
    Ok(manifest)
}

/// The parts of the plugin of the folder `root`, from its manifest, with the `options` of `config.json`.
pub(crate) fn manifest_parts(root: &Path, data: &Path, options: &Map<String, Value>) -> Result<Vec<Plugin>, String> {
    parts_of(root, &read_manifest(root)?, data, options)
}

/// The parts of the plugin of the folder `root` with the manifest `manifest` and the `options` of `config.json`. A
/// plugin without code, for example with skills only, is one server part without an entry.
fn parts_of(
    root: &Path,
    manifest: &Manifest,
    data: &Path,
    options: &Map<String, Value>,
) -> Result<Vec<Plugin>, String> {
    let path = root.join(MANIFEST);
    let fields: YukeFields = match manifest.extensions.get(EXTENSION) {
        Some(value) => YukeFields::deserialize(value)
            .map_err(|error| format!("{}: extensions.\"{EXTENSION}\": {error}", path.display()))?,
        None => YukeFields::default(),
    };
    let plugin = |part, entry: Option<String>, uses, provides| Plugin {
        name: manifest.name.clone(),
        part,
        origin: PluginCode::Folder {
            root: root.to_owned(),
            entry: entry.map(|entry| root.join(entry)),
        },
        data_dir: data.join("plugins").join(&manifest.name),
        options: options.clone(),
        uses,
        provides,
    };
    let mut parts: Vec<Plugin> = [(Part::Server, fields.server), (Part::Tui, fields.tui)]
        .into_iter()
        .filter_map(|(part, fields)| {
            let PartFields { entry, uses, provides } = fields?;
            Some(plugin(part, Some(entry), uses, provides))
        })
        .collect();
    if parts.is_empty() {
        parts.push(plugin(Part::Server, None, Vec::new(), Vec::new()));
    }
    Ok(parts)
}

/// Check that `name` is one folder name, because the data folder of the plugin is `<data>/plugins/<name>`.
pub(crate) fn valid_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        Err(format!(
            "name: '{name}' must be a folder name: not empty, not '.' or '..', and with no '/' or '\\'"
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
