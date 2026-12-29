//! The protocol server against a scripted provider, through a pair of pipes.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::task::JoinHandle;
use yuke_agent::{Opened, PromptSection, Session, Store};
use yuke_ai::transport::{Exchange, Transport};
use yuke_engine::CancellationToken;
use yuke_protocol::{Input, InputKind, InputSource, ModelReference, SessionId, SessionSettings};

use super::*;
use yuke_ai::scripted::{ScriptedTransport, Stalled, text_reply, tool_reply};

use crate::app::Machine;
use crate::providers::Providers;
use crate::testing::{Place, with_key};
use yuke_ai::scripted::ScriptedExchange;

/// Settings of a session in the work folder of `place`.
fn settings(place: &Place) -> Value {
    serde_json::to_value(SessionSettings {
        model: ModelReference {
            provider: "minimax".to_owned(),
            model: "MiniMax-M3".to_owned(),
        },
        settings: yuke_ai::RequestSettings::new(),
        folder: place.work.clone(),
    })
    .unwrap()
}

/// The params of an input of `text` to `session`.
fn input_params(session: &Value, text: &str) -> Value {
    json!({ "sessionId": session, "content": [{ "kind": "userText", "text": text }] })
}

/// The client side of a server that runs in this test.
struct Client {
    input: Box<dyn AsyncWrite + Unpin>,
    output: Lines<BufReader<Box<dyn AsyncRead + Unpin>>>,
    next_id: i64,
    /// The server task of a client on a pair of pipes. The clients of a socket share the task of `Listening`.
    server: Option<JoinHandle<Result<(), String>>>,
}

impl Client {
    fn new(input: impl AsyncWrite + Unpin + 'static, output: impl AsyncRead + Unpin + 'static) -> Client {
        Client {
            input: Box::new(input),
            output: BufReader::new(Box::new(output) as Box<dyn AsyncRead + Unpin>).lines(),
            next_id: 0,
            server: None,
        }
    }

    /// The only client of a server, as on stdin and stdout.
    fn start(place: &Place, transport: Box<dyn Transport>) -> Client {
        Client::start_with(place, transport, ScriptedExchange::default())
    }

    /// The only client of a server with the drain limit `drain_limit`, whose model never answers.
    fn start_draining(place: &Place, drain_limit: Duration) -> Client {
        Client::start_on(place.machine(Box::new(with_key), Box::new(Stalled)), drain_limit)
    }

    /// The only client of a server whose logins and refreshes get `exchange`.
    fn start_with(place: &Place, transport: Box<dyn Transport>, exchange: ScriptedExchange) -> Client {
        let machine = Machine {
            exchange: Arc::new(exchange),
            // A plugin of a test reaches the credentials through `yuke:internal/sessions`, as the bundled `login` does.
            internal_imports: true,
            ..place.machine(Box::new(with_key), transport)
        };
        Client::start_on(machine, Duration::from_secs(10))
    }

    fn start_on(machine: Machine, drain_limit: Duration) -> Client {
        let (input, server_input) = tokio::io::duplex(1 << 16);
        let (server_output, output) = tokio::io::duplex(1 << 16);
        let server = tokio::task::spawn_local(serve(
            machine,
            drain_limit,
            Clients::One(Stream::new(server_input, server_output)),
            std::future::pending(),
        ));
        Client {
            server: Some(server),
            ..Client::new(input, output)
        }
    }

    /// A client after `initialize`.
    async fn initialized(place: &Place, transport: Box<dyn Transport>) -> Client {
        let mut client = Client::start(place, transport);
        client.initialize().await;
        client
    }

    /// Send `initialize`, and answer the result.
    async fn initialize(&mut self) -> Value {
        self.call(
            "initialize",
            json!({ "protocolVersion": 1, "clientInfo": { "name": "test", "version": "1" } }),
        )
        .await
        .unwrap()
    }

