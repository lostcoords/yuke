//! `yuke --rpc`: the protocol server. Each line is one JSON-RPC message. One process serves many sessions.
//!
//! Plain `--rpc` serves one client on stdin and stdout. The end of stdin ends the server. `--rpc --listen` serves the
//! clients of a Unix socket, one at a time. The sessions, turns, and jobs outlive each client. `--rpc --connect` joins
//! stdin and stdout to such a socket.

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::future::Future;
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinHandle};
use yuke_agent::{EventPage, StoreError};
use yuke_protocol::{
    ClientNotification, ClientRequest, EmptyParams, EmptyResult, ExtensionCancelParams, ExtensionRequestParams,
    GetBlobResult, Implementation, InitializeResult, Input, InputKind, InputResult, InputSource, InstanceId, JsonRpc,
    ListEventsResult, ListJobsResult, ListMcpServersResult, LoadHistory, Notification, PROTOCOL_VERSION,
    RemoveInputResult, Request, RequestId, Response, ResponseError, ResponseOutcome, ServerNotification, ServerRequest,
    ServerResult, SessionId, SessionResult,
};

use crate::app::{Answer, App, AppError, Attachment, Machine, Observer, RunMode, TokioTimer, open_store, warn};
use yuke_engine::chain_text;

/// The most messages that wait in the queue to the client. A client that falls further behind loses its connection.
const OUTGOING_LIMIT: usize = 8192;

/// The size at which a write stops taking queued lines. A single longer line still goes out whole.
const BATCH_BYTES: usize = 64 * 1024;

/// The input and the output of one client.
pub(crate) struct Stream {
    input: Box<dyn AsyncRead + Unpin>,
    output: Box<dyn AsyncWrite + Unpin>,
}

impl Stream {
    pub(crate) fn new(input: impl AsyncRead + Unpin + 'static, output: impl AsyncWrite + Unpin + 'static) -> Stream {
        Stream {
            input: Box::new(input),
            output: Box::new(output),
        }
    }
}

/// Where the clients of a server come from.
pub(crate) enum Clients {
    /// One client, such as stdin and stdout. The end of this client ends the server.
    One(Stream),
    /// The clients of a Unix socket, one after another.
    Socket(Socket),
}

/// A Unix socket that the server listens on. The server holds the lock file `PATH.lock` while it lives, so a second
/// server on the path fails. The drop removes the socket file and keeps the lock file.
pub(crate) struct Socket {
    listener: UnixListener,
    path: PathBuf,
    /// The open file holds the lock. The close of the file releases it.
    _lock: File,
}

impl Socket {
    /// Take the lock file of `path`, and listen on `path` with mode 0600. A socket file without the lock is stale, so
    /// the bind replaces it.
    ///
    /// # Errors
    ///
    /// Returns a text for the user when another server holds the lock, when `path` is no socket, or when a file
    /// operation fails.
    pub(crate) fn bind(path: &Path) -> Result<Socket, String> {
        let failure = |error: io::Error| format!("{}: {error}", path.display());
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_added_extension("lock"))
            .map_err(failure)?;
        // A check by a connection would be a client, and that client would replace the active one.
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(format!("{}: another server listens on the socket", path.display()));
            }
            Err(TryLockError::Error(error)) => return Err(failure(error)),
        }
        match std::fs::symlink_metadata(path) {
            Ok(file) if file.file_type().is_socket() => std::fs::remove_file(path).map_err(failure)?,
            Ok(_) => return Err(format!("{}: the file is no socket", path.display())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(failure(error)),
        }
        let socket = Socket {
            listener: UnixListener::bind(path).map_err(failure)?,
            path: path.to_path_buf(),
            _lock: lock,
        };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(failure)?;
        Ok(socket)
    }

    /// The next client.
    async fn accept(&self) -> Result<Stream, String> {
        let (stream, _) = self
            .listener
            .accept()
            .await
            .map_err(|error| format!("{}: {error}", self.path.display()))?;
        let (input, output) = stream.into_split();
        Ok(Stream::new(input, output))
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.path) {
            warn(&format!("{}: {error}", self.path.display()));
        }
    }
}

