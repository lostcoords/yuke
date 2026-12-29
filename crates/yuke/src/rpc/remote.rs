//! The connection of a client to the server of another process, over a Unix socket. It joins the typed messages of a
//! [`Client`](super::client::Client) to the lines of the protocol.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use yuke_protocol::{
    ClientRequest, EmptyParams, GetSessionParams, Implementation, InitializeParams, JsonRpc, ListPluginsResult,
    ListSessionsParams, LiveUpdate, Notification, PROTOCOL_VERSION, Request, RequestId, Response, ResponseOutcome,
    ServerNotification, ServerRequest, ServerResult, SessionId, SessionUpdate, SessionUpdateParams,
};

use super::client::ClientEnd;
use super::error_with;
use super::wire::{ClientMessage, ServerMessage};
use crate::app::{Observer, warn};
use crate::start::{no_session_in, no_session_with};
use yuke_protocol::ResponseError;

/// The time that the last messages of the client have to go into the socket.
const FLUSH_LIMIT: Duration = Duration::from_secs(2);

/// Reads the JSON result of one request.
type ResultReader = fn(Value) -> serde_json::Result<ServerResult>;

/// A connection that is open, before a client uses it.
pub(crate) struct Connection {
    path: PathBuf,
    input: Lines<BufReader<OwnedReadHalf>>,
    output: OwnedWriteHalf,
    /// The messages that came between the answers. The client gets them first.
    early: Vec<String>,
    last_request: u32,
}

impl Connection {
    /// Connect to the server of the socket at `path`, and check that it has the version of this yuke.
    ///
    /// # Errors
    ///
    /// Returns a text for the user.
    pub(crate) async fn open(path: &Path) -> Result<Connection, String> {
        let stream = UnixStream::connect(path).await.map_err(|error| {
            format!(
                "no server answers at {}: {error}. Start one with: yuke --rpc --listen {}",
                path.display(),
                shell_word(&format!("unix://{}", path.display()))
            )
        })?;
        let (input, output) = stream.into_split();
        let mut connection = Connection {
            path: path.to_owned(),
            input: BufReader::new(input).lines(),
            output,
            early: Vec::new(),
            last_request: 0,
        };
        let version = env!("YUKE_VERSION");
        let initialized = connection
            .request(ClientRequest::Initialize(InitializeParams {
                protocol_version: PROTOCOL_VERSION,
                client_info: Implementation {
                    name: "yuke".to_owned(),
                    title: None,
                    version: version.to_owned(),
                },
            }))
            .await?;
        let ServerResult::Initialize(server) = initialized.map_err(|error| connection.failure(&error.message))? else {
            return Err(connection.failure("it gave the answer of another request"));
        };
        // The two sides are one program, and a release can change the messages of both.
        if server.agent_info.version != version {
            return Err(connection.failure(&format!(
                "it runs yuke {}, and this is yuke {version}. Restart the server with this version",
                server.agent_info.version
            )));
        }
        Ok(connection)
    }

    fn failure(&self, text: &str) -> String {
        format!("the server at {}: {text}", self.path.display())
    }

    /// Send `call`, and wait for its result or its error. The outer error is a text for the user.
    async fn request(&mut self, call: ClientRequest) -> Result<Result<ServerResult, ResponseError>, String> {
        self.last_request += 1;
        let id = RequestId::Text(format!("start-{}", self.last_request));
        let read = call.result_reader();
        let line = line_of(&Request {
            jsonrpc: JsonRpc::V2,
            id: id.clone(),
            call,
        });
        let sent = self.output.write_all(&line).await;
        sent.map_err(|error| self.failure(&error.to_string()))?;
        loop {
            let line = match self.input.next_line().await {
                Ok(Some(line)) => line,
                Ok(None) => return Err(self.failure("it ended the connection")),
                Err(error) => return Err(self.failure(&error.to_string())),
            };
            match serde_json::from_str::<Response>(&line) {
                Ok(response) if response.id.as_ref() == Some(&id) => {
                    return match response.outcome {
                        ResponseOutcome::Result(value) => {
                            read(value).map(Ok).map_err(|error| self.failure(&error.to_string()))
                        }
                        ResponseOutcome::Error(error) => Ok(Err(error)),
                    };
                }
                _ => self.early.push(line),
            }
        }
    }

    /// Check that the store of the server has the session `id`.
    ///
    /// # Errors
    ///
    /// Returns a text for the user.
    pub(crate) async fn check_session(&mut self, id: SessionId) -> Result<(), String> {
        let call = ClientRequest::GetSession(GetSessionParams { session_id: id });
        match self.request(call).await? {
            Ok(_) => Ok(()),
            Err(error) if error.code == ResponseError::SESSION_NOT_FOUND => Err(no_session_with(id)),
            Err(error) => Err(self.failure(&error.message)),
        }
    }

