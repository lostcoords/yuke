//! The built-in modules, the tool bridge, and the tools `read`, `write`, `edit`.

use std::cell::RefCell;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rquickjs::Ctx;
use tokio::sync::mpsc;
use yuke_engine::{CancellationToken, Concurrency, MediaStore, Tool, ToolContent};
use yuke_protocol::{InteractionRequest, InteractionResponse, SessionId};

use super::{evaluate, folder, load_entry, module, next_fault, script_error, start, write};
use crate::tools::forward;
use crate::{RequestFailure, Runtime, ScriptSession, ScriptTool, SessionHost, baked};

/// A host error with an I/O cause.
#[derive(Debug)]
struct HostFailed(std::io::Error);

impl std::fmt::Display for HostFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the host failed")
    }
}

impl std::error::Error for HostFailed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// A session host that keeps the bytes of each stored attachment and each input.
#[derive(Debug)]
pub(super) struct TestHost {
    pub(super) session: SessionId,
    /// Whether the session closed. A test sets it.
    pub(super) closed: std::cell::Cell<bool>,
    /// The folder of the session. A test can change it while a call runs.
    pub(super) folder: RefCell<PathBuf>,
    pub(super) media: RefCell<Vec<Vec<u8>>>,
    /// Each start and end of a job, in order.
    pub(super) changed: RefCell<Vec<yuke_protocol::Job>>,
    /// Each answer of the jobs whether a background request moves one.
    pub(super) background: RefCell<Vec<bool>>,
    pub(super) job_ended: tokio::sync::Notify,
    pub(super) input_received: tokio::sync::Notify,
    /// Holds each input until a notify, when it is set.
    pub(super) end_gate: Option<Rc<tokio::sync::Notify>>,
    /// Each input that the plugins and the jobs gave the session, in order.
    pub(super) inputs: RefCell<Vec<yuke_protocol::Input>>,
    /// The settings of the session. A test can change them.
    pub(super) settings: RefCell<yuke_protocol::SessionSettings>,
    pub(super) failure: Option<Arc<dyn std::error::Error + Send + Sync>>,
}

impl TestHost {
    /// A host for a session in `folder`.
    pub(super) fn new(folder: &Path) -> Self {
        TestHost {
            session: SessionId::generate(),
            closed: std::cell::Cell::new(false),
            folder: RefCell::new(folder.to_owned()),
            media: RefCell::default(),
            changed: RefCell::default(),
            background: RefCell::default(),
            job_ended: tokio::sync::Notify::new(),
            input_received: tokio::sync::Notify::new(),
            end_gate: None,
            inputs: RefCell::default(),
            settings: RefCell::new(yuke_protocol::SessionSettings {
                model: yuke_protocol::ModelReference {
                    provider: "test".to_owned(),
                    model: "test-model".to_owned(),
                },
                settings: yuke_ai::RequestSettings::new(),
                folder: folder.to_owned(),
            }),
            failure: None,
        }
    }
}

#[async_trait(?Send)]
impl MediaStore for TestHost {
    async fn put_media(&self, bytes: Vec<u8>) -> Result<yuke_ai::Blob, Box<dyn std::error::Error + Send + Sync>> {
        if let Some(error) = &self.failure {
            return Err(Arc::clone(error).into());
        }
        let blob = yuke_ai::Blob {
            digest: yuke_ai::Digest([7; 32]),
            len: bytes.len(),
        };
        self.media.borrow_mut().push(bytes);
        Ok(blob)
    }
}

#[async_trait(?Send)]
impl SessionHost for TestHost {
    fn session_id(&self) -> SessionId {
        self.session
    }

    fn parent(&self) -> Option<SessionId> {
        None
    }

    fn folder(&self) -> PathBuf {
        self.folder.borrow_mut().clone()
    }

    fn is_closed(&self) -> bool {
        self.closed.get()
    }

    fn job_changed(&self, job: yuke_protocol::Job) {
        let ended = job.state != yuke_protocol::JobState::Running;
        self.changed.borrow_mut().push(job);
        if ended {
            self.job_ended.notify_one();
        }
    }

    fn background_changed(&self, available: bool) {
        self.background.borrow_mut().push(available);
    }