/// Serve `clients` until `shutdown` comes, or until the one client ends. A new client of the socket replaces the
/// active one. The connection that is open at the end gets the updates of the shutdown, and it has `drain_limit` to
/// read the last messages.
///
/// # Errors
///
/// Returns a text for the user when the server cannot start, or when the socket stops to accept clients.
pub(crate) async fn serve(
    machine: Machine,
    drain_limit: Duration,
    clients: Clients,
    shutdown: impl Future<Output = ()>,
) -> Result<(), String> {
    let active = Rc::new(ActiveClient::default());
    // The one client connects before the start, so it gets the notices of the start.
    let (mut current, socket) = match clients {
        Clients::One(stream) => (Some(Connection::open(stream, &active)), None),
        Clients::Socket(socket) => (None, Some(socket)),
    };
    let observer = Rc::clone(&active) as Rc<dyn Observer>;
    let started = async {
        let store = open_store(&machine.paths.data).await?;
        App::start(machine, RunMode::Server, observer, store, Rc::new(TokioTimer)).await
    };
    let app = match started.await {
        Ok(app) => app,
        Err(error) => {
            active.detach();
            if let Some(connection) = current {
                connection.close(drain_limit).await;
            }
            return Err(error);
        }
    };
    let mut server = Server {
        app,
        active: Rc::clone(&active),
        instance_id: InstanceId::generate(),
        attachments: HashMap::new(),
    };
    tokio::pin!(shutdown);
    let mut failure = None;
    // Each request runs to its end before the next client or the shutdown, because the methods of the app are not cancel
    // safe. The answers of the client wait behind it too, so a method must not wait for a plugin request.
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            stream = accept(socket.as_ref()) => match stream {
                Ok(stream) => {
                    if let Some(old) = current.take() {
                        old.retire(&active, drain_limit);
                    }
                    current = Some(Connection::open(stream, &active));
                }
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            },
            line = next_line(&mut current) => match (line, current.as_mut()) {
                (Some(line), Some(connection)) => server.handle(connection, &line).await,
                _ if socket.is_none() => break,
                _ => {
                    if let Some(old) = current.take() {
                        old.retire(&active, drain_limit);
                    }
                }
            },
        }
    }
    // No client comes during the shutdown.
    drop(socket);
    server.app.shutdown().await;
    active.detach();
    if let Some(connection) = current {
        connection.close(drain_limit).await;
    }
    failure.map_or(Ok(()), Err)
}

/// The next client of `socket`. With no socket, it never comes.
async fn accept(socket: Option<&Socket>) -> Result<Stream, String> {
    match socket {
        Some(socket) => socket.accept().await,
        None => std::future::pending().await,
    }
}

/// The next line of the active client, or `None` when its connection ends. With no active client, it never comes.
async fn next_line(current: &mut Option<Connection>) -> Option<String> {
    let Some(connection) = current else {
        return std::future::pending().await;
    };
    tokio::select! {
        line = connection.lines.next_line() => match line {
            Ok(line) => line,
            Err(error) => {
                warn(&format!("the input broke: {error}"));
                None
            }
        },
        () = connection.writer.sender.closed() => None,
    }
}

