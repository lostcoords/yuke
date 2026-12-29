//! `yuke --rpc`: the protocol server. Each line is one JSON-RPC message. One process serves many sessions.
//!
//! Plain `--rpc` serves one client on stdin and stdout. The end of stdin ends the server. `--rpc --listen` serves the
//! clients of a Unix socket, many at a time. A turn and its jobs outlive their client. `--rpc --connect` joins stdin and
//! stdout to such a socket.
//!
//! The requests of one client for one session run in their order, and so do its logins and its plugin requests. The
//! others run at the same time, so a slow request holds up no other session and no other client.

mod client;
mod hub;
pub(crate) mod local;
mod mirror;
pub(crate) mod remote;
#[cfg(test)]
mod tests;
mod wire;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::future::Future;
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use yuke_agent::{EventPage, StoreError};
use yuke_protocol::{
    ClientNotification, ClientRequest, EmptyParams, EmptyResult, ExtensionResult, GetBlobResult, Implementation,
    InitializeResult, Input, InputKind, InputResult, InputSource, InstanceId, ListEventsResult, ListJobsResult,
    ListMcpServersResult, LoadHistory, PROTOCOL_VERSION, RemoveInputResult, RequestId, ResponseError, ServerResult,
    SessionId, SessionResult,
};

use self::hub::{ClientId, Hub};
use self::wire::{ClientMessage, Unread, Writer};
use crate::app::{App, AppError, Machine, Observer, RunMode, SessionService, Shared, TokioTimer, open_store, warn};
use yuke_engine::{CancellationToken, DropGuard, chain_text};

/// The most requests of one client that run or wait for their turn. The server reads no more of its lines until one ends.
/// An answer to a plugin waits behind them too, so the limit is far above what a client sends at once.
const REQUEST_LIMIT: usize = 1024;

/// The wait after a client that the socket could not accept, for example with too many open files.
const ACCEPT_WAIT: Duration = Duration::from_secs(1);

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
/// the updates of the shutdown, and each has `drain_limit` to read its last messages. A plugin load or a reload has the
/// same limit after the input of the one client ended, so its last requests still get their answers.
///
/// # Errors
///
/// Returns a text for the user when the server cannot start.
pub(crate) async fn serve(
    machine: Machine,
    drain_limit: Duration,
    clients: Clients,
    shutdown: impl Future<Output = ()>,
) -> Result<(), String> {
    let hub = Hub::new();
    // The one client connects before the start, so it gets the notices of the start.
    let (mut only, socket) = match clients {
        Clients::One(stream) => (Some(Connection::open(stream, &hub, true)), None),
        Clients::Socket(socket) => (None, Some(socket)),
    };
    let observer = Rc::clone(&hub) as Rc<dyn Observer>;
    let started = async {
        let store = open_store(&machine.paths.data).await?;
        App::prepare(machine, RunMode::Server, observer, store, Rc::new(TokioTimer)).await
    };
    let (app, plugins) = match started.await {
        Ok(started) => started,
        Err(error) => {
            hub.disconnect_all(drain_limit).await;
            return Err(error);
        }
    };
    tokio::pin!(shutdown);
    let input_end = async {
        let Some(connection) = &mut only else {
            return std::future::pending().await;
        };
        connection.read_ahead().await;
        tokio::time::sleep(drain_limit).await;
    };
    let stop = async {
        tokio::select! {
            () = &mut shutdown => {}
            () = input_end => {}
        }
    };
    let stopped = app.load_plugins(plugins, stop).await.is_some();
    hub.set_sessions(app.sessions());
    let server = Rc::new(Server {
        sessions: Rc::clone(app.sessions()),
        shared: Rc::clone(app.shared()),
        app: Rc::clone(&app),
        hub: Rc::clone(&hub),
        instance_id: InstanceId::generate(),
        stopping: Cell::new(stopped),
    });
    let running = Rc::new(Running::default());
    // The drop of the set ends each reader, and the end of the readers ends the requests.
    let mut readers = JoinSet::new();
    if !stopped {
        serve_clients(
            &server,
            &running,
            &mut readers,
            only,
            socket.as_ref(),
            drain_limit,
            shutdown,
        )
        .await;
    } else if let Some(mut connection) = only {
        // Each request that came during the load gets an error.
        server.handle_early(&mut connection, &running);
    }
    // No client comes during the shutdown. The connected ones can still answer a plugin that a running request waits for.
    drop(socket);
    server.stopping.set(true);
    // A reload that hangs holds the requests that wait for it.
    app.end_reload();
    running.wait().await;
    app.shutdown().await;
    drop(readers);
    hub.disconnect_all(drain_limit).await;
    Ok(())
}