    async fn accept_input(&self, input: yuke_protocol::Input) {
        if let Some(gate) = &self.end_gate {
            gate.notified().await;
        }
        self.inputs.borrow_mut().push(input);
        self.input_received.notify_one();
    }

    // A question waits for its cancel, as with a client that never answers.
    async fn ask(&self, _source: &str, _request: InteractionRequest, cancel: CancellationToken) -> InteractionResponse {
        cancel.cancelled().await;
        InteractionResponse::Cancelled
    }

    async fn request(
        &self,
        _extension: &str,
        _request: String,
        _data: serde_json::Value,
    ) -> Result<serde_json::Value, RequestFailure> {
        Err(RequestFailure::NoClient)
    }

    fn set_client_state(&self, _open: u64, _extension: &str, _state: Option<serde_json::Value>) {}

    fn model(
        &self,
        reference: &yuke_protocol::ModelReference,
    ) -> Result<yuke_engine::ModelAccess, Box<dyn std::error::Error + Send + Sync>> {
        if let Some(error) = &self.failure {
            return Err(Arc::clone(error).into());
        }
        // The test catalog knows one other model.
        if (reference.provider.as_str(), reference.model.as_str()) != ("test", "other-model") {
            return Err(format!("no model {}/{}", reference.provider, reference.model).into());
        }
        Ok(yuke_testing::model_of(yuke_ai::Target {
            model: "other-model".into(),
            ..yuke_testing::target()
        }))
    }

    fn settings(&self) -> yuke_protocol::SessionSettings {
        self.settings.borrow().clone()
    }
}

/// A runtime with the tools of `modules` (module names), for a session in `folder`.
/// The fixture keeps one session open, with its tools, until the fixture drops.
pub(super) struct Tools {
    pub(super) session: ScriptSession,
    pub(super) list: Vec<(yuke_ai::ToolDefinition, ScriptTool)>,
}

impl Tools {
    /// Open the session of `host` on `runtime`, and wait for its tools.
    pub(super) async fn open(runtime: &Runtime, host: Rc<dyn SessionHost>) -> Tools {
        let session = runtime.handle().open_session(host).await.unwrap();
        let list = tokio::time::timeout(Duration::from_secs(5), session.tools())
            .await
            .unwrap()
            .unwrap();
        Tools { session, list }
    }

    /// The names of the tools, in their order.
    pub(super) fn names(&self) -> Vec<&str> {
        self.list
            .iter()
            .map(|(definition, _)| definition.name.as_str())
            .collect()
    }
}

impl std::ops::Index<&str> for Tools {
    type Output = ScriptTool;

    fn index(&self, name: &str) -> &ScriptTool {
        let found = self.list.iter().find(|(definition, _)| definition.name == name);
        &found.unwrap_or_else(|| panic!("no tool {name}")).1
    }
}

pub(super) async fn tools_of(folder: &Path, modules: &[&str]) -> (Runtime, Rc<TestHost>, Tools) {
    let (runtime, _faults) = start(folder).await;
    tools_in(runtime, Rc::new(TestHost::new(folder)), modules).await
}

pub(super) async fn tools_in(runtime: Runtime, host: Rc<TestHost>, modules: &[&str]) -> (Runtime, Rc<TestHost>, Tools) {
    for name in modules {
        let loaded = tokio::time::timeout(Duration::from_secs(5), async {
            if name.starts_with("yuke:") {
                runtime.import(name).await
            } else {
                load_entry(&runtime, Path::new(name)).await
            }
        });
        loaded.await.unwrap().unwrap();
    }
    let tools = Tools::open(&runtime, Rc::clone(&host) as Rc<dyn SessionHost>).await;
    (runtime, host, tools)
}

pub(super) async fn call(
    tool: &ScriptTool,
    arguments: &str,
) -> Result<ToolContent, Box<dyn std::error::Error + Send + Sync>> {
    let (output, texts) = mpsc::unbounded_channel();
    let answer = tool.answer(arguments, "call-1", CancellationToken::new(), output);
    let forwarded = forward(answer, texts, |_text| Ok::<_, Infallible>(()));
    let Ok(answer) = tokio::time::timeout(Duration::from_secs(5), forwarded).await.unwrap();
    answer
}

/// The text of a call that succeeds.
pub(super) async fn text_of(tool: &ScriptTool, arguments: &str) -> String {
    call(tool, arguments).await.unwrap().text
}