    /// Answer the requests of the plugins `extensions` from now on, when no other client does.
    async fn serve(&mut self, extensions: &[&str]) -> Result<Value, Value> {
        self.call("extension/serve", json!({ "extensions": extensions })).await
    }

    async fn write(&mut self, line: &str) {
        self.input.write_all(line.as_bytes()).await.unwrap();
        self.input.write_all(b"\n").await.unwrap();
    }

    /// Send a request, and answer its id.
    async fn request(&mut self, method: &str, params: Value) -> i64 {
        self.next_id += 1;
        let message = json!({ "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params });
        self.write(&message.to_string()).await;
        self.next_id
    }

    async fn notify(&mut self, method: &str, params: Value) {
        self.write(&json!({ "jsonrpc": "2.0", "method": method, "params": params }).to_string())
            .await;
    }

    /// The next message of the server. A test fails when none comes within ten seconds.
    async fn next(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), self.output.next_line())
            .await
            .expect("the server sent nothing for ten seconds")
            .unwrap()
            .expect("the server closed its output");
        serde_json::from_str(&line).unwrap()
    }

    /// The messages up to and with the first one that `stop` accepts.
    async fn until(&mut self, stop: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut messages = Vec::new();
        loop {
            let message = self.next().await;
            let last = stop(&message);
            messages.push(message);
            if last {
                return messages;
            }
        }
    }

    /// Send a request, and answer its result, or its error.
    async fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.request(method, params).await;
        let response = self.until(|message| is_response(message, id)).await.pop().unwrap();
        match response.get("result") {
            Some(result) => Ok(result.clone()),
            None => Err(response["error"].clone()),
        }
    }

    /// End the input, and read the output to its end, so a full pipe cannot hold the server. Wait for the server task
    /// when the client has one.
    async fn end(self) {
        let Client {
            input,
            mut output,
            server,
            ..
        } = self;
        drop(input);
        let drain = async { while output.next_line().await.is_ok_and(|line| line.is_some()) {} };
        let server = async {
            match server {
                Some(server) => server.await.unwrap(),
                None => Ok(()),
            }
        };
        let (ended, ()) = tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(server, drain) })
            .await
            .expect("the server did not end within ten seconds");
        ended.unwrap();
    }

    /// Skip the messages up to the end of the output. A test fails when the server keeps the connection for ten
    /// seconds.
    async fn expect_closed(&mut self) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while self.output.next_line().await.is_ok_and(|line| line.is_some()) {}
        })
        .await
        .expect("the server kept the connection for ten seconds");
    }
}

/// A new short path for a socket. The path of a socket has a small length limit, so it is not in the place.
fn socket_path() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let number = NEXT.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!("yuke-{}-{number}.sock", std::process::id()))
}

/// A server that runs in this test on a Unix socket.
struct Listening {
    path: PathBuf,
    shutdown: CancellationToken,
    server: JoinHandle<Result<(), String>>,
}

impl Listening {
    fn start(place: &Place, transport: Box<dyn Transport>) -> Listening {
        Listening::start_with(place, transport, Arc::new(ScriptedExchange::default()))
    }

    /// A server whose logins get `exchange`.
    fn start_with(place: &Place, transport: Box<dyn Transport>, exchange: Arc<dyn Exchange>) -> Listening {
        let path = socket_path();
        let machine = Machine {
            exchange,
            ..place.machine(Box::new(with_key), transport)
        };
        let socket = Socket::bind(&path).unwrap();
        let shutdown = CancellationToken::new();
        let server = tokio::task::spawn_local(serve(
            machine,
            Duration::from_secs(10),
            Clients::Socket(socket),
            shutdown.clone().cancelled_owned(),
        ));
        Listening { path, shutdown, server }
    }

    /// A new client of the socket.
    async fn client(&self) -> Client {
        let (output, input) = UnixStream::connect(&self.path).await.unwrap().into_split();
        Client::new(input, output)
    }

    /// Shut the server down, and wait for its end. A test fails when it takes ten seconds.
    async fn stop(self) {
        self.shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(10), self.server)
            .await
            .expect("the server did not end within ten seconds")
            .unwrap()
            .unwrap();
    }
}

