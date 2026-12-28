//! `yuke --rpc`: the protocol server. Each line is one JSON-RPC message. One process serves many sessions.
//!
//! Plain `--rpc` serves one client on stdin and stdout. The end of stdin ends the server. `--rpc --listen` serves the
//! clients of a Unix socket, many at a time. A turn and its jobs outlive their client. `--rpc --connect` joins stdin and
//! stdout to such a socket.
//!
//! The requests of one client for one session run in their order, and so do its logins and its plugin requests. The
//! others run at the same time, so a slow request holds up no other session and no other client.

mod hub;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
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
use tokio::task::{AbortHandle, JoinHandle, JoinSet};
use yuke_agent::{EventPage, StoreError};
use yuke_protocol::{
    ClientNotification, ClientRequest, EmptyParams, EmptyResult, GetBlobResult, Implementation, InitializeParams,
    InitializeResult, Input, InputKind, InputResult, InputSource, InstanceId, JsonRpc, ListEventsResult,
    ListJobsResult, ListMcpServersResult, LoadHistory, Notification, PROTOCOL_VERSION, RemoveInputResult, Request,
    RequestId, Response, ResponseError, ResponseOutcome, ServerResult, SessionId, SessionResult,
};

use self::hub::{ClientId, Hub, Outlet};
use crate::app::{App, AppError, Machine, RunMode, SessionService, Shared, TokioTimer, open_store, warn};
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
    /// The clients of a Unix socket.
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
        // A check by a connection would be a client of that server.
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

/// Serve `clients` until `shutdown` comes, or until the one client ends. The clients that are connected at the end get
/// the updates of the shutdown, and each has `drain_limit` to read its last messages.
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
    let hub = Rc::new(Hub::default());
    // The one client connects before the start, so it gets the notices of the start.
    let (only, socket) = match clients {
        Clients::One(stream) => (Some(Connection::open(stream, &hub)), None),
        Clients::Socket(socket) => (None, Some(socket)),
    };
    let observer = Rc::new(Outlet(Rc::clone(&hub)));
    let started = async {
        let store = open_store(&machine.paths.data).await?;
        App::start(machine, RunMode::Server, observer, store, Rc::new(TokioTimer)).await
    };
    let app = match started.await {
        Ok(app) => app,
        Err(error) => {
            hub.disconnect_all(drain_limit).await;
            return Err(error);
        }
    };
    hub.set_sessions(app.sessions());
    let server = Rc::new(Server {
        sessions: Rc::clone(app.sessions()),
        shared: Rc::clone(app.shared()),
        app: tokio::sync::Mutex::new(Some(app)),
        hub: Rc::clone(&hub),
        instance_id: InstanceId::generate(),
        stopping: Cell::new(false),
    });
    let running = Rc::new(Running::default());
    // The drop of the set ends each reader, and the end of the readers ends the requests.
    let mut readers = JoinSet::new();
    if let Some(connection) = only {
        readers.spawn_local(read(connection, Rc::clone(&server), Rc::clone(&running)));
    }
    tokio::pin!(shutdown);
    let mut failure = None;
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            stream = accept(socket.as_ref()) => match stream {
                Ok(stream) => {
                    let connection = Connection::open(stream, &hub);
                    readers.spawn_local(read(connection, Rc::clone(&server), Rc::clone(&running)));
                }
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            },
            Some(ended) = readers.join_next() => match ended {
                Ok(client) if socket.is_some() => {
                    let hub = Rc::clone(&hub);
                    tokio::task::spawn_local(async move { hub.disconnect(client, drain_limit).await });
                }
                // The one client still reads the updates of the shutdown.
                Ok(_) => break,
                Err(error) => warn(&format!("a connection failed: {error}")),
            },
        }
    }
    // No client comes during the shutdown. The connected ones can still answer a plugin that a running request waits for.
    drop(socket);
    server.stopping.set(true);
    running.wait().await;
    if let Some(app) = server.app.lock().await.take() {
        app.shutdown().await;
    }
    drop(readers);
    hub.disconnect_all(drain_limit).await;
    failure.map_or(Ok(()), Err)
}

