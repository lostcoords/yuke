//! The interface as a client of the server of another process: `yuke --connect`. The sessions, the tools, and the server
//! parts of the plugins run there. The terminal parts run here, from the same profile.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use tokio::sync::{Notify, watch};
use yuke_engine::CancellationToken;
use yuke_js::{Display, DisplayInput, Part, PluginCode, ServerParts, Startup};
use yuke_protocol::{ListPluginsResult, NoticeLevel, NoticeParams, PluginLoad};

use super::Host;
use super::terminal::{Settings, Terminal};
use crate::app::{FailedPlugins, Loaded, Machine, Observer, failed_plugins, failures_notice, host_notice};
use crate::paths::Paths;
use crate::plugins;
use crate::rpc::remote::{Connection, Remote};

/// Gives the notices of the server to the display, and asks for a load of the terminal parts after each reload.
struct Follower {
    display: Arc<Display>,
    reloads: Notify,
}

impl Observer for Follower {
    fn notice(&self, notice: NoticeParams) {
        self.display.send(DisplayInput::Notice(notice));
    }

    fn profile_reloaded(&self) {
        self.reloads.notify_one();
    }
}

impl Follower {
    fn tell(&self, level: NoticeLevel, text: String) {
        self.notice(host_notice(None, level, text));
    }

    /// Read the plugins of the profile, and what the server runs of them. The server tells each reload what failed in it,
    /// so only the `first` load tells the failures of the server.
    async fn load(&self, paths: &Paths, remote: &Remote, first: bool) -> Result<Loaded, String> {
        let (plugins, failed) = profile_plugins(paths)?;
        let matched = Matched::of(plugins, failed, remote.list_plugins().await?);
        if !matched.waiting.is_empty() {
            let text = format!(
                "The server does not run {} yet · /reload loads it",
                matched.waiting.join(", ")
            );
            self.tell(NoticeLevel::Warn, text);
        }
        let mut failed = if first { matched.failed_there } else { Vec::new() };
        failed.extend(matched.failed_here);
        if let Some(notice) = failures_notice(&failed) {
            self.notice(notice);
        }
        Ok(matched.loaded)
    }
}

/// The plugins of the profile of `paths`, and the name and the failure of each plugin that cannot load. It makes the data
/// folder of each plugin.
fn profile_plugins(paths: &Paths) -> Result<(Vec<yuke_js::Plugin>, FailedPlugins), String> {
    let (_, list) = plugins::of_profile(paths)?;
    plugins::create_data_folders(&list.load)?;
    Ok((list.load, failed_plugins(&list.outcomes)))
}

/// The plugins of the profile of a terminal against the ones that its server runs.
struct Matched {
    loaded: Loaded,
    /// The plugins that the server has and does not run yet.
    waiting: Vec<String>,
    /// The failures of the server.
    failed_there: FailedPlugins,
    /// The failures that only the terminal has.
    failed_here: FailedPlugins,
}

impl Matched {
    /// Match `plugins` and the failures `failed` of the profile with what the server lists. A terminal part does not run
    /// without its server part.
    fn of(plugins: Vec<yuke_js::Plugin>, mut failed: FailedPlugins, listed: ListPluginsResult) -> Matched {
        let failures = listed.failures.into_iter();
        let failed_there: FailedPlugins = failures.map(|failure| (failure.name, failure.error)).collect();
        let (mut runs, mut without_options, mut pending) = (HashSet::new(), HashSet::new(), HashSet::new());
        for plugin in listed.plugins {
            // A plugin without a name has a failure and no part here.
            let Some(name) = plugin.name else { continue };
            match plugin.load {
                PluginLoad::Loaded { ignores_options } => {
                    if ignores_options {
                        without_options.insert(name.clone());
                    }
                    runs.insert(name);
                }
                PluginLoad::Pending => drop(pending.insert(name)),
                // The failures have it.
                PluginLoad::Failed { .. } => {}
            }
        }
        failed.retain(|(name, _)| !names(&failed_there, name));
        let (mut missing, mut waiting) = (HashSet::new(), Vec::new());
        for plugin in &plugins {
            let name = &plugin.name;
            if plugin.part != Part::Server || !matches!(plugin.origin, PluginCode::Folder { .. }) || runs.contains(name)
            {
                continue;
            }
            missing.insert(name.clone());
            if pending.contains(name) {
                waiting.push(name.clone());
            } else if !names(&failed_there, name) {
                let text = format!("Plugin {name} did not load: the profile of the server does not have it");
                failed.push((name.clone(), text));
            }
        }
        Matched {
            loaded: Loaded {
                plugins,
                parts: ServerParts::new(missing, without_options),
            },
            waiting,
            failed_there,
            failed_here: failed,
        }
    }
}

/// Whether `failed` has the plugin `name`.
fn names(failed: &FailedPlugins, name: &str) -> bool {
    failed.iter().any(|(failed, _)| failed == name)
}

