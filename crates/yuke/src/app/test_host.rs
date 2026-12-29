//! The host of `createHost` in `yuke:test`: an app per test with a scripted model, an in-memory store, and no retry
//! waits. The cargo tests of yuke and `yuke test` run each test in one [`TestPlace`].

use std::cell::Cell;
use std::cell::{OnceCell, RefCell};
use std::ffi::OsString;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::MutexGuard;
use tokio::sync::mpsc;
use yuke_agent::MemoryStore;
use yuke_ai::scripted::{Call, ScriptedAnswer, ScriptedTransport, Sent};
use yuke_ai::{Blob, Protocol};
use yuke_engine::NoWait;
use yuke_js::{
    Part, Plugin, PluginCode, Report, Runtime, ScriptError, ScriptSession, TERMINAL_COPY, TestError, TestHost,
    TestRuntime,
};
use yuke_protocol::{ExtensionEventParams, NoticeParams, ServerNotification, SessionId};

use super::sessions::SessionService;
use super::{App, Machine, Observer, Profile, RunMode, Shared};
use crate::paths::Paths;
use crate::plugins::{Manifest, bundled_plugin, check_conflicts, create_data_folders, load_order, valid_name};
use crate::rpc::Client;
use crate::rpc::local::{LocalTasks, local};

/// What the app of a test needs beyond production. It holds the TypeScript cache of the run and the internal imports
/// of the tests of yuke. It also holds the test host of the runtime and the sender of the raw reports to the runner.
pub(crate) struct TestSetup {
    pub(super) cache: PathBuf,
    /// The folder of the outputs and the logs of the commands, in the place of the test. The end of a test can skip
    /// the shutdown, and the removal of the place of the test then removes the folder.
    pub(super) processes: PathBuf,
    pub(super) host: Rc<AppTestHost>,
    pub(super) reports: mpsc::UnboundedSender<Report>,
    /// The client of the terminal parts under test. They run in the engine of the test.
    pub(super) client: Rc<dyn yuke_js::Sessions>,
}

/// The host of one test: its scripted model, what it recorded, and the app that it reaches after the start.
pub(crate) struct AppTestHost {
    transport: ScriptedTransport,
    /// The app after its start. The runtime gets the host before the app exists, so the host holds weak references.
    app: OnceCell<(Weak<Shared>, Weak<SessionService>)>,
    /// A test creates one host.
    created: Cell<bool>,
    /// The test closed its host, so the close checked the model script.
    closed: Cell<bool>,
    recorded: RefCell<Recorded>,
    /// The runner of the test: a failed check of the model script reaches it as a fault, so a test that catches the
    /// failure still fails.
    reports: mpsc::UnboundedSender<Report>,
}

#[derive(Default)]
struct Recorded {
    notices: Vec<NoticeParams>,
    events: Vec<ExtensionEventParams>,
}

impl Observer for AppTestHost {
    fn notify(&self, notification: ServerNotification) {
        let mut recorded = self.recorded.borrow_mut();
        match notification {
            ServerNotification::Notice(notice) => recorded.notices.push(notice),
            ServerNotification::ExtensionEvent(event) => recorded.events.push(event),
            _ => {}
        }
    }
}

/// The request of `createHost`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRequest {
    plugins: Vec<PluginRequest>,
    /// The test has a terminal, so the terminal parts run.
    terminal: bool,
    replies: Vec<ReplyRequest>,
}

/// One plugin under test: its code, its options, and the data folder that the test gave it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginRequest {
    #[serde(flatten)]
    code: CodeRequest,
    #[serde(default)]
    options: Map<String, Value>,
    data_dir: Option<PathBuf>,
}

/// The code of a plugin under test: a folder with its manifest, a bundled plugin, or exports that the test gave.
#[derive(Deserialize)]
#[serde(untagged)]
enum CodeRequest {
    Bundled {
        bundled: String,
    },
    Folder {
        folder: PathBuf,
    },
    Given {
        name: String,
        server: Option<GivenPart>,
        tui: Option<GivenPart>,
    },
}

/// The services of a part that the test gave as exports.
#[derive(Default, Deserialize)]
struct GivenPart {
    #[serde(default)]
    uses: Vec<String>,
    #[serde(default)]
    provides: Vec<String>,
}

/// One scripted answer of the model.
#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum ReplyRequest {
    Text {
        text: String,
        #[serde(default)]
        input_tokens: u64,
    },
    ToolCalls {
        text: String,
        calls: Vec<CallRequest>,
        #[serde(default)]
        input_tokens: u64,
    },
    Cut {
        calls: Vec<CallRequest>,
    },
    Overloaded,
    Overflow,
    Failed {
        text: String,
    },
    Stall {
        text: String,
    },
}