/// Join `input` and `output` to the server of the socket at `path`, until the server closes the connection. The end of
/// `input` ends the requests, and the server still sends its last messages.
///
/// # Errors
///
/// Returns a text for the user when the connection fails.
pub(crate) async fn connect(
    path: &Path,
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> Result<(), String> {
    let (mut from_server, mut to_server) = UnixStream::connect(path)
        .await
        .map_err(|error| format!("{}: {error}", path.display()))?
        .into_split();
    let failure = |error: io::Error| format!("the bridge to {}: {error}", path.display());
    let requests = async {
        tokio::io::copy(&mut input, &mut to_server).await?;
        to_server.shutdown().await
    };
    let messages = async {
        tokio::io::copy(&mut from_server, &mut output).await?;
        output.flush().await
    };
    tokio::pin!(requests, messages);
    tokio::select! {
        sent = &mut requests => {
            sent.map_err(failure)?;
            messages.await.map_err(failure)
        }
        received = &mut messages => received.map_err(failure),
    }
}

/// Answers the requests of the clients with the app.
struct Server {
    app: App,
    /// Gets the answers of the client to the requests of the plugins.
    active: Rc<ActiveClient>,
    instance_id: InstanceId,
    /// The sessions that the clients created, forked, or loaded. A client holds each one until `session/close`, also
    /// after it disconnects.
    attachments: HashMap<SessionId, Attachment>,
}

impl Server {
    /// Answer one line: a request gets a response. A notification, and an answer to a request of a plugin, get none.
    async fn handle(&mut self, connection: &mut Connection, line: &str) {
        let value: serde_json::Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(error) => {
                return connection.respond(
                    None,
                    Err(error_with(
                        ResponseError::PARSE_ERROR,
                        &format!("the message is no JSON: {error}"),
                    )),
                );
            }
        };
        if !value.is_object() {
            return connection.respond(
                None,
                Err(error_with(
                    ResponseError::INVALID_REQUEST,
                    "the message is no JSON object: the protocol has no batches",
                )),
            );
        }
        if value.get("id").is_none() {
            match serde_json::from_value::<Notification<ClientNotification>>(value) {
                Ok(Notification {
                    message: ClientNotification::Cancel(params),
                    ..
                }) => self.app.sessions().cancel(params.session_id),
                Ok(Notification {
                    message: ClientNotification::Background(params),
                    ..
                }) => self.app.sessions().background(params.session_id),
                Err(error) => warn(&format!("a notification does not read: {error}")),
            }
            return;
        }
        if value.get("method").is_none() && (value.get("result").is_some() || value.get("error").is_some()) {
            match serde_json::from_value::<Response>(value) {
                Ok(response) => self.active.answer(response),
                Err(error) => warn(&format!("an answer does not read: {error}")),
            }
            return;
        }
        let id = value
            .get("id")
            .cloned()
            .and_then(|id| serde_json::from_value::<RequestId>(id).ok());
        // Only the params are left to blame once the envelope reads.
        let code = match value.get("method").and_then(serde_json::Value::as_str) {
            Some(method) if !ClientRequest::METHODS.contains(&method) => ResponseError::METHOD_NOT_FOUND,
            Some(_) if id.is_some() && value.get("jsonrpc").and_then(serde_json::Value::as_str) == Some("2.0") => {
                ResponseError::INVALID_PARAMS
            }
            _ => ResponseError::INVALID_REQUEST,
        };
        let request = match serde_json::from_value::<Request<ClientRequest>>(value) {
            Ok(request) => request,
            Err(error) => return connection.respond(id, Err(error_with(code, &error.to_string()))),
        };
        let result = if !connection.initialized && !matches!(request.call, ClientRequest::Initialize(_)) {
            Err(error_with(ResponseError::NOT_INITIALIZED, "send initialize first"))
        } else if let ClientRequest::RefreshCatalog(_) = request.call {
            let shared = Rc::clone(self.app.shared());
            let writer = connection.writer.clone();
            tokio::task::spawn_local(async move {
                let result = shared
                    .refresh_catalog()
                    .await
                    .map(ServerResult::RefreshCatalog)
                    .map_err(|error| response_error(&error));
                writer.respond(Some(request.id), result);
            });
            return;
        } else if let ClientRequest::StopJob(params) = request.call {
            // A plugin sets no limit on the end of its job, so this wait must leave the connection free to read.
            let (sessions, writer) = (Rc::clone(self.app.sessions()), connection.writer.clone());
            tokio::task::spawn_local(async move {
                let stopped = sessions.stop_job(params.session_id, &params.job_id).await;
                let answer = stopped
                    .map(|()| ServerResult::StopJob(EmptyResult {}))
                    .map_err(|error| response_error(&error));
                writer.respond(Some(request.id), answer);
            });
            return;
        } else {
            connection.initialized = true;
            self.dispatch(request.call)
                .await
                .map_err(|error| response_error(&error))
        };
        connection.respond(Some(request.id), result);
    }

    /// Do what `call` asks of the app, and answer its result.
    #[expect(clippy::too_many_lines, reason = "one short arm per method of the protocol")]
    async fn dispatch(&mut self, call: ClientRequest) -> Result<ServerResult, AppError> {
        let app = &self.app;
        match call {
            ClientRequest::Initialize(_) => {
                // The server speaks one version, so it answers that one.
                Ok(ServerResult::Initialize(InitializeResult {
                    protocol_version: PROTOCOL_VERSION,
                    agent_info: Implementation {
                        name: "yuke".to_owned(),
                        title: None,
                        version: env!("YUKE_VERSION").to_owned(),
                    },
                    instance_id: self.instance_id,
                }))
            }
            ClientRequest::NewSession(params) => {
                let session_id = app.sessions().create(params.settings, params.parent).await?;
                self.attachments.insert(session_id, app.sessions().attach(session_id)?);
                Ok(ServerResult::NewSession(SessionResult { session_id }))
            }
            ClientRequest::ForkSession(params) => {
                let session_id = app.sessions().fork(params.session_id, params.through).await?;
                self.attachments.insert(session_id, app.sessions().attach(session_id)?);
                Ok(ServerResult::ForkSession(SessionResult { session_id }))
            }
            ClientRequest::LoadSession(params) => {
                let page = match params.history {
                    LoadHistory::Tail { limit } => EventPage::Before {
                        before: None,
                        limit: limit as usize,
                    },
                    LoadHistory::After { after } => EventPage::After(Some(after)),
                };
                app.sessions().load(params.session_id, page).await?;
                // A new attachment replaces the one of an earlier open of the same id.
                let attachment = app.sessions().attach(params.session_id)?;
                self.attachments.insert(params.session_id, attachment);
                Ok(ServerResult::LoadSession(EmptyResult {}))
            }
            ClientRequest::ListEvents(params) => Ok(ServerResult::ListEvents(ListEventsResult {
                events: app
                    .sessions()
                    .events_before(params.session_id, params.before, params.limit as usize)
                    .await?,
            })),
            ClientRequest::CloseSession(params) => {
                app.sessions().close(params.session_id).await?;
                self.attachments.remove(&params.session_id);
                Ok(ServerResult::CloseSession(EmptyResult {}))
            }
            ClientRequest::ListSessions(params) => Ok(ServerResult::ListSessions(app.sessions().list(params).await?)),
            ClientRequest::GetSession(params) => {
                Ok(ServerResult::GetSession(app.sessions().get(params.session_id).await?))
            }
            ClientRequest::Login(params) => Ok(ServerResult::Login(app.shared().login(params.provider).await?.0)),
            ClientRequest::CancelLogin(params) => {
                app.shared().cancel_login(params.login_id)?;
                Ok(ServerResult::CancelLogin(EmptyResult {}))
            }
            ClientRequest::Logout(params) => {
                app.shared().logout(&params.provider).await?;
                Ok(ServerResult::Logout(EmptyResult {}))
            }
            ClientRequest::SetApiKey(params) => {
                app.shared().set_api_key(&params.provider, params.api_key).await?;
                Ok(ServerResult::SetApiKey(EmptyResult {}))
            }
            ClientRequest::RefreshCatalog(_) => unreachable!("catalog refresh runs on its own task"),
            ClientRequest::ListCatalog(params) => {
                Ok(ServerResult::ListCatalog(app.shared().catalog(params.all).await?))
            }
            ClientRequest::RemoveSession(params) => {
                app.sessions().remove(params.session_id).await?;
                Ok(ServerResult::RemoveSession(EmptyResult {}))
            }
            ClientRequest::ListJobs(params) => Ok(ServerResult::ListJobs(ListJobsResult {
                jobs: app.sessions().jobs(params.session_id)?,
            })),
            ClientRequest::StopJob(_) => unreachable!("`handle` answers this request"),
            ClientRequest::Input(params) => {
                let input = Input::new(InputSource::User, InputKind::Message, params.content);
                let input = match params.model_content {
                    Some(model_content) => input.and_then(|input| input.with_model_content(model_content)),
                    None => input,
                }
                .map_err(|error| AppError::Invalid(chain_text(&error)))?;
                Ok(ServerResult::Input(InputResult {
                    input_id: app.sessions().input(params.session_id, input).await?,
                }))
            }
            ClientRequest::ListMcpServers(params) => Ok(ServerResult::ListMcpServers(ListMcpServersResult {
                servers: app.sessions().mcp_servers(params.session_id)?,
            })),
            // The discovery of the OAuth metadata makes this future large.
            ClientRequest::McpLogin(params) => Ok(ServerResult::McpLogin(
                Box::pin(app.sessions().mcp_login(params.session_id, &params.server))
                    .await?
                    .0,
            )),
            ClientRequest::McpCompleteLogin(params) => {
                app.shared().complete_mcp_login(params.login_id, &params.redirect_url)?;
                Ok(ServerResult::McpCompleteLogin(EmptyResult {}))
            }
            ClientRequest::McpCancelLogin(params) => {
                app.shared().cancel_mcp_login(params.login_id)?;
                Ok(ServerResult::McpCancelLogin(EmptyResult {}))
            }
            ClientRequest::McpLogout(params) => {
                app.sessions().mcp_logout(params.session_id, &params.server).await?;
                Ok(ServerResult::McpLogout(EmptyResult {}))
            }
            ClientRequest::InteractionRespond(params) => {
                app.sessions()
                    .respond(params.session_id, params.interaction_id, params.response)?;
                Ok(ServerResult::InteractionRespond(EmptyResult {}))
            }
            ClientRequest::RemoveInput(params) => Ok(ServerResult::RemoveInput(RemoveInputResult {
                removed: app.sessions().remove_input(params.session_id, params.input_id).await?,
            })),
            ClientRequest::SetSettings(params) => {
                app.sessions().set_settings(params.session_id, params.settings).await?;
                Ok(ServerResult::SetSettings(EmptyResult {}))
            }
            ClientRequest::RenameSession(params) => {
                app.sessions().rename(params.session_id, params.title).await?;
                Ok(ServerResult::RenameSession(EmptyResult {}))
            }
            ClientRequest::UpdateCredential(params) => {
                app.update_credential(params)?;
                Ok(ServerResult::UpdateCredential(EmptyResult {}))
            }
            ClientRequest::ListPlugins(EmptyParams {}) => Ok(ServerResult::ListPlugins(app.shared().list_plugins()?)),
            ClientRequest::SyncPlugins(EmptyParams {}) => {
                Ok(ServerResult::SyncPlugins(app.shared().sync_plugins().await?))
            }
            ClientRequest::CheckPlugins(params) => {
                Ok(ServerResult::CheckPlugins(app.shared().check_plugins(params).await?))
            }
            ClientRequest::ApplyPlugins(params) => {
                app.shared().apply_plugins(params).await?;
                Ok(ServerResult::ApplyPlugins(EmptyResult {}))
            }
            ClientRequest::FindPlugins(params) => {
                Ok(ServerResult::FindPlugins(app.shared().find_plugins(params).await?))
            }
            ClientRequest::AddPlugins(params) => Ok(ServerResult::AddPlugins(app.shared().add_plugins(params).await?)),
            ClientRequest::RemovePlugin(params) => {
                app.shared().remove_plugin(params).await?;
                Ok(ServerResult::RemovePlugin(EmptyResult {}))
            }
            ClientRequest::ReloadProfile(EmptyParams {}) => {
                self.app.reload().await?;
                Ok(ServerResult::ReloadProfile(EmptyResult {}))
            }
            ClientRequest::PutBlob(params) => Ok(ServerResult::PutBlob(
                app.sessions().put_blob(params.session_id, params.data).await?,
            )),
            ClientRequest::GetBlob(params) => Ok(ServerResult::GetBlob(GetBlobResult {
                data: app.sessions().read_blob(params.session_id, params.blob).await?,
            })),
        }
    }
}

