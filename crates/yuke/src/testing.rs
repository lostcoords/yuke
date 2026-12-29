//! Test transports and folders that only the yuke tests use. The shared fixtures live in `yuke-testing`.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use yuke_ai::scripted::ScriptedExchange;
use yuke_ai::transport::{Body, BoxBody, BoxFuture, Fault, Head, Outgoing, Transport};
use yuke_store::FileStore;

use async_trait::async_trait;
use yuke_engine::Timer;

use crate::app::{Machine, Variable};
use crate::paths::Paths;

/// Answers each request with a 401: the provider rejects the credential.
pub(crate) struct Rejecting;

impl Transport for Rejecting {
    fn open<'a>(&'a self, _: &'a Outgoing<'_>, _: Option<Instant>) -> BoxFuture<'a, Result<(Head, BoxBody), Fault>> {
        let body: BoxBody = Box::pin(OneChunk(Some(Bytes::from_static(b"{}"))));
        Box::pin(std::future::ready(Ok((Head::new(401), body))))
    }
}

/// A body of one chunk.
struct OneChunk(Option<Bytes>);

impl Body for OneChunk {
    fn poll_chunk(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Bytes, Fault>>> {
        std::task::Poll::Ready(self.0.take().map(Ok))
    }
}

/// The folders of one test: the profile, the work folder of its sessions, and an empty home folder.
pub(crate) struct Place {
    pub(crate) paths: Paths,
    pub(crate) work: PathBuf,
    pub(crate) home: PathBuf,
}

impl Place {
    /// New empty folders for the test `name` of the suite `suite`.
    pub(crate) fn new(suite: &str, name: &str) -> Place {
        let root = yuke_testing::folder(suite, name);
        std::fs::create_dir_all(root.join("work")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        Place {
            paths: Paths {
                config: root.join("config"),
                data: root.join("data"),
                cache: root.join("cache"),
            },
            work: root.join("work"),
            home: root.join("home"),
        }
    }

    /// The machine of a run in the place. `variable` reads the environment variables.
    pub(crate) fn machine(&self, variable: Box<Variable>, transport: Box<dyn Transport>) -> Machine {
        Machine {
            paths: self.paths.clone(),
            home: Some(self.home.clone()),
            variable,
            transport: transport.into(),
            exchange: Arc::new(ScriptedExchange::default()),
            http: Arc::new(yuke_http::Client::new(yuke_http::http::HeaderValue::from_static(
                "yuke-test",
            ))),
            interrupt: yuke_js::Interrupt::default(),
            internal_imports: false,
            test: None,
        }
    }

    /// Write the plugin `name` in the profile folder: its manifest, and `source` as its server part.
    pub(crate) fn plugin(&self, name: &str, source: &str) {
        self.plugin_part(name, "server", source);
    }

    /// Write the plugin `name` with the terminal part `source` to the config folder.
    pub(crate) fn tui_plugin(&self, name: &str, source: &str) {
        self.plugin_part(name, "tui", source);
    }

    fn plugin_part(&self, name: &str, part: &str, source: &str) {
        self.plugin_parts(name, &[(part, source)]);
    }

    /// Write the plugin `name` with the parts `parts`, each with its name and its source, to the config folder.
    pub(crate) fn plugin_parts(&self, name: &str, parts: &[(&str, &str)]) {
        let folder = self.paths.config.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let entries: serde_json::Map<String, serde_json::Value> = parts
            .iter()
            .map(|(part, _)| ((*part).to_owned(), format!("{part}.ts").into()))
            .collect();
        let manifest = serde_json::json!({ "name": name, "extensions": { "sh.yuke": entries } });
        std::fs::write(folder.join("plugin.json"), manifest.to_string()).unwrap();
        for (part, source) in parts {
            std::fs::write(folder.join(format!("{part}.ts")), source).unwrap();
        }
    }

    /// Write two plugins to the config folder. The cleanup of `older` writes the file `cleaned` of the work folder. The
    /// load of `stuck` writes the file `loading` there, and it never ends.
    pub(crate) fn hanging_plugins(&self) {
        let work = self.work.display();
        self.plugin(
            "older",
            &format!(
                "import {{ writeTextFile }} from 'yuke:fs';
                 export function apply() {{ return () => writeTextFile('{work}/cleaned', ''); }}"
            ),
        );
        self.plugin(
            "stuck",
            &format!(
                "import {{ writeTextFile }} from 'yuke:fs';
                 export async function apply() {{
                   await writeTextFile('{work}/loading', '');
                   await new Promise(() => {{}});
                 }}"
            ),
        );
    }

    /// Write `config.json` with the plugins `names`.
    pub(crate) fn use_plugins(&self, names: &[&str]) {
        let config = serde_json::json!({ "plugins": names });
        std::fs::write(self.paths.config.join("config.json"), config.to_string()).unwrap();
    }

    /// Wait until the file `name` of the work folder exists. A test fails when it takes ten seconds.
    pub(crate) async fn until_written(&self, name: &str) {
        let path = self.work.join(name);
        let start = Instant::now();
        while !path.exists() {
            assert!(start.elapsed() < Duration::from_secs(10), "no {}", path.display());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// The store of the place, opened again.
    pub(crate) async fn store(&self) -> FileStore {
        FileStore::open(&self.paths.data).await.unwrap()
    }
}

/// The MiniMax key that every test environment holds.
pub(crate) fn with_key(name: &str) -> Option<OsString> {
    (name == "MINIMAX_API_KEY").then(|| OsString::from("test-key"))
}

/// Counts its waits, and returns at once.
#[derive(Default)]
pub(crate) struct CountedWaits(AtomicUsize);

impl CountedWaits {
    /// The number of waits so far.
    pub(crate) fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

#[async_trait(?Send)]
impl Timer for CountedWaits {
    async fn sleep(&self, _: Duration) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