/// Read the client `only` and each client of `socket` with a task of `readers`, until `shutdown` comes, or until `only`
/// ends.
async fn serve_clients(
    server: &Rc<Server>,
    running: &Rc<Running>,
    readers: &mut JoinSet<ClientId>,
    only: Option<Connection>,
    socket: Option<&Socket>,
    drain_limit: Duration,
    mut shutdown: Pin<&mut impl Future<Output = ()>>,
) {
    if let Some(connection) = only {
        readers.spawn_local(read(
            connection,
            Rc::clone(server),
            Rc::clone(running),
            Some(drain_limit),
        ));
    }
    let mut accept_after = None;
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            stream = accept(socket, accept_after) => {
                accept_after = None;
                match stream {
                    Ok(stream) => {
                        let connection = Connection::open(stream, &server.hub, false);
                        readers.spawn_local(read(connection, Rc::clone(server), Rc::clone(running), None));
                    }
                    // The connected clients go on, and the cause can pass.
                    Err(error) => {
                        warn(&format!("a client could not connect: {error}"));
                        accept_after = Some(tokio::time::Instant::now() + ACCEPT_WAIT);
                    }
                }
            },
            Some(ended) = readers.join_next() => match ended {
                Ok(client) if socket.is_some() => {
                    let hub = Rc::clone(&server.hub);
                    tokio::task::spawn_local(async move { hub.disconnect(client, drain_limit).await });
                }
                // The one client still reads the updates of the shutdown.
                Ok(_) => break,
                Err(error) => {
                    warn(&format!("a connection failed: {error}"));
                    if socket.is_none() {
                        break;
                    }
                }
            },
        }
    }
}

/// Handle each line of `connection` until its end, and give its client. The client answers no plugin after its input
/// ended, but it can still read, so its requests end first. With `reload_limit`, a reload has this time after the end of
/// the input, because the end of this client ends the server.
async fn read(
    mut connection: Connection,
    server: Rc<Server>,
    running: Rc<Running>,
    reload_limit: Option<Duration>,
) -> ClientId {
    server.handle_early(&mut connection, &running);
    while !connection.input_ended {
        let message = tokio::select! {
            message = async {
                connection.in_flight.fall_below(REQUEST_LIMIT).await;
                connection.source.next().await
            } => message,
            () = connection.writer.closed() => break,
        };
        match message {
            Some(message) => server.handle(&mut connection, &running, message),
            None => break,
        }
    }
    server.hub.release(connection.client);
    // A plugin and a turn have no limit, so the end of the input cancels each request that waits for one.
    connection.calls.borrow_mut().retain(|_, call| !call.unlimited);
    let requests_end = async || {
        tokio::select! {
            () = connection.in_flight.fall_below(1) => {}
            () = connection.writer.closed() => {}
        }
    };
    if let Some(limit) = reload_limit
        && tokio::time::timeout(limit, requests_end()).await.is_err()
    {
        server.app.end_reload();
    }
    requests_end().await;
    connection.client
}

/// The count of the requests of one client that run or wait for their turn.
#[derive(Clone, Default)]
struct InFlight(Rc<watch::Sender<usize>>);