/// A load history that holds each saved event of a test session.
fn all_events() -> Value {
    json!({ "kind": "tail", "limit": 1000 })
}

/// What a load sent before its empty answer: its messages, and the state, the pending inputs, and the running jobs that
/// its updates told.
struct LoadedSession {
    messages: Vec<Value>,
    state: Value,
    pending: Vec<Value>,
    jobs: Vec<Value>,
}

impl Client {
    /// Load `session` with `history`, and answer what the load sent.
    async fn load(&mut self, session: &Value, history: Value) -> LoadedSession {
        let id = self
            .request("session/load", json!({ "sessionId": session, "history": history }))
            .await;
        let messages = self.until(|message| is_response(message, id)).await;
        assert_eq!(messages.last().unwrap()["result"], json!({}), "{messages:?}");
        let updates = |kind: &str| -> Vec<Value> {
            messages
                .iter()
                .map(|message| &message["params"]["update"])
                .filter(|update| update["kind"] == kind)
                .cloned()
                .collect()
        };
        LoadedSession {
            state: updates("state")
                .last()
                .map_or(Value::Null, |update| update["state"].clone()),
            pending: updates("inputAccepted")
                .into_iter()
                .map(|update| update["input"].clone())
                .collect(),
            jobs: updates("job").into_iter().map(|update| update["job"].clone()).collect(),
            messages,
        }
    }
}

/// A short name of a message, so a test can compare whole sequences. Model deltas have no name.
fn label(message: &Value) -> Option<String> {
    if message.get("id").is_some() && message.get("method").is_none() {
        return Some("response".to_owned());
    }
    let update = &message["params"]["update"];
    match update["kind"].as_str()? {
        "settings" if update.get("seq").is_none() => Some("live settings".to_owned()),
        "state" => Some(format!("state {}", update["state"].as_str()?)),
        "model" => None,
        "commit" => Some(format!("saved {}", update["seq"])),
        other => Some(other.to_owned()),
    }
}

/// Save a session of `model` with one waiting input in the store of `place`, before a server runs.
async fn saved_session(place: &Place, provider: &str, model: &str) -> SessionId {
    let store: Arc<dyn Store> = Arc::new(place.store().await);
    let settings = SessionSettings {
        model: ModelReference {
            provider: provider.to_owned(),
            model: model.to_owned(),
        },
        settings: yuke_ai::RequestSettings::new(),
        folder: place.work.clone(),
    };
    let mut session = Session::new(
        Arc::clone(&store),
        settings,
        vec![PromptSection::new("base", "the prompt")],
        None,
    );
    session.save().await.unwrap();
    let input = Input::new(
        InputSource::User,
        InputKind::Message,
        vec![yuke_ai::Block::user_text("waiting")],
    )
    .unwrap();
    let id = session.id();
    store.accept_input(id, input).await.unwrap();
    id
}

/// Whether `message` answers the request `id` of the client. A request of the server has an id too, and a method.
fn is_response(message: &Value, id: i64) -> bool {
    message["id"] == json!(id) && message.get("method").is_none()
}

fn is_idle(message: &Value) -> bool {
    message["params"]["update"]["state"] == "idle"
}

fn is_question(message: &Value) -> bool {
    message["params"]["update"]["kind"] == "interactionRequested"
}

/// Send `text` to `session`, and wait until the session is idle again.
async fn turn(client: &mut Client, session: &Value, text: &str) {
    client.request("session/input", input_params(session, text)).await;
    client.until(is_idle).await;
}

/// A client of `listening` after `initialize`.
async fn connected(listening: &Listening) -> Client {
    let mut client = listening.client().await;
    client.initialize().await;
    client
}

mod auth;
mod client;
mod clients;
mod extensions;
mod jobs;
mod mcp;
mod mcp_login;
mod plugins;
mod questions;
mod reload;
mod remote;
mod requests;
mod sessions;
mod transport;