/// The error of a call that fails.
pub(super) async fn error_of(tool: &ScriptTool, arguments: &str) -> String {
    yuke_engine::chain_text(call(tool, arguments).await.unwrap_err().as_ref())
}

#[tokio::test(flavor = "local")]
async fn host_errors_keep_their_causes_in_tool_and_hook_results() {
    use yuke_engine::{Hooks, RoundStart};

    let folder = folder("host_errors_keep_their_causes_in_tool_and_hook_results");
    write(
        &folder,
        &[(
            "tools.ts",
            "export function session(s) {
        s.tools.add({ name: 'image', description: 'd', concurrency: 'serial',
            inputSchema: { type: 'object', properties: {} },
            execute() { return { text: 'image', media: [{ bytes: new Uint8Array([1]), mimeType: 'image/png' }] }; } });
        s.addHook('round.before', () => ({ model: { provider: 'test', model: 'other-model' } }));
    }",
        )],
    );
    let (runtime, _faults) = start(&folder).await;
    let host = Rc::new(TestHost {
        failure: Some(Arc::new(HostFailed(std::io::Error::other("the cause")))),
        ..TestHost::new(&folder)
    });
    let (_runtime, _host, tools) = tools_in(runtime, host, &[&module(&folder, "tools.ts")]).await;

    assert_eq!(error_of(&tools["image"], "{}").await, "the host failed: the cause");
    let model = yuke_testing::model();
    let settings = yuke_ai::RequestSettings::new();
    let error = tools
        .session
        .hooks(CancellationToken::new())
        .before_round(&RoundStart {
            context: &[],
            model: &model,
            settings: &settings,
            system: "",
            tools: &[],
            input_tokens: None,
        })
        .await
        .unwrap_err();
    assert_eq!(
        yuke_engine::chain_text(error.as_ref()),
        "round.before of plugin test failed: the host failed: the cause"
    );
}

#[tokio::test(flavor = "local")]
async fn every_built_in_module_loads_from_its_bytecode() {
    let folder = folder("every_built_in_module_loads_from_its_bytecode");
    let (runtime, _faults) = start(&folder).await;

    let loaded = runtime
        .access()
        .run(async |ctx: Ctx<'_>, _registry| {
            let mut loaded = Vec::new();
            for name in baked::names() {
                let module = crate::error::caught(&ctx, baked::load(&ctx, name).unwrap())?;
                let module_name: String = crate::error::caught(&ctx, module.name())?;
                loaded.push(module_name);
            }
            Ok(loaded)
        })
        .await
        .unwrap();

    assert!(loaded.contains(&"yuke:internal/builtins".to_owned()), "{loaded:?}");
}

#[tokio::test(flavor = "local")]
async fn a_user_module_cannot_import_an_internal_module() {
    let folder = folder("a_user_module_cannot_import_an_internal_module");
    write(
        &folder,
        &[(
            "main.ts",
            "import { checkParameters } from 'yuke:internal/arguments';\nglobalThis.check = checkParameters;\n",
        )],
    );
    let (runtime, _faults) = start(&folder).await;

    let error = script_error(runtime.import(&module(&folder, "main.ts")).await);

    assert_eq!(error.name.as_deref(), Some("TypeError"));
    assert!(
        error.message.contains("only a built-in module imports"),
        "{}",
        error.message
    );
}

#[tokio::test(flavor = "local")]
async fn a_long_syntax_error_keeps_every_byte_of_its_message() {
    let folder = folder("a_long_syntax_error_keeps_every_byte_of_its_message");
    // The path alone is longer than the 255 bytes of a typed throw of the engine.
    let file = format!("{}broken.ts", "deep/".repeat(80));
    write(&folder, &[(&file, "const broken: = 2;\n")]);
    let (runtime, _faults) = start(&folder).await;

    let error = script_error(runtime.import(&module(&folder, &file)).await);

    assert_eq!(error.name.as_deref(), Some("SyntaxError"));
    assert!(error.message.len() > 400, "{}", error.message.len());
    assert!(
        error.message.contains(&format!("{}:1:", folder.join(&file).display())),
        "{}",
        error.message
    );
}