impl InFlight {
    /// Count one request until the drop of the result.
    fn enter(&self) -> InFlightRequest {
        self.0.send_modify(|count| *count += 1);
        InFlightRequest(self.clone())
    }

    /// Wait until fewer than `limit` requests count.
    async fn fall_below(&self, limit: usize) {
        // `self` holds the sender, so the wait never fails.
        _ = self.0.subscribe().wait_for(|count| *count < limit).await;
    }
}

/// One request of [`InFlight`].
struct InFlightRequest(InFlight);

impl Drop for InFlightRequest {
    fn drop(&mut self) {
        self.0.0.send_modify(|count| *count -= 1);
    }
}

/// The answer that a request owes its client. A request that ends without one, as after a panic, answers an error.
struct Reply {
    writer: Writer,
    id: Option<RequestId>,
}

impl Reply {
    fn new(writer: &Writer, id: RequestId) -> Reply {
        Reply {
            writer: writer.clone(),
            id: Some(id),
        }
    }

    fn send(mut self, result: Result<ServerResult, AppError>) {
        if let Some(id) = self.id.take() {
            self.writer
                .respond(Some(id), result.map_err(|error| response_error(&error)));
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let error = error_with(ResponseError::INTERNAL_ERROR, "the request failed without an answer");
            self.writer.respond(Some(id), Err(error));
        }
    }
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

/// The next client of `socket`, not before `after`. With no socket, it never comes.
async fn accept(socket: Option<&Socket>, after: Option<tokio::time::Instant>) -> Result<Stream, String> {
    let Some(socket) = socket else {
        return std::future::pending().await;
    };
    if let Some(after) = after {
        tokio::time::sleep_until(after).await;
    }
    socket.accept().await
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
    app: Rc<App>,
    hub: Rc<Hub>,
    instance_id: InstanceId,
    /// The shutdown started, so each new request fails.
    stopping: Cell<bool>,
}

impl Server {
    /// Start what each message of [`Connection::read_ahead`] asks.
    fn handle_early(self: &Rc<Self>, connection: &mut Connection, running: &Running) {
        for message in std::mem::take(&mut connection.early) {
            self.handle(connection, running, message);
        }
    }

    /// Start what one message of `connection` asks. A request gets a response. A notification, and an answer to a request
    /// of a plugin, get none.
    fn handle(self: &Rc<Self>, connection: &mut Connection, running: &Running, message: Result<ClientMessage, Unread>) {
        match message {
            Ok(ClientMessage::Request(id, call)) => self.requested(connection, running, id, call),
            // The shutdown ends each turn itself.
            Ok(ClientMessage::Notification(_)) if self.stopping.get() => {}
            Ok(ClientMessage::Notification(notification)) => self.notified(connection, running, notification),
            Ok(ClientMessage::Response(response)) => self.hub.answer(connection.client, response),
            Err(Unread::Request(id, error)) => connection.writer.respond(id, Err(error)),
            Err(Unread::Other(text)) => warn(&text),
        }
    }

