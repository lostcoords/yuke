//! The interface as a client of the server of another process: `yuke --connect`. The sessions, the tools, and the server
//! parts of the plugins run there. The terminal parts run here, from the same profile.

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use tokio::sync::{Notify, watch};
use yuke_engine::CancellationToken;
use yuke_js::{Display, DisplayInput, Interface, Part, PluginCode, ServerParts, Startup};
use yuke_protocol::{NoticeLevel, NoticeParams, PluginLoad, PluginOrigin};

use super::Host;
use super::terminal::{Settings, Terminal};
use crate::app::{Loaded, Machine, Observer, SOURCE, failures_notice, profile_plugins};
use crate::paths::Paths;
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
        self.notice(NoticeParams {
            session_id: None,
            level,
            source: SOURCE.to_owned(),
            text,
        });
    }

    /// Read the plugins of the profile, and what the server runs of them. A terminal part does not run without its server
    /// part.
    async fn load(&self, paths: &Paths, remote: &Remote) -> Result<Loaded, String> {
        let plugins = profile_plugins(paths)?;
        let listed = remote.list_plugins().await?;
        let (mut runs, mut failed) = (HashSet::new(), Vec::new());
        for plugin in listed.plugins {
            let name = plugin.name.unwrap_or(match plugin.source {
                PluginOrigin::Folder(folder) => folder,
                PluginOrigin::Git(git) => git.git,
            });
            match plugin.load {
                PluginLoad::Loaded => drop(runs.insert(name)),
                PluginLoad::Failed { error } => failed.push((name, error)),
                PluginLoad::Pending => {}
            }
        }
        if let Some(notice) = failures_notice(&failed) {
            self.notice(notice);
        }
        let missing: HashSet<String> = plugins
            .iter()
            .filter(|plugin| plugin.part == Part::Server && matches!(plugin.origin, PluginCode::Folder { .. }))
            .filter(|plugin| !runs.contains(&plugin.name))
            .map(|plugin| plugin.name.clone())
            .collect();
        let mut pending: Vec<&str> = missing.iter().map(String::as_str).collect();
        pending.retain(|name| failed.iter().all(|(failed, _)| failed != name));
        if !pending.is_empty() {
            pending.sort_unstable();
            self.tell(
                NoticeLevel::Warn,
                format!("The server does not run {} yet · /reload loads it", pending.join(", ")),
            );
        }
        Ok(Loaded {
            plugins,
            parts: ServerParts::without(missing),
        })
    }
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
    let cache: PathBuf = machine.paths.cache.join("js");
    let terminal = Terminal::start(Settings {
        interface: Interface {
            display: Arc::clone(&host.display),
            startup,
        },
        client,
        loaded: loaded.subscribe(),
        cache,
        http: machine.http,
        internal_imports: machine.internal_imports,
    })
    .await?;
    let load = async {
        // The first load must work, because the interface has no chat without it.
        match follower.load(&machine.paths, &remote).await {
            Ok(first) => _ = loaded.send_replace(Some(first)),
            Err(text) => return text,
        }
        loop {
            follower.reloads.notified().await;
            match follower.load(&machine.paths, &remote).await {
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
    terminal.stop().await;
    remote.finish().await;
    ended
}