/// The connection of one client.
struct Connection {
    lines: Lines<BufReader<Box<dyn AsyncRead + Unpin>>>,
    writer: Writer,
    written: JoinHandle<()>,
    initialized: bool,
}

impl Connection {
    /// Start writing to the output of `stream`, and make it the connection of `active`.
    fn open(stream: Stream, active: &ActiveClient) -> Connection {
        let (writer, written) = Writer::start(stream.output);
        active.attach(writer.clone());
        Connection {
            lines: BufReader::new(stream.input).lines(),
            writer,
            written,
            initialized: false,
        }
    }

    fn respond(&self, id: Option<RequestId>, result: Result<ServerResult, ResponseError>) {
        self.writer.respond(id, result);
    }

    /// Take this connection from `active`, and close it in the background.
    fn retire(self, active: &ActiveClient, drain_limit: Duration) {
        active.detach();
        tokio::task::spawn_local(self.close(drain_limit));
    }

    /// Write the messages that wait, and end the connection. The active client must not hold its writer.
    async fn close(self, drain_limit: Duration) {
        let Connection {
            writer, mut written, ..
        } = self;
        drop(writer);
        // A client that stops reading can block the last write forever, so the wait has a limit.
        let ended = if let Ok(ended) = tokio::time::timeout(drain_limit, &mut written).await {
            ended
        } else {
            warn("the client did not read the last messages");
            written.abort();
            written.await
        };
        // A full queue and the drain limit abort the task, so only a panic is a failure.
        if let Err(error) = ended
            && !error.is_cancelled()
        {
            warn(&format!("the output task failed: {error}"));
        }
    }
}