/// One tool call of a scripted answer.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CallRequest {
    name: String,
    args: Value,
}

impl AppTestHost {
    fn new(reports: mpsc::UnboundedSender<Report>) -> Self {
        AppTestHost {
            transport: ScriptedTransport::default(),
            app: OnceCell::new(),
            created: Cell::new(false),
            closed: Cell::new(false),
            recorded: RefCell::default(),
            reports,
        }
    }

    /// Check the model script. A failure also reaches the runner as a fault of the test.
    fn check_script(&self) -> Result<(), TestError> {
        self.transport.check().map_err(|text| {
            let fault = ScriptError {
                name: Some("Error".to_owned()),
                message: format!("the fake model: {text}"),
                stack: None,
            };
            // The runner of the test has left.
            _ = self.reports.send(Report::Fault(fault));
            format!("the fake model: {text}").into()
        })
    }

    fn app(&self) -> Result<(Rc<Shared>, Rc<SessionService>), TestError> {
        let (shared, sessions) = self.app.get().ok_or("the app of the test has not started")?;
        Ok((
            shared.upgrade().ok_or("the app of the test has stopped")?,
            sessions.upgrade().ok_or("the app of the test has stopped")?,
        ))
    }

    /// Push the replies of `replies` to the scripted model, in order.
    fn script(&self, replies: Vec<ReplyRequest>) {
        let mut next_call = 0;
        let mut calls = |requested: Vec<CallRequest>| -> Vec<Call> {
            requested
                .into_iter()
                .map(|call| {
                    next_call += 1;
                    Call {
                        id: format!("call_{next_call}"),
                        name: call.name,
                        arguments: call.args.to_string(),
                    }
                })
                .collect()
        };
        for reply in replies {
            self.transport.push_answer(match reply {
                ReplyRequest::Text { text, input_tokens } => ScriptedAnswer::Text { text, input_tokens },
                ReplyRequest::ToolCalls {
                    text,
                    calls: requested,
                    input_tokens,
                } => ScriptedAnswer::Calls {
                    text,
                    calls: calls(requested),
                    input_tokens,
                    cut: false,
                },
                ReplyRequest::Cut { calls: requested } => ScriptedAnswer::Calls {
                    text: String::new(),
                    calls: calls(requested),
                    input_tokens: 0,
                    cut: true,
                },
                ReplyRequest::Overloaded => ScriptedAnswer::Overloaded,
                ReplyRequest::Overflow => ScriptedAnswer::Overflow,
                ReplyRequest::Failed { text } => ScriptedAnswer::Failed { text },
                ReplyRequest::Stall { text } => ScriptedAnswer::Stall { text },
            });
        }
    }
}