    /// Start the request `call` of `connection`.
    fn requested(self: &Rc<Self>, connection: &mut Connection, running: &Running, id: RequestId, call: ClientRequest) {
        let reply = Reply::new(&connection.writer, id.clone());
        if self.stopping.get() {
            return reply.send(Err(AppError::Stopped));
        }
        match call {
            ClientRequest::Initialize(_) => {
                connection.initialized = true;
                self.hub.initialized(connection.client);
                // The server speaks one version, so it answers that one.
                reply.send(Ok(ServerResult::Initialize(InitializeResult {
                    protocol_version: PROTOCOL_VERSION,
                    agent_info: Implementation {
                        name: "yuke".to_owned(),
                        title: None,
                        version: env!("YUKE_VERSION").to_owned(),
                    },
                    instance_id: self.instance_id,
                })));
            }
            _ if !connection.initialized => reply.send(Err(AppError::NotInitialized)),
            // It takes effect at once, so the next request of the client can need it.
            ClientRequest::ServeExtensions(params) => {
                let served = self.hub.serve_extensions(connection.client, params);
                reply.send(served.map(|()| ServerResult::ServeExtensions(EmptyResult {})));
            }
            // A plugin sets no limit on its answer. The shutdown ends the plugin, so it must not wait for this.
            ClientRequest::RequestExtension(params) => {
                let sessions = Rc::clone(&self.sessions);
                let (ends, token) = connection.cancellable(id, true);
                tokio::task::spawn_local(async move {
                    let answer = sessions.request_extension(params, token).await;
                    drop(ends);
                    reply.send(answer.map(|value| ServerResult::RequestExtension(ExtensionResult(value))));
                });
            }
            // A plugin sets no limit on the end of its job. The shutdown stops the job, so it must not wait for this.
            ClientRequest::StopJob(params) => {
                let sessions = Rc::clone(&self.sessions);
                let (ends, token) = connection.cancellable(id, true);
                tokio::task::spawn_local(async move {
                    let stopped = tokio::select! {
                        stopped = sessions.stop_job(params.session_id, &params.job_id) => stopped,
                        () = token.cancelled() => Err(AppError::Cancelled),
                    };
                    drop(ends);
                    reply.send(stopped.map(|()| ServerResult::StopJob(EmptyResult {})));
                });
            }
            // A turn has no limit. The shutdown ends it, so it must not wait for this.
            ClientRequest::WaitForIdle(params) => {
                let sessions = Rc::clone(&self.sessions);
                let turn = connection.lanes.enter(Lane::Session(params.session_id));
                let (ends, token) = connection.cancellable(id, true);
                tokio::task::spawn_local(async move {
                    let idle = async {
                        // The inputs of the earlier requests count. The later requests do not wait for the turn.
                        drop(turn.wait().await);
                        sessions.idle_for_client(params.session_id).await
                    };
                    let idle = tokio::select! {
                        idle = idle => idle,
                        () = token.cancelled() => Err(AppError::Cancelled),
                    };
                    drop(ends);
                    reply.send(idle.map(|()| ServerResult::WaitForIdle(EmptyResult {})));
                });
            }
            ClientRequest::ReloadProfile(EmptyParams {}) => self.reload(connection, id, reply),
            call => {
                let turn = lane_of(&call).map(|lane| connection.lanes.enter(lane));
                // A drop of these stops the Git process, and it leaves the files whole.
                let cancel = matches!(
                    call,
                    ClientRequest::SyncPlugins(_)
                        | ClientRequest::CheckPlugins(_)
                        | ClientRequest::FindPlugins(_)
                        | ClientRequest::AddPlugins(_)
                )
                .then(|| connection.cancellable(id, false));
                let (server, client, counted) = (Rc::clone(self), connection.client, connection.in_flight.enter());
                running.start(async move {
                    let _counted = counted;
                    let work = async {
                        let _turn = match turn {
                            Some(turn) => Some(turn.wait().await),
                            None => None,
                        };
                        // A request that waited for its turn until the shutdown does not start any more.
                        if server.stopping.get() {
                            return Err(AppError::Stopped);
                        }
                        server.dispatch(client, call).await
                    };
                    let result = match cancel {
                        Some((_running, token)) => tokio::select! {
                            result = work => result,
                            () = token.cancelled() => Err(AppError::Cancelled),
                        },
                        None => work.await,
                    };
                    reply.send(result);
                });
            }
        }
    }

    /// Start the reload that the request `id` of `connection` asks for. A turn that it waits for has no limit, and the
    /// shutdown of the app ends the reload, so the shutdown must not wait for this.
    fn reload(&self, connection: &mut Connection, id: RequestId, reply: Reply) {
        let app = Rc::clone(&self.app);
        let turn = connection.lanes.enter(Lane::Profile);
        let (ends, token) = connection.cancellable(id, true);
        let counted = connection.in_flight.enter();
        tokio::task::spawn_local(async move {
            let _counted = counted;
            let turn = turn.wait().await;
            // The later plugin requests of the client do not wait for the turns of the sessions.
            let reloaded = app.reload(&token, || drop(turn)).await;
            drop(ends);
            reply.send(reloaded.map(|()| ServerResult::ReloadProfile(EmptyResult {})));
        });
    }