/// The active client: the writer of its connection, and the requests of the plugins that wait for its answer. With no
/// active client, a notice goes to stderr, and a request fails at once. A session update, an extension event, or a
/// login end is dropped. `session/load` sends the saved events again, and `catalog/list` gives the state of a login.
#[derive(Default)]
struct ActiveClient {
    state: RefCell<ClientState>,
}

/// The writer and the pending requests of the active client.
#[derive(Default)]
struct ClientState {
    writer: Option<Writer>,
    /// The sender of the answer of each waiting request, by its id.
    pending: HashMap<i64, oneshot::Sender<Answer>>,
    /// The id of the last request. The ids go on across clients, so a late answer never names a new request.
    last_request: i64,
}

impl ActiveClient {
    fn attach(&self, writer: Writer) {
        self.state.borrow_mut().writer = Some(writer);
    }

    /// Forget the writer, and fail each waiting request: the drop of its sender fails its receiver.
    fn detach(&self) {
        let mut state = self.state.borrow_mut();
        state.writer = None;
        state.pending.clear();
    }

    /// Give `response` to its waiting request. A late answer after a cancel, or an unknown id, gets no response.
    fn answer(&self, response: Response) {
        let Some(RequestId::Number(id)) = response.id else {
            return;
        };
        let Some(sender) = self.state.borrow_mut().pending.remove(&id) else {
            return;
        };
        let answer = match response.outcome {
            ResponseOutcome::Result(value) => Ok(value),
            ResponseOutcome::Error(error) => Err(error),
        };
        // The plugin stopped waiting, and its cancel comes next.
        _ = sender.send(answer);
    }
}