    /// The session of `folder` with the newest event.
    ///
    /// # Errors
    ///
    /// Returns a text for the user, also when the folder has no session.
    pub(crate) async fn newest_session(&mut self, folder: &Path) -> Result<SessionId, String> {
        let call = ClientRequest::ListSessions(ListSessionsParams {
            folder: Some(folder.to_owned()),
            limit: Some(1),
            ..ListSessionsParams::default()
        });
        match self.request(call).await? {
            Ok(ServerResult::ListSessions(page)) if !page.sessions.is_empty() => {
                Ok(page.sessions[0].session.session_id)
            }
            Ok(_) => Err(no_session_in(folder)),
            Err(error) => Err(self.failure(&error.message)),
        }
    }

    /// Join the connection to a client. `host` gets each notice, and each reload of the profile.
    pub(crate) fn start(self, host: Rc<dyn Observer>) -> (ClientEnd, Remote) {
        let (to_server, requests) = mpsc::unbounded_channel();
        let (to_client, messages) = mpsc::unbounded_channel();
        let waiting: Rc<RefCell<Waiting>> = Rc::default();
        let (ended, end) = watch::channel(None);
        let remote = Remote {
            requests: to_server.clone(),
            waiting: Rc::clone(&waiting),
            end,
            reader: tokio::task::spawn_local(read(
                self.path,
                self.input,
                self.early,
                Reader {
                    waiting: Rc::clone(&waiting),
                    snapshots: HashMap::new(),
                    client: to_client,
                    host,
                },
                ended,
            )),
            writer: tokio::task::spawn_local(write(requests, self.output, waiting)),
        };
        let end = ClientEnd {
            server: to_server,
            messages,
        };
        (end, remote)
    }
}

/// The requests that wait for an answer.
#[derive(Default)]
struct Waiting {
    /// How to read the result of each request of the client.
    client: HashMap<i64, ResultReader>,
    /// The requests of the host, by their own ids.
    host: HashMap<String, (ResultReader, oneshot::Sender<Result<ServerResult, String>>)>,
    last: u32,
}

/// The running connection of a client. Its drop ends the connection.
pub(crate) struct Remote {
    requests: mpsc::UnboundedSender<ClientMessage>,
    waiting: Rc<RefCell<Waiting>>,
    /// Why the connection ended.
    end: watch::Receiver<Option<String>>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.reader.abort();
        self.writer.abort();
    }
}

impl Remote {
    /// The plugins of the server with their load.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    pub(crate) async fn list_plugins(&self) -> Result<ListPluginsResult, String> {
        let call = ClientRequest::ListPlugins(EmptyParams {});
        let (answer, answered) = oneshot::channel();
        let id = {
            let mut waiting = self.waiting.borrow_mut();
            waiting.last += 1;
            let id = format!("host-{}", waiting.last);
            waiting.host.insert(id.clone(), (call.result_reader(), answer));
            id
        };
        // The end of the connection drops each answer that waits, and no later one comes.
        if self.end.borrow().is_some() {
            self.waiting.borrow_mut().host.clear();
        }
        _ = self.requests.send(ClientMessage::Request(RequestId::Text(id), call));
        match answered.await {
            Ok(Ok(ServerResult::ListPlugins(listed))) => Ok(listed),
            Ok(Ok(_)) => Err("the server gave the answer of another request".to_owned()),
            Ok(Err(text)) => Err(text),
            Err(_) => Err("the server ended the connection".to_owned()),
        }
    }

    /// Wait for the end of the connection, and tell why it ended.
    pub(crate) async fn ended(&self) -> String {
        let mut end = self.end.clone();
        match end.wait_for(Option::is_some).await {
            Ok(text) => text.clone().unwrap_or_default(),
            Err(_) => "the connection to the server ended".to_owned(),
        }
    }

    /// Send the last messages of the client, which has gone, and end the connection.
    pub(crate) async fn finish(mut self) {
        // The writer ends with its last sender.
        let (closed, _) = mpsc::unbounded_channel();
        drop(std::mem::replace(&mut self.requests, closed));
        // A server that reads nothing more must not hold the quit.
        _ = tokio::time::timeout(FLUSH_LIMIT, &mut self.writer).await;
    }
}

/// `text` as one word of a shell command: in quotes when it holds a character that a shell can read in another way.
fn shell_word(text: &str) -> Cow<'_, str> {
    if text
        .chars()
        .all(|part| part.is_alphanumeric() || "_@%+=:,./-".contains(part))
    {
        return Cow::Borrowed(text);
    }
    Cow::Owned(format!("'{}'", text.replace('\'', r"'\''")))
}

/// The line of `message`.
fn line_of(message: &impl serde::Serialize) -> Vec<u8> {
    match serde_json::to_vec(message) {
        Ok(mut line) => {
            line.push(b'\n');
            line
        }
        Err(error) => {
            warn(&format!("a message does not write as JSON: {error}"));
            Vec::new()
        }
    }
}