/// Handle each line of `connection` until its end, and give its client. The client answers no request after it.
async fn read(mut connection: Connection, server: Rc<Server>, running: Rc<Running>) -> ClientId {
    loop {
        let line = tokio::select! {
            line = connection.lines.next_line() => line,
            () = connection.writer.sender.closed() => break,
        };
        match line {
            Ok(Some(line)) => server.handle(&mut connection, &running, &line),
            Ok(None) => break,
            Err(error) => {
                warn(&format!("the input broke: {error}"));
                break;
            }
        }
    }
    server.hub.release(connection.client);
    connection.client
}

/// The requests that run now. The methods of the app are not cancel safe, so the shutdown waits for them.
#[derive(Default)]
struct Running(RefCell<JoinSet<()>>);

impl Running {
    fn start(&self, request: impl Future<Output = ()> + 'static) {
        let mut tasks = self.0.borrow_mut();
        while let Some(ended) = tasks.try_join_next() {
            report(ended);
        }
        tasks.spawn_local(request);
    }

    /// Wait until no request runs.
    async fn wait(&self) {
        while let Some(ended) = std::future::poll_fn(|context| self.0.borrow_mut().poll_join_next(context)).await {
            report(ended);
        }
    }
}

/// Warn about a request that panicked.
fn report(ended: Result<(), tokio::task::JoinError>) {
    if let Err(error) = ended {
        warn(&format!("a request failed: {error}"));
    }
}