/// Run the interface on the display of `host` with the server of `connection`, until a quit, `shutdown`, or the end of the
/// connection. Returns the quit text, if any. The sessions go on in the server.
pub(super) async fn serve(
    host: &mut Host,
    machine: Machine,
    connection: Connection,
    startup: Startup,
    shutdown: &CancellationToken,
) -> Result<Option<String>, String> {
    let follower = Rc::new(Follower {
        display: Arc::clone(&host.display),
        reloads: Notify::new(),
    });
    let (client, remote) = connection.start(Rc::clone(&follower) as Rc<dyn Observer>);
    let loaded = watch::Sender::new(None);
    let settings = Settings::new(&machine, &host.display, startup, client, loaded.subscribe());
    let terminal = Terminal::start(settings).await?;
    let load = async {
        // The first load must work, because the interface has no chat without it.
        match follower.load(&machine.paths, &remote, true).await {
            Ok(first) => _ = loaded.send_replace(Some(first)),
            Err(text) => return text,
        }
        loop {
            follower.reloads.notified().await;
            match follower.load(&machine.paths, &remote, false).await {
                Ok(next) => _ = loaded.send_replace(Some(next)),
                Err(text) => follower.tell(NoticeLevel::Error, format!("The terminal parts did not reload: {text}")),
            }
        }
    };
    let ended = tokio::select! {
        ended = host.serve(shutdown) => ended,
        text = remote.ended() => Err(text),
        text = load => Err(text),
    };
    let unsaved = terminal.stop().await;
    remote.finish().await;
    ended.map_err(|error| with_unsaved(error, unsaved))
}

/// The text of `error` with the text of the user that ends with the interface, so the user can copy it.
fn with_unsaved(error: String, unsaved: Option<String>) -> String {
    match unsaved {
        Some(text) => format!("{error}\nThe interface had this unsaved text:\n{text}"),
        None => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Place;

    /// The names of `failed`.
    fn names_of(failed: &FailedPlugins) -> Vec<&str> {
        failed.iter().map(|(name, _)| name.as_str()).collect()
    }

    /// What a terminal with the profile of `here` finds on a server that loaded the profile of `there`.
    async fn matched(here: &Place, there: &Place) -> Matched {
        let (display, _output) = super::super::tests::display();
        let server = super::super::tests::started(there, &display).await;
        let listed = server.app.shared().list_plugins().unwrap();
        let (plugins, failed) = profile_plugins(&here.paths).unwrap();
        let matched = Matched::of(plugins, failed, listed);
        server.stop().await;
        matched
    }

    #[tokio::test(flavor = "local")]
    async fn each_failure_of_a_shared_profile_comes_once_and_from_the_server() {
        let place = Place::new("tui", "remote_shared_profile");
        place.plugin("throws", "export function apply() { throw new Error('no'); }");
        std::fs::create_dir(place.paths.config.join("bad")).unwrap();
        std::fs::write(place.paths.config.join("bad/plugin.json"), "{").unwrap();
        std::fs::write(
            place.paths.config.join("config.json"),
            r#"{ "plugins": ["./bad", "throws", { "git": "https://example.invalid/clock.git" }],
                 "bundled": { "compaction": { "x": 1 } } }"#,
        )
        .unwrap();

        let matched = matched(&place, &place).await;

        assert_eq!(
            (names_of(&matched.failed_there), names_of(&matched.failed_here)),
            (vec!["compaction", "bad", "throws", "clock"], Vec::new())
        );
    }

    #[tokio::test(flavor = "local")]
    async fn a_plugin_that_changed_after_the_load_of_the_server_has_no_old_failure() {
        let place = Place::new("tui", "remote_changed_profile");
        place.plugin("added", "export function apply() {}");
        let config = place.paths.config.join("config.json");
        std::fs::write(&config, r#"{ "plugins": ["./gone"] }"#).unwrap();
        let (display, _output) = super::super::tests::display();
        let server = super::super::tests::started(&place, &display).await;

        std::fs::write(&config, r#"{ "plugins": ["added"] }"#).unwrap();
        let (plugins, failed) = profile_plugins(&place.paths).unwrap();
        let matched = Matched::of(plugins, failed, server.app.shared().list_plugins().unwrap());
        server.stop().await;

        assert_eq!(matched.waiting, ["added"]);
        assert_eq!((matched.failed_there, matched.failed_here), (Vec::new(), Vec::new()));
    }

    #[test]
    fn a_terminal_reads_its_plugins_with_a_bad_providers_file_because_it_uses_no_provider() {
        let place = Place::new("tui", "remote_bad_providers");
        place.plugin("both", "export function apply() {}");
        place.use_plugins(&["both"]);
        std::fs::write(place.paths.config.join("providers.json"), "{").unwrap();

        let read = profile_plugins(&place.paths);

        let (plugins, failed) = read.unwrap();
        assert!(plugins.iter().any(|plugin| plugin.name == "both"));
        assert_eq!(failed, []);
    }

    #[tokio::test(flavor = "local")]
    async fn a_terminal_with_another_profile_names_its_own_failures_and_the_plugins_that_the_server_lacks() {
        let (here, there) = (Place::new("tui", "remote_here"), Place::new("tui", "remote_there"));
        for place in [&here, &there] {
            place.plugin("both", "export function apply() {}");
        }
        here.plugin("only", "export function apply() {}");
        std::fs::write(
            here.paths.config.join("config.json"),
            r#"{ "plugins": ["both", "only", "./gone"] }"#,
        )
        .unwrap();
        std::fs::write(there.paths.config.join("config.json"), r#"{ "plugins": ["both"] }"#).unwrap();

        let matched = matched(&here, &there).await;

        assert_eq!(
            (names_of(&matched.failed_there), names_of(&matched.failed_here)),
            (Vec::new(), vec!["gone", "only"])
        );
    }
}