impl Observer for ActiveClient {
    fn notify(&self, notification: ServerNotification) {
        let writer = self.state.borrow_mut().writer.clone();
        match (writer, notification) {
            (Some(writer), notification) => writer.send(&Notification {
                jsonrpc: JsonRpc::V2,
                message: notification,
            }),
            (None, ServerNotification::Notice(notice)) => warn(&format!("{}: {}", notice.source, notice.text)),
            (
                None,
                ServerNotification::SessionUpdate(_)
                | ServerNotification::ExtensionEvent(_)
                | ServerNotification::ExtensionCancel(_)
                | ServerNotification::LoginFinished(_)
                | ServerNotification::McpLoginFinished(_),
            ) => {}
        }
    }

    fn request(&self, params: ExtensionRequestParams) -> Option<(i64, oneshot::Receiver<Answer>)> {
        let mut state = self.state.borrow_mut();
        let writer = state.writer.clone()?;
        state.last_request += 1;
        let id = state.last_request;
        let (sender, receiver) = oneshot::channel();
        state.pending.insert(id, sender);
        writer.send(&Request {
            jsonrpc: JsonRpc::V2,
            id: RequestId::Number(id),
            call: ServerRequest::ExtensionRequest(params),
        });
        Some((id, receiver))
    }

    fn cancel_request(&self, id: i64) {
        let mut state = self.state.borrow_mut();
        if state.pending.remove(&id).is_none() {
            return;
        }
        if let Some(writer) = &state.writer {
            writer.send(&Notification {
                jsonrpc: JsonRpc::V2,
                message: ServerNotification::ExtensionCancel(ExtensionCancelParams {
                    request_id: RequestId::Number(id),
                }),
            });
        }
    }
}