/// The text of `content`, a text or a list of parts: the text parts and the content of the tool results, one per line.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            // A part with no text and no content, such as a call, adds no line.
            .filter_map(|part| match part.get("text") {
                Some(Value::String(text)) => Some(text.clone()),
                _ => part.get("content").map(text_of),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The view of one model request for `yuke:test`. It holds the system prompt, the text of each message, the tool
/// names, and the body. The messages keep the order and the roles of the protocol of the request.
fn request_view(sent: &Sent) -> Value {
    let body: Value = serde_json::from_str(&sent.body).unwrap_or(Value::Null);
    let list = |key: &str| body.get(key).and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let message = |role: Option<&Value>, content: Option<&Value>| json!({ "role": role.cloned().unwrap_or(Value::Null), "text": content.map_or_default(text_of) });
    let names = |pointer: &str| -> Vec<Value> {
        list("tools")
            .iter()
            .filter_map(|tool| tool.pointer(pointer).cloned())
            .collect()
    };
    let (system, messages, tools): (String, Vec<Value>, Vec<Value>) = match sent.protocol() {
        Some(Protocol::OpenaiChat) => {
            let (system, rest): (Vec<&Value>, Vec<&Value>) = list("messages")
                .iter()
                .partition(|message| message.get("role").and_then(Value::as_str) == Some("system"));
            let system: Vec<String> = system
                .iter()
                .filter_map(|message| message.get("content"))
                .map(text_of)
                .collect();
            let rest = rest.iter().map(|item| message(item.get("role"), item.get("content")));
            (system.join("\n"), rest.collect(), names("/function/name"))
        }
        Some(Protocol::OpenaiResponses) => {
            // A tool result is an item without a role, and a call item has no text.
            let tool = json!("tool");
            let items = list("input")
                .iter()
                .filter_map(|item| match item.get("type").and_then(Value::as_str) {
                    Some("message") => Some(message(item.get("role"), item.get("content"))),
                    Some("function_call_output") => Some(message(Some(&tool), item.get("output"))),
                    _ => None,
                });
            let system = body.get("instructions").map_or_default(text_of);
            (system, items.collect(), names("/name"))
        }
        // Another URL reads the fields of Anthropic Messages.
        _ => {
            let messages = list("messages")
                .iter()
                .map(|item| message(item.get("role"), item.get("content")));
            let system = body.get("system").map_or_default(text_of);
            (system, messages.collect(), names("/name"))
        }
    };
    json!({ "system": system, "messages": messages, "tools": tools, "body": body })
}

#[async_trait(?Send)]
impl TestHost for AppTestHost {
    async fn create(&self, request: Value) -> Result<(), TestError> {
        if self.created.replace(true) {
            return Err("a test creates one host".into());
        }
        let request: CreateRequest = serde_json::from_value(request)?;
        let (shared, sessions) = self.app()?;
        let data = &shared.machine.paths.data;
        let mut plugins = Vec::with_capacity(request.plugins.len());
        for PluginRequest {
            code,
            options,
            data_dir,
        } in request.plugins
        {
            let mut parts = match code {
                CodeRequest::Folder { folder } => {
                    let root = folder
                        .canonicalize()
                        .map_err(|error| format!("plugin folder {}: {error}", folder.display()))?;
                    let mut parts = Manifest::read(&root)
                        .and_then(|manifest| manifest.parts(&root, data, &options))
                        .map_err(|error| format!("plugin folder {}: {error}", root.display()))?;
                    for part in parts.iter_mut().filter(|part| part.part == Part::Tui) {
                        if let PluginCode::Folder { entry: Some(entry), .. } = &mut part.origin {
                            entry.as_mut_os_string().push(TERMINAL_COPY);
                        }
                    }
                    parts
                }
                CodeRequest::Bundled { bundled } => {
                    let plugin = bundled_plugin(&bundled, data, options)
                        .map_err(|error| format!("plugin {bundled}: {error}"))?;
                    vec![plugin]
                }
                CodeRequest::Given { name, server, tui } => {
                    // The name is a folder below the data folder, so it follows the rule of a manifest name.
                    valid_name(&name).map_err(|error| format!("plugin {name}: {error}"))?;
                    // A plugin without a part still has its name.
                    let server = if tui.is_none() {
                        Some(server.unwrap_or_default())
                    } else {
                        server
                    };
                    [(Part::Server, server), (Part::Tui, tui)]
                        .into_iter()
                        .filter_map(|(part, given)| {
                            let GivenPart { uses, provides } = given?;
                            Some(Plugin {
                                data_dir: data.join("plugins").join(&name),
                                name: name.clone(),
                                part,
                                origin: PluginCode::Given,
                                options: options.clone(),
                                uses,
                                provides,
                            })
                        })
                        .collect()
                }
            };
            for part in &mut parts {
                if let Some(data_dir) = &data_dir {
                    part.data_dir.clone_from(data_dir);
                }
                check_conflicts(&plugins, part).map_err(|error| format!("plugin {}: {error}", part.name))?;
            }
            plugins.extend(parts);
        }
        let plugins = load_order(plugins);
        create_data_folders(&plugins)?;
        // A session reads the skills of the folder plugins in load order, so the profile names their folders.
        shared.profile.borrow_mut().plugin_folders = Profile::plugin_folders(&plugins);
        let handle = sessions.plugins().ok_or("the app of the test has no runtime")?;
        // The exports of the parts under test live in the engine of the test, so both parts load there. The parts of a
        // folder still share no module.
        let mut server = handle.load_server_parts(&plugins).await;
        if request.terminal {
            let failures = handle.load_tui_parts(&plugins, &server.parts).await;
            server.failures.extend(failures);
        }
        let failures = server.failures;
        if !failures.is_empty() {
            let texts: Vec<String> = failures.iter().map(ToString::to_string).collect();
            return Err(texts.join("\n").into());
        }
        self.script(request.replies);
        Ok(())
    }

    fn record(&self) -> Value {
        let recorded = self.recorded.borrow();
        json!({
            "notices": recorded.notices,
            "events": recorded.events,
            "requests": self.transport.sent().iter().map(request_view).collect::<Vec<_>>(),
        })
    }

    async fn close(&self) -> Result<(), TestError> {
        let (_shared, sessions) = self.app()?;
        self.closed.set(true);
        sessions.close_all().await;
        if let Some(handle) = sessions.plugins() {
            handle.close_plugins().await?;
        }
        self.check_script()
    }

    fn script_session(&self, id: SessionId) -> Result<Rc<ScriptSession>, TestError> {
        let (_shared, sessions) = self.app()?;
        Ok(sessions.live(id)?.script_session())
    }

    fn read_media(&self, id: SessionId, blob: &Blob) -> Result<Vec<u8>, TestError> {
        let (shared, _sessions) = self.app()?;
        let bytes = shared.store.read_blob(id, &blob.digest)?;
        Ok(bytes.ok_or("the store has no bytes of the media")?)
    }
}

/// The app of one test, and the owner of its runtime for the runner.
pub(crate) struct TestPlace {
    app: Rc<App>,
    /// The server of the terminal parts.
    server: LocalTasks,
    host: Rc<AppTestHost>,
}

impl TestRuntime for TestPlace {
    fn runtime(&self) -> impl Deref<Target = Runtime> {
        let slot = self.app.server.try_lock().ok();
        let runtime = slot
            .and_then(|slot| MutexGuard::try_map(slot, |slot| slot.as_mut().map(|slot| &mut slot.engine.runtime)).ok());
        let Some(runtime) = runtime else {
            unreachable!("no load, no reload, and no shutdown runs beside a test")
        };
        runtime
    }

    async fn shutdown(self, timed_out: bool) -> Result<(), TestError> {
        // A test past its time limit can still loop, and the close of the sessions would wait for it.
        if timed_out {
            self.runtime().interrupt();
        }
        // A host that the test did not close checks its script here, so an unused reply still fails the test.
        let unchecked = self.host.created.get() && !self.host.closed.get();
        if unchecked && !timed_out {
            // The fault of the check reached the runner.
            _ = self.host.check_script();
        }
        self.app.shutdown().await;
        drop(self.server);
        Ok(())
    }
}

impl TestPlace {
    /// Start the app of a test in the empty folder `place`, with the TypeScript cache `cache` of the run. With
    /// `internal_imports`, the test can import the `yuke:internal/` modules, as the tests of yuke do.
    ///
    /// # Errors
    ///
    /// Returns why the app did not start.
    pub(crate) async fn start(
        place: &Path,
        cache: &Path,
        internal_imports: bool,
    ) -> Result<(TestPlace, mpsc::UnboundedReceiver<Report>), TestError> {
        // Fixed models keep scripted tests independent of catalog additions, changes, and removals.
        let config = place.join("config");
        std::fs::create_dir_all(&config)?;
        std::fs::write(config.join("providers.json"), include_str!("test_host/providers.json"))?;
        let (reports, report_receiver) = mpsc::unbounded_channel();
        let host = Rc::new(AppTestHost::new(reports.clone()));
        let (client, server) = local(Rc::clone(&host) as Rc<dyn Observer>);
        let client = Client::start(client);
        let http = Arc::new(yuke_http::Client::new(yuke_http::http::HeaderValue::from_static(
            "yuke-test",
        )));
        let machine = Machine {
            paths: Paths {
                config: place.join("config"),
                data: place.join("data"),
                cache: place.join("cache"),
            },
            home: None,
            // Each provider key exists, so a session can name any model of the catalog.
            variable: Box::new(|name| name.ends_with("_API_KEY").then(|| OsString::from("test-key"))),
            transport: Arc::new(host.transport.clone()),
            exchange: Arc::clone(&http) as _,
            http,
            interrupt: yuke_js::Interrupt::default(),
            internal_imports,
            test: Some(TestSetup {
                cache: cache.to_owned(),
                processes: place.join("processes"),
                host: Rc::clone(&host),
                reports,
                client,
            }),
        };
        // The plugins under test come from `createHost`, so the bundled plugins do not load.
        let (app, _bundled) = App::prepare(
            machine,
            RunMode::Server,
            server.observer(),
            Arc::new(MemoryStore::default()),
            Rc::new(NoWait),
        )
        .await?;
        if host
            .app
            .set((Rc::downgrade(&app.shared), Rc::downgrade(&app.sessions)))
            .is_err()
        {
            unreachable!("a new host has no app");
        }
        let server = server.start(&app);
        Ok((TestPlace { app, server, host }, report_receiver))
    }
}