/// Write each message of the client to `output`, until the last sender drops or the output breaks.
async fn write(
    mut messages: mpsc::UnboundedReceiver<ClientMessage>,
    mut output: OwnedWriteHalf,
    waiting: Rc<RefCell<Waiting>>,
) {
    let jsonrpc = JsonRpc::V2;
    while let Some(message) = messages.recv().await {
        let line = match message {
            ClientMessage::Request(id, call) => {
                if let RequestId::Number(number) = id {
                    waiting.borrow_mut().client.insert(number, call.result_reader());
                }
                line_of(&Request { jsonrpc, id, call })
            }
            ClientMessage::Notification(message) => line_of(&Notification { jsonrpc, message }),
            ClientMessage::Response(response) => line_of(&response),
        };
        // The reader tells the end of the connection.
        if output.write_all(&line).await.is_err() {
            return;
        }
    }
    // The server reads the end of the input after the last message.
    _ = output.shutdown().await;
}

/// Reads the messages of the server.
struct Reader {
    waiting: Rc<RefCell<Waiting>>,
    /// The updates of each snapshot that is not complete yet.
    snapshots: HashMap<SessionId, Vec<SessionUpdate>>,
    client: mpsc::UnboundedSender<ServerMessage>,
    host: Rc<dyn Observer>,
}

/// Give each line of `early` and `input` to `reader`, until the connection ends. Then tell the end.
async fn read(
    path: PathBuf,
    mut input: Lines<BufReader<OwnedReadHalf>>,
    early: Vec<String>,
    mut reader: Reader,
    ended: watch::Sender<Option<String>>,
) {
    for line in early {
        reader.line(&line);
    }
    let cause = loop {
        match input.next_line().await {
            Ok(Some(line)) => reader.line(&line),
            Ok(None) => break String::new(),
            Err(error) => break format!(": {error}"),
        }
    };
    ended.send_replace(Some(format!(
        "the server at {} ended the connection{cause}. It stopped, or this terminal fell too far behind. The sessions are \
         saved",
        path.display()
    )));
    // Each request that waits fails with the drop of its sender.
    reader.waiting.borrow_mut().host.clear();
}

impl Reader {
    fn line(&mut self, line: &str) {
        let value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(error) => return warn(&format!("a line of the server is no JSON: {error}")),
        };
        if value.get("method").is_none() {
            match serde_json::from_value::<Response>(value) {
                Ok(response) => self.response(response),
                Err(error) => warn(&format!("an answer of the server does not read: {error}")),
            }
            return;
        }
        if value.get("id").is_some() {
            // The client answers no request, and it knows each one that the server sends.
            if let Ok(request) = serde_json::from_value::<Request<ServerRequest>>(value) {
                self.send(ServerMessage::Request(request.id, request.call));
            }
            return;
        }
        match serde_json::from_value::<Notification<ServerNotification>>(value) {
            Ok(notification) => self.notification(notification.message),
            Err(error) => warn(&format!("a notification of the server does not read: {error}")),
        }
    }

    fn send(&self, message: ServerMessage) {
        // The client has gone, so no one reads the message.
        _ = self.client.send(message);
    }

    fn response(&self, response: Response) {
        let Response { id, outcome, .. } = response;
        match id {
            Some(RequestId::Number(number)) => {
                let Some(read) = self.waiting.borrow_mut().client.remove(&number) else {
                    return;
                };
                let result = match outcome {
                    ResponseOutcome::Result(value) => {
                        read(value).map_err(|error| error_with(ResponseError::INTERNAL_ERROR, &error.to_string()))
                    }
                    ResponseOutcome::Error(error) => Err(error),
                };
                self.send(ServerMessage::Response(Some(RequestId::Number(number)), result));
            }
            Some(RequestId::Text(id)) => {
                let Some((read, answer)) = self.waiting.borrow_mut().host.remove(&id) else {
                    return;
                };
                let result = match outcome {
                    ResponseOutcome::Result(value) => read(value).map_err(|error| error.to_string()),
                    ResponseOutcome::Error(error) => Err(error.message),
                };
                // The host stopped its wait.
                _ = answer.send(result);
            }
            None => {}
        }
    }

    fn notification(&mut self, notification: ServerNotification) {
        match notification {
            ServerNotification::SessionUpdate(params) => {
                let SessionUpdateParams { session_id, update } = *params;
                self.update(session_id, update);
                return;
            }
            ServerNotification::Notice(ref notice) => self.host.notice(notice.clone()),
            ServerNotification::ProfileReloaded(EmptyParams {}) => self.host.profile_reloaded(),
            _ => {}
        }
        self.send(ServerMessage::Notification(notification));
    }

    /// Collect the updates from `opened` to `loaded` into one snapshot, as a client in the process of the server gets it.
    fn update(&mut self, session_id: SessionId, update: SessionUpdate) {
        if matches!(update, SessionUpdate::Live(LiveUpdate::Opened(_))) {
            self.snapshots.insert(session_id, vec![update]);
            return;
        }
        let Some(updates) = self.snapshots.get_mut(&session_id) else {
            let params = SessionUpdateParams { session_id, update };
            return self.send(ServerMessage::Notification(ServerNotification::SessionUpdate(
                Box::new(params),
            )));
        };
        let complete = matches!(update, SessionUpdate::Live(LiveUpdate::Loaded));
        updates.push(update);
        if complete && let Some(updates) = self.snapshots.remove(&session_id) {
            self.send(ServerMessage::Snapshot(session_id, updates));
        }
    }
}