    /// Do what `notification` asks. One for a session comes after the earlier requests of `connection` for it.
    fn notified(&self, connection: &mut Connection, running: &Running, notification: ClientNotification) {
        let (session, act): (SessionId, fn(&SessionService, SessionId)) = match notification {
            ClientNotification::Cancel(params) => (params.session_id, SessionService::cancel),
            ClientNotification::Background(params) => (params.session_id, SessionService::background),
            ClientNotification::CancelRequest(params) => {
                drop(connection.calls.borrow_mut().remove(&params.request_id));
                return;
            }
        };
        let turn = connection.lanes.enter(Lane::Session(session));
        let (sessions, counted) = (Rc::clone(&self.sessions), connection.in_flight.enter());
        running.start(async move {
            let _counted = counted;
            let _turn = turn.wait().await;
            act(&sessions, session);
        });
    }

    /// Do what `call` of `client` asks of the app, and answer its result.
    #[expect(clippy::too_many_lines, reason = "one short arm per method of the protocol")]
    async fn dispatch(&self, client: ClientId, call: ClientRequest) -> Result<ServerResult, AppError> {
        let (sessions, shared) = (&self.sessions, &self.shared);
        match call {
            ClientRequest::Initialize(_)
            | ClientRequest::ServeExtensions(_)
            | ClientRequest::StopJob(_)
            | ClientRequest::WaitForIdle(_)
            | ClientRequest::ReloadProfile(_)
            | ClientRequest::RequestExtension(_) => {
                unreachable!("`requested` answers this request")
            }
            ClientRequest::NewSession(params) => {
                // The client gets the notices and the events of the session while it opens.
                let mut opening = None;
                let expect = |id| opening = self.hub.expect(client, id);
                let session_id = sessions.create_with(params.settings, params.parent, expect).await?;
                drop(opening);
                self.hub.hold(client, session_id)?;
                Ok(ServerResult::NewSession(SessionResult { session_id }))
            }
            ClientRequest::ForkSession(params) => {
                let mut opening = None;
                let expect = |id| opening = self.hub.expect(client, id);
                let session_id = sessions.fork_with(params.session_id, params.through, expect).await?;
                drop(opening);
                self.hub.hold(client, session_id)?;
                Ok(ServerResult::ForkSession(SessionResult { session_id }))
            }
            ClientRequest::LoadSession(params) => {
                let page = match params.history {
                    LoadHistory::Tail { limit } => EventPage::Before {
                        before: None,
                        limit: limit as usize,
                    },
                    LoadHistory::After { after } => EventPage::After(after),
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
        | ClientRequest::RemovePlugin(_) => return Some(Lane::Profile),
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
        | ClientRequest::ServeExtensions(_)
        | ClientRequest::StopJob(_)
        | ClientRequest::WaitForIdle(_)
        | ClientRequest::ReloadProfile(_)
        | ClientRequest::RequestExtension(_)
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

/// Where the messages of one client come from.
enum Source {
    /// One JSON-RPC message per line.
    Lines(Lines<BufReader<Box<dyn AsyncRead + Unpin>>>),
    /// The messages of a client in this process.
    Local(mpsc::UnboundedReceiver<ClientMessage>),
}

impl Source {
    /// The next message, or `None` after the last one.
    async fn next(&mut self) -> Option<Result<ClientMessage, Unread>> {
        match self {
            Source::Lines(lines) => match lines.next_line().await {
                Ok(line) => line.map(|line| wire::read(&line)),
                Err(error) => {
                    warn(&format!("the input broke: {error}"));
                    None
                }
            },
            Source::Local(messages) => messages.recv().await.map(Ok),
        }
    }
}

/// The input of one client, and the writer of its output.
struct Connection {
    client: ClientId,
    source: Source,
    /// The messages that [`Connection::read_ahead`] read.
    early: Vec<Result<ClientMessage, Unread>>,
    /// [`Connection::read_ahead`] read the end of the input.
    input_ended: bool,
    writer: Writer,
    lanes: Lanes,
    in_flight: InFlight,
    /// The requests that a `request/cancel` can stop now.
    calls: Calls,
    initialized: bool,
}

impl Connection {
    /// Start writing to the output of `stream`, and add its client to `hub`. An `only` client gets the messages of the
    /// server from the start. Another one gets them after its `initialize`.
    fn open(stream: Stream, hub: &Hub, only: bool) -> Connection {
        let (writer, written) = Writer::start(stream.output);
        Connection {
            client: hub.connect(writer.clone(), Some(written), only),
            source: Source::Lines(BufReader::new(stream.input).lines()),
            early: Vec::new(),
            input_ended: false,
            writer,
            lanes: Lanes::default(),
            in_flight: InFlight::default(),
            calls: Rc::default(),
            initialized: false,
        }
    }
}

impl Connection {
    /// Read the messages before the server can answer them, and keep them for [`Server::handle_early`]. It returns at the
    /// end of the input or of the output. A drop loses no message.
    async fn read_ahead(&mut self) {
        while self.early.len() < REQUEST_LIMIT {
            let message = tokio::select! {
                message = self.source.next() => message,
                () = self.writer.closed() => return,
            };
            let Some(message) = message else {
                self.input_ended = true;
                return;
            };
            self.early.push(message);
        }
        self.writer.closed().await;
    }

    /// Let a `request/cancel` cancel the token until the drop of the first result. The end of the input also cancels a
    /// request that has no limit.
    fn cancellable(&self, id: RequestId, unlimited: bool) -> (CancellableCall, CancellationToken) {
        let token = CancellationToken::new();
        let call = Call {
            _cancel: token.clone().drop_guard(),
            unlimited,
        };
        self.calls.borrow_mut().insert(id.clone(), call);
        let running = CancellableCall {
            calls: Rc::downgrade(&self.calls),
            id,
        };
        (running, token)
    }
}

/// The requests of one client that a `request/cancel` can stop, by their ids.
type Calls = Rc<RefCell<HashMap<RequestId, Call>>>;

struct Call {
    /// Its drop cancels the request.
    _cancel: DropGuard,
    /// The request can wait forever, so the end of the input cancels it.
    unlimited: bool,
}

/// A running request of [`Connection::cancellable`].
struct CancellableCall {
    calls: Weak<RefCell<HashMap<RequestId, Call>>>,
    id: RequestId,
}

impl Drop for CancellableCall {
    fn drop(&mut self) {
        if let Some(calls) = self.calls.upgrade() {
            drop(calls.borrow_mut().remove(&self.id));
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
        AppError::Busy => ResponseError::TURN_ACTIVE,
        AppError::Changing(_) | AppError::Reloading => ResponseError::TRY_AGAIN,
        AppError::Stopped => ResponseError::STOPPING,
        AppError::NoJob(_) => ResponseError::JOB_NOT_FOUND,
        AppError::NoInteraction(_) => ResponseError::INTERACTION_NOT_FOUND,
        AppError::NoLogin(_) => ResponseError::LOGIN_NOT_FOUND,
        AppError::NoBlob => ResponseError::BLOB_NOT_FOUND,
        AppError::NoExtension(_) => ResponseError::METHOD_NOT_FOUND,
        AppError::ExtensionOwned(_) => ResponseError::EXTENSION_OWNED,
        AppError::Cancelled => ResponseError::REQUEST_CANCELLED,
        AppError::NotInitialized => ResponseError::NOT_INITIALIZED,
        AppError::Extension(_) => ResponseError::EXTENSION_FAILED,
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