/// Writes the messages to the client, one per line, from a bounded queue. The connection ends when the task ends: the
/// output broke, or an abort stopped it.
#[derive(Clone)]
struct Writer {
    sender: mpsc::Sender<String>,
    task: AbortHandle,
}

impl Writer {
    /// Start the task that writes to `output`.
    fn start(mut output: impl AsyncWrite + Unpin + 'static) -> (Writer, JoinHandle<()>) {
        let (sender, mut receiver) = mpsc::channel::<String>(OUTGOING_LIMIT);
        let task = tokio::task::spawn_local(async move {
            let mut batch = Vec::new();
            while let Some(mut line) = receiver.recv().await {
                batch.clear();
                // Each write and flush of stdout is a task on another thread, so one write takes the lines that queued
                // meanwhile. The size bound keeps the buffer small and the queue limit meaningful.
                loop {
                    batch.extend_from_slice(line.as_bytes());
                    batch.push(b'\n');
                    if batch.len() >= BATCH_BYTES {
                        break;
                    }
                    let Ok(next) = receiver.try_recv() else { break };
                    line = next;
                }
                let written = async {
                    output.write_all(&batch).await?;
                    output.flush().await
                };
                if let Err(error) = written.await {
                    warn(&format!("the output broke: {error}"));
                    return;
                }
            }
        });
        let writer = Writer {
            sender,
            task: task.abort_handle(),
        };
        (writer, task)
    }

    fn respond(&self, id: Option<RequestId>, result: Result<ServerResult, ResponseError>) {
        let json = result.and_then(|result| {
            serde_json::to_value(result).map_err(|error| error_with(ResponseError::INTERNAL_ERROR, &error.to_string()))
        });
        let outcome = match json {
            Ok(value) => ResponseOutcome::Result(value),
            Err(error) => ResponseOutcome::Error(error),
        };
        self.send(&Response {
            jsonrpc: JsonRpc::V2,
            id,
            outcome,
        });
    }

    /// Queue `message` as one line. A full queue ends the connection, because the client fell behind and a write can
    /// block forever.
    fn send(&self, message: &impl Serialize) {
        let line = match serde_json::to_string(message) {
            Ok(line) => line,
            Err(error) => {
                warn(&format!("a message does not write as JSON: {error}"));
                return;
            }
        };
        if self.sender.try_send(line).is_err() {
            self.task.abort();
        }
    }
}

fn error_with(code: i32, message: &str) -> ResponseError {
    ResponseError {
        code,
        message: message.to_owned(),
        data: None,
    }
}

/// The response error of a refusal or a failure of the app.
fn response_error(error: &AppError) -> ResponseError {
    let code = match error {
        AppError::NotOpen(_) => ResponseError::SESSION_NOT_FOUND,
        AppError::Invalid(_) => ResponseError::INVALID_PARAMS,
        AppError::Open(_) => ResponseError::SESSION_OPEN,
        AppError::Busy | AppError::TurnRuns => ResponseError::TURN_ACTIVE,
        AppError::Changing(_) | AppError::Reloading => ResponseError::TRY_AGAIN,
        AppError::Stopped => ResponseError::STOPPING,
        AppError::NoJob(_) => ResponseError::JOB_NOT_FOUND,
        AppError::NoInteraction(_) => ResponseError::INTERACTION_NOT_FOUND,
        AppError::NoLogin(_) => ResponseError::LOGIN_NOT_FOUND,
        AppError::NoBlob => ResponseError::BLOB_NOT_FOUND,
        AppError::Store(error) => match error {
            StoreError::NotFound => ResponseError::SESSION_NOT_FOUND,
            StoreError::Owned => ResponseError::SESSION_OWNED,
            StoreError::NotACompletedTurn | StoreError::InputNotPending(_) => ResponseError::INVALID_PARAMS,
            StoreError::Failed(_) => ResponseError::INTERNAL_ERROR,
        },
        AppError::Internal(_) => ResponseError::INTERNAL_ERROR,
    };
    error_with(code, &chain_text(error))
}