#[tokio::test(flavor = "local")]
async fn the_built_in_tools_come_with_their_definitions() {
    let folder = folder("the_built_in_tools_come_with_their_definitions");
    let (runtime, _faults) = start(&folder).await;
    runtime.import("yuke:internal/builtins").await.unwrap();
    let host: Rc<dyn SessionHost> = Rc::new(TestHost::new(&folder));

    let tools = Tools::open(&runtime, host).await;

    let tool = |name: &str| {
        tools
            .list
            .iter()
            .find(|(definition, _)| definition.name == name)
            .unwrap()
    };
    let (read, read_tool) = tool("read");
    assert!(read.input_schema.contains("\"offset\""), "{}", read.input_schema);
    assert_eq!(read_tool.concurrency(), Concurrency::Parallel);
    assert_eq!(tool("write").1.concurrency(), Concurrency::Serial);
}

#[tokio::test(flavor = "local")]
async fn a_shutdown_ends_the_engine_task_while_a_tool_lives() {
    let folder = folder("a_shutdown_ends_the_engine_task_while_a_tool_lives");
    let (runtime, _host, tools) = tools_of(&folder, &["yuke:internal/builtins"]).await;

    tokio::time::timeout(Duration::from_secs(5), runtime.shutdown())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(
        error_of(&tools["read"], r#"{"path": "a.txt"}"#).await,
        "the JavaScript runtime has ended"
    );
}

#[tokio::test(flavor = "local")]
async fn a_throw_of_an_abort_listener_is_a_fault_and_the_next_listener_runs() {
    let folder = folder("a_throw_of_an_abort_listener_is_a_fault_and_the_next_listener_runs");
    write(
        &folder,
        &[(
            "tools.ts",
            "export function session({ tools: { add } }) {\n\
             add({ name: 'listen', description: 'd', concurrency: 'serial', inputSchema: { type: 'object', properties: {} },\n\
               execute(_args, context) {\n\
                 context.signal.addEventListener('abort', () => { throw new Error('the listener broke'); });\n\
                 context.signal.addEventListener('abort', () => { (globalThis as Record<string, unknown>).second = true; });\n\
                 return 'x';\n\
               } });\n\
             }\n",
        )],
    );
    let (runtime, mut faults) = start(&folder).await;
    load_entry(&runtime, &folder.join("tools.ts")).await.unwrap();
    let host: Rc<dyn SessionHost> = Rc::new(TestHost::new(&folder));
    let tools = Tools::open(&runtime, host).await;

    let text = call(&tools.list[0].1, "{}").await.unwrap().text;

    assert_eq!(text, "x");
    assert_eq!(next_fault(&mut faults).await.message, "the listener broke");
    assert!(evaluate::<bool>(&runtime, "return globalThis.second;").await.unwrap());
}

#[tokio::test(flavor = "local")]
async fn a_tool_that_ignores_a_cancel_holds_its_call_for_five_seconds_and_no_later_call_or_close() {
    let folder = folder("a_tool_that_ignores_a_cancel");
    write(
        &folder,
        &[(
            "tools.js",
            "let first = true;
             export function session(s) {
               s.tools.add({ name: 'work', description: 'd', concurrency: 'serial',
                 inputSchema: { type: 'object', properties: {} },
                 async execute(_args, { jobs }) {
                   if (!first) return (await jobs.run({ id: 'one', label: 'one' }, () => ({ text: 'again' }))).report.text;
                   first = false;
                   const end = new Promise((resolve) => { globalThis.end = resolve; });
                   await jobs.run({ id: 'one', label: 'one' }, () => end).catch(() => {});
                   return await end;
                 } });
             }",
        )],
    );
    let (runtime, host, tools) = tools_of(&folder, &[&module(&folder, "tools.js")]).await;
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    let token = CancellationToken::new();
    token.cancel();

    let late = tools["work"].answer("{}", "call-1", token, mpsc::unbounded_channel().0);
    let late = tokio::time::timeout(Duration::from_secs(60), late).await.unwrap();
    let again = text_of(&tools["work"], "{}").await;
    tools.session.close().await.unwrap();
    let waited = start.elapsed().as_secs();
    evaluate::<()>(&runtime, "end({ status: 'late', text: 'late' });")
        .await
        .unwrap();

    assert!(late.unwrap_err().to_string().contains("did not end in 5 seconds"));
    assert_eq!((again.as_str(), waited), ("again", 5));
    assert!(host.inputs.borrow().is_empty());
}