/// The next client of `socket`. With no socket, it never comes.
async fn accept(socket: Option<&Socket>) -> Result<Stream, String> {
    match socket {
        Some(socket) => socket.accept().await,
        None => std::future::pending().await,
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
    sessions: Rc<SessionService>,
    shared: Rc<Shared>,
    /// A reload changes the app, and the shutdown takes it.
    app: tokio::sync::Mutex<Option<App>>,
    hub: Rc<Hub>,
    instance_id: InstanceId,
    /// The shutdown started, so each new request fails.
    stopping: Cell<bool>,
}

impl Server {
    /// Start what one line of `connection` asks. A request gets a response. A notification, and an answer to a request
    /// of a plugin, get none.
    fn handle(self: &Rc<Self>, connection: &mut Connection, running: &Running, line: &str) {
        let refuse = |id, code, message: &str| connection.writer.respond(id, Err(error_with(code, message)));
        let value: serde_json::Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(error) => {
                let message = format!("the message is no JSON: {error}");
                return refuse(None, ResponseError::PARSE_ERROR, &message);
            }
        };
        if !value.is_object() {
            let message = "the message is no JSON object: the protocol has no batches";
            return refuse(None, ResponseError::INVALID_REQUEST, message);
        }
        if value.get("id").is_none() {
            match serde_json::from_value::<Notification<ClientNotification>>(value) {
                // The shutdown ends each turn itself.
                Ok(_) if self.stopping.get() => {}
                Ok(notification) => self.notified(connection, running, notification.message),
                Err(error) => warn(&format!("a notification does not read: {error}")),
            }
            return;
        }
        if value.get("method").is_none() && (value.get("result").is_some() || value.get("error").is_some()) {
            match serde_json::from_value::<Response>(value) {
                Ok(response) => self.hub.answer(connection.client, response),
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
            Err(error) => return refuse(id, code, &error.to_string()),
        };
        if self.stopping.get() {
            return connection.writer.respond(id, Err(response_error(&AppError::Stopped)));
        }
        match request.call {
            ClientRequest::Initialize(params) => {
                let result = self.initialize(connection.client, params);
                connection.initialized |= result.is_ok();
                connection.writer.respond(id, result);
            }
            _ if !connection.initialized => {
                refuse(id, ResponseError::NOT_INITIALIZED, "send initialize first");
            }
            // A plugin sets no limit on the end of its job. The shutdown stops the job, so it must not wait for this.
            ClientRequest::StopJob(params) => {
                let (sessions, writer) = (Rc::clone(&self.sessions), connection.writer.clone());
                tokio::task::spawn_local(async move {
                    let stopped = sessions.stop_job(params.session_id, &params.job_id).await;
                    let answer = stopped
                        .map(|()| ServerResult::StopJob(EmptyResult {}))
                        .map_err(|error| response_error(&error));
                    writer.respond(id, answer);
                });
            }
            call => {
                let turn = lane_of(&call).map(|lane| connection.lanes.enter(lane));
                let (server, client, writer) = (Rc::clone(self), connection.client, connection.writer.clone());
                running.start(async move {
                    let _turn = match turn {
                        Some(turn) => Some(turn.wait().await),
                        None => None,
                    };
                    let result = server.dispatch(client, call).await;
                    writer.respond(id, result.map_err(|error| response_error(&error)));
                });
            }
        }
    }

    /// Do what `notification` asks after the earlier requests of `connection` for its session.
    fn notified(&self, connection: &mut Connection, running: &Running, notification: ClientNotification) {
        let (ClientNotification::Cancel(params) | ClientNotification::Background(params)) = &notification;
        let turn = connection.lanes.enter(Lane::Session(params.session_id));
        let sessions = Rc::clone(&self.sessions);
        running.start(async move {
            let _turn = turn.wait().await;
            match notification {
                ClientNotification::Cancel(params) => sessions.cancel(params.session_id),
                ClientNotification::Background(params) => sessions.background(params.session_id),
            }
        });
    }

    fn initialize(&self, client: ClientId, params: InitializeParams) -> Result<ServerResult, ResponseError> {
        self.hub
            .serve_extensions(client, params.extensions)
            .map_err(|extension| {
                let message = format!("another client answers the requests of the plugin {extension}");
                error_with(ResponseError::EXTENSION_OWNED, &message)
            })?;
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

    /// Do what `call` of `client` asks of the app, and answer its result.
    #[expect(clippy::too_many_lines, reason = "one short arm per method of the protocol")]
    async fn dispatch(&self, client: ClientId, call: ClientRequest) -> Result<ServerResult, AppError> {
        let (sessions, shared) = (&self.sessions, &self.shared);
        match call {
            ClientRequest::Initialize(_) | ClientRequest::StopJob(_) => {
                unreachable!("`handle` answers this request")
            }
            ClientRequest::NewSession(params) => {
                let session_id = sessions.create(params.settings, params.parent).await?;
                self.hub.hold(client, session_id)?;
                Ok(ServerResult::NewSession(SessionResult { session_id }))
            }
            ClientRequest::ForkSession(params) => {
                let session_id = sessions.fork(params.session_id, params.through).await?;
                self.hub.hold(client, session_id)?;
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
                self.hub.load(client, params.session_id, page).await?;
                Ok(ServerResult::LoadSession(EmptyResult {}))
            }
            ClientRequest::UnsubscribeSession(params) => {
                self.hub.unsubscribe(client, params.session_id);
                Ok(ServerResult::UnsubscribeSession(EmptyResult {}))
            }
            ClientRequest::ListEvents(params) => Ok(ServerResult::ListEvents(ListEventsResult {
                events: sessions
                    .events_before(params.session_id, params.before, params.limit as usize)
                    .await?,
            })),
            ClientRequest::CloseSession(params) => {
                sessions.close(params.session_id).await?;
                Ok(ServerResult::CloseSession(EmptyResult {}))
            }
            ClientRequest::ListSessions(params) => Ok(ServerResult::ListSessions(sessions.list(params).await?)),
            ClientRequest::GetSession(params) => Ok(ServerResult::GetSession(sessions.get(params.session_id).await?)),
            ClientRequest::Login(params) => Ok(ServerResult::Login(shared.login(params.provider).await?.0)),
            ClientRequest::CancelLogin(params) => {
                shared.cancel_login(params.login_id)?;
                Ok(ServerResult::CancelLogin(EmptyResult {}))
            }
            ClientRequest::Logout(params) => {
                shared.logout(&params.provider).await?;
                Ok(ServerResult::Logout(EmptyResult {}))
            }
            ClientRequest::SetApiKey(params) => {
                shared.set_api_key(&params.provider, params.api_key).await?;
                Ok(ServerResult::SetApiKey(EmptyResult {}))
            }
            ClientRequest::ListCatalog(params) => Ok(ServerResult::ListCatalog(shared.catalog(params.all).await?)),
            ClientRequest::RemoveSession(params) => {
                sessions.remove(params.session_id).await?;
                Ok(ServerResult::RemoveSession(EmptyResult {}))
            }
            ClientRequest::ListJobs(params) => Ok(ServerResult::ListJobs(ListJobsResult {
                jobs: sessions.jobs(params.session_id)?,
            })),
            ClientRequest::Input(params) => {
                let input = Input::new(InputSource::User, InputKind::Message, params.content);
                let input = match params.model_content {
                    Some(model_content) => input.and_then(|input| input.with_model_content(model_content)),
                    None => input,
                }
                .map_err(|error| AppError::Invalid(chain_text(&error)))?;
                Ok(ServerResult::Input(InputResult {
                    input_id: sessions.input(params.session_id, input).await?,
                }))
            }
            ClientRequest::ListMcpServers(params) => Ok(ServerResult::ListMcpServers(ListMcpServersResult {
                servers: sessions.mcp_servers(params.session_id)?,
            })),
            // The discovery of the OAuth metadata makes this future large.
            ClientRequest::McpLogin(params) => Ok(ServerResult::McpLogin(
                Box::pin(sessions.mcp_login(params.session_id, &params.server)).await?.0,
            )),
            ClientRequest::McpCompleteLogin(params) => {
                shared.complete_mcp_login(params.login_id, &params.redirect_url)?;
                Ok(ServerResult::McpCompleteLogin(EmptyResult {}))
            }
            ClientRequest::McpCancelLogin(params) => {
                shared.cancel_mcp_login(params.login_id)?;
                Ok(ServerResult::McpCancelLogin(EmptyResult {}))
            }
            ClientRequest::McpLogout(params) => {
                sessions.mcp_logout(params.session_id, &params.server).await?;
                Ok(ServerResult::McpLogout(EmptyResult {}))
            }
            ClientRequest::InteractionRespond(params) => {
                sessions.respond(params.session_id, params.interaction_id, params.response)?;
                Ok(ServerResult::InteractionRespond(EmptyResult {}))
            }
            ClientRequest::RemoveInput(params) => Ok(ServerResult::RemoveInput(RemoveInputResult {
                removed: sessions.remove_input(params.session_id, params.input_id).await?,
            })),
            ClientRequest::SetSettings(params) => {
                sessions.set_settings(params.session_id, params.settings).await?;
                Ok(ServerResult::SetSettings(EmptyResult {}))
            }
            ClientRequest::RenameSession(params) => {
                sessions.rename(params.session_id, params.title).await?;
                Ok(ServerResult::RenameSession(EmptyResult {}))
            }
            ClientRequest::UpdateCredential(params) => {
                shared.update_credential(params)?;
                Ok(ServerResult::UpdateCredential(EmptyResult {}))
            }
            ClientRequest::ListPlugins(EmptyParams {}) => Ok(ServerResult::ListPlugins(shared.list_plugins()?)),
            ClientRequest::SyncPlugins(EmptyParams {}) => Ok(ServerResult::SyncPlugins(shared.sync_plugins().await?)),
            ClientRequest::CheckPlugins(params) => Ok(ServerResult::CheckPlugins(shared.check_plugins(params).await?)),
            ClientRequest::ApplyPlugins(params) => {
                shared.apply_plugins(params).await?;
                Ok(ServerResult::ApplyPlugins(EmptyResult {}))
            }
            ClientRequest::FindPlugins(params) => Ok(ServerResult::FindPlugins(shared.find_plugins(params).await?)),
            ClientRequest::AddPlugins(params) => Ok(ServerResult::AddPlugins(shared.add_plugins(params).await?)),
            ClientRequest::RemovePlugin(params) => {
                shared.remove_plugin(params).await?;
                Ok(ServerResult::RemovePlugin(EmptyResult {}))
            }
            ClientRequest::ReloadProfile(EmptyParams {}) => {
                let mut app = self.app.lock().await;
                app.as_mut().ok_or(AppError::Stopped)?.reload().await?;
                Ok(ServerResult::ReloadProfile(EmptyResult {}))
            }
            ClientRequest::PutBlob(params) => Ok(ServerResult::PutBlob(
                sessions.put_blob(params.session_id, params.data).await?,
            )),
            ClientRequest::GetBlob(params) => Ok(ServerResult::GetBlob(GetBlobResult {
                data: sessions.read_blob(params.session_id, params.blob).await?,
            })),
        }
    }
}

/// What the requests of one client share when they run in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Lane {
    Session(SessionId),
    /// The stored credentials. A logout ends a login only after its start.
    Logins,
    /// The files of the profile. A reload reads what the plugin requests before it wrote.
    Profile,
}

/// The lane of `call`, or `None` for a request that needs no order.
fn lane_of(call: &ClientRequest) -> Option<Lane> {
    let session = match call {
        ClientRequest::Login(_)
        | ClientRequest::Logout(_)
        | ClientRequest::SetApiKey(_)
        | ClientRequest::McpLogin(_)
        | ClientRequest::McpLogout(_) => return Some(Lane::Logins),
        ClientRequest::ListPlugins(_)
        | ClientRequest::SyncPlugins(_)
        | ClientRequest::CheckPlugins(_)
        | ClientRequest::ApplyPlugins(_)
        | ClientRequest::FindPlugins(_)
        | ClientRequest::AddPlugins(_)
        | ClientRequest::RemovePlugin(_)
        | ClientRequest::ReloadProfile(_) => return Some(Lane::Profile),
        ClientRequest::NewSession(params) => params.parent?,
        ClientRequest::ForkSession(params) => params.session_id,
        ClientRequest::LoadSession(params) => params.session_id,
        ClientRequest::ListEvents(params) => params.session_id,
        ClientRequest::UnsubscribeSession(params)
        | ClientRequest::CloseSession(params)
        | ClientRequest::ListJobs(params)
        | ClientRequest::ListMcpServers(params) => params.session_id,
        ClientRequest::Input(params) => params.session_id,
        ClientRequest::RemoveInput(params) => params.session_id,
        ClientRequest::SetSettings(params) => params.session_id,
        ClientRequest::RenameSession(params) => params.session_id,
        ClientRequest::GetSession(params) => params.session_id,
        ClientRequest::RemoveSession(params) => params.session_id,
        ClientRequest::PutBlob(params) => params.session_id,
        ClientRequest::GetBlob(params) => params.session_id,
        ClientRequest::Initialize(_)
        | ClientRequest::StopJob(_)
        | ClientRequest::ListSessions(_)
        | ClientRequest::ListCatalog(_)
        | ClientRequest::UpdateCredential(_)
        | ClientRequest::InteractionRespond(_)
        | ClientRequest::McpCompleteLogin(_)
        | ClientRequest::McpCancelLogin(_)
        | ClientRequest::CancelLogin(_) => return None,
    };
    Some(Lane::Session(session))
}

/// The order of the requests of one client: the end of the last request of each lane.
#[derive(Default)]
struct Lanes(HashMap<Lane, oneshot::Receiver<()>>);

/// The place of one request in its lane. Its drop lets the next request run.
struct Turn {
    before: Option<oneshot::Receiver<()>>,
    _done: oneshot::Sender<()>,
}

impl Lanes {
    /// Take the place after the last request of `lane`.
    fn enter(&mut self, lane: Lane) -> Turn {
        // A closed channel belongs to a request that ended, so the lanes hold only the running ones.
        self.0
            .retain(|_, last| matches!(last.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
        let (done, last) = oneshot::channel();
        Turn {
            before: self.0.insert(lane, last),
            _done: done,
        }
    }
}

impl Turn {
    /// Wait for the end of the request before.
    async fn wait(mut self) -> Turn {
        if let Some(before) = self.before.take() {
            // The sender only drops, so the end of the wait is always an error.
            _ = before.await;
        }
        self
    }
}

/// The input of one client, and the writer of its output.
struct Connection {
    client: ClientId,
    lines: Lines<BufReader<Box<dyn AsyncRead + Unpin>>>,
    writer: Writer,
    lanes: Lanes,
    initialized: bool,
}

impl Connection {
    /// Start writing to the output of `stream`, and add its client to `hub`.
    fn open(stream: Stream, hub: &Hub) -> Connection {
        let (writer, written) = Writer::start(stream.output);
        Connection {
            client: hub.connect(writer.clone(), written),
            lines: BufReader::new(stream.input).lines(),
            writer,
            lanes: Lanes::default(),
            initialized: false,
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
