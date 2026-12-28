//! The clients of the server: what each one subscribes to, which plugins it serves, and which messages it gets.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::task::{JoinHandle, JoinSet};
use yuke_agent::EventPage;
use yuke_js::{ViewEvent, ViewSink};
use yuke_protocol::{
    CancelRequestParams, EmptyParams, ExtensionEventParams, ExtensionRequestParams, ExtensionTakenParams, LiveUpdate,
    LoginFinishedParams, McpLoginFinishedParams, NoticeParams, RequestId, Response, ResponseOutcome,
    ServeExtensionsParams, ServerNotification, ServerRequest, SessionId, SessionState, SessionUpdate,
    SessionUpdateParams, StateUpdate,
};

use super::wire::{ServerMessage, Writer};
use crate::app::{Answer, AppError, Attachment, Audience, Observer, SessionService, View, warn};

/// The number of a client. The numbers go on, so no later client gets the number of an earlier one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ClientId(u64);

/// The connected clients.
///
/// - A client subscribes to each session that it creates, forks, or loads, and each open session that works for one of them.
/// - The updates of a session go to its subscribers.
/// - A notice or an event of a session goes to its subscribers, to the clients that open it now, and to the subscribers
///   of the session that it works for. No other client gets it.
/// - A notice or an event of the whole process goes to every client after its `initialize`.
/// - A notice that no client gets goes to stderr.
pub(super) struct Hub {
    /// The hub itself, for the sinks and the tasks.
    this: Weak<Hub>,
    state: RefCell<State>,
    /// The sessions of the app after its start. The first client comes before the app, so it gets the notices of the
    /// start.
    sessions: OnceCell<Weak<SessionService>>,
}

#[derive(Default)]
struct State {
    clients: BTreeMap<ClientId, Client>,
    last_client: u64,
    /// Each request of a plugin that waits for its answer, by its id.
    pending: HashMap<i64, Pending>,
    /// The id of the last request. One counter serves all clients, so a late answer never names a new request.
    last_request: i64,
}

struct Client {
    writer: Writer,
    /// The task that writes to the stream of the client. A client in this process has none.
    written: Option<JoinHandle<()>>,
    /// Whether the client gets the messages of the whole process.
    initialized: bool,
    /// The plugins whose requests the client answers.
    extensions: Vec<String>,
    subscriptions: HashMap<SessionId, Subscription>,
    /// The sessions that a request of the client opens or loads now. The request subscribes to them itself.
    loading: HashSet<SessionId>,
}

/// The subscription of a client to a session.
struct Subscription {
    /// The session that the session works for.
    parent: Option<SessionId>,
    _view: View,
    /// Keeps the session open. A subscription that only comes from the parent has none.
    attachment: Option<Attachment>,
}

/// A request of a plugin.
struct Pending {
    client: ClientId,
    extension: String,
    answer: oneshot::Sender<Answer>,
}

/// Marks a session as loading for one client until its drop.
pub(super) struct Loading<'a> {
    hub: &'a Hub,
    client: ClientId,
    session: SessionId,
}

impl Drop for Loading<'_> {
    fn drop(&mut self) {
        if let Some(client) = self.hub.state.borrow_mut().clients.get_mut(&self.client) {
            client.loading.remove(&self.session);
        }
    }
}

impl Hub {
    pub(super) fn new() -> Rc<Hub> {
        Rc::new_cyclic(|this| Hub {
            this: this.clone(),
            state: RefCell::default(),
            sessions: OnceCell::new(),
        })
    }

    /// Let the clients subscribe to the sessions of `sessions`.
    pub(super) fn set_sessions(&self, sessions: &Rc<SessionService>) {
        if self.sessions.set(Rc::downgrade(sessions)).is_err() {
            unreachable!("a server starts one app");
        }
    }

    /// Add a client that `writer` reaches. `written` ends after the last message of a stream. A client that is not
    /// `initialized` gets no message of the whole process yet.
    pub(super) fn connect(&self, writer: Writer, written: Option<JoinHandle<()>>, initialized: bool) -> ClientId {
        let mut state = self.state.borrow_mut();
        state.last_client += 1;
        let id = ClientId(state.last_client);
        state.clients.insert(
            id,
            Client {
                writer,
                written,
                initialized,
                extensions: Vec::new(),
                subscriptions: HashMap::new(),
                loading: HashSet::new(),
            },
        );
        id
    }

    /// Give `client` the messages of the whole process from now on.
    pub(super) fn initialized(&self, client: ClientId) {
        if let Some(client) = self.state.borrow_mut().clients.get_mut(&client) {
            client.initialized = true;
        }
    }

    /// Remove `client`, and give it `drain_limit` to read its last messages. The sessions that it held stay open while
    /// another client or a plugin holds them, or while they have work.
    pub(super) async fn disconnect(&self, client: ClientId, drain_limit: Duration) {
        let Some(mut written) = self.remove(client) else { return };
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

    /// Remove `client`, and give the task that writes its last messages.
    pub(super) fn remove(&self, client: ClientId) -> Option<JoinHandle<()>> {
        self.release(client);
        let removed = self.state.borrow_mut().clients.remove(&client);
        // The writer ends when its last sender drops, and each view holds one. The drop of a view calls its session, so
        // the borrow ends first.
        removed?.written
    }

    /// Disconnect every client.
    pub(super) async fn disconnect_all(&self, drain_limit: Duration) {
        let clients: Vec<ClientId> = self.state.borrow().clients.keys().copied().collect();
        let mut ends = JoinSet::new();
        for client in clients {
            let hub = self.this.clone();
            ends.spawn_local(async move {
                if let Some(hub) = hub.upgrade() {
                    hub.disconnect(client, drain_limit).await;
                }
            });
        }
        while let Some(ended) = ends.join_next().await {
            if let Err(error) = ended {
                warn(&format!("a connection did not end: {error}"));
            }
        }
    }

    /// `client` sends nothing more, so it answers no request: fail the ones that wait, and free its extensions.
    pub(super) fn release(&self, client: ClientId) {
        let mut state = self.state.borrow_mut();
        // The drop of a sender fails its receiver.
        state.pending.retain(|_, pending| pending.client != client);
        if let Some(client) = state.clients.get_mut(&client) {
            client.extensions.clear();
        }
    }

    /// Let `client` answer the requests of the plugins of `params`, and of no other plugin. With `takeover`, another
    /// client loses the ones that it serves: its waiting requests of them fail, and it gets `extension/taken`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::ExtensionOwned`] for a plugin that another client serves, without `takeover`. Then nothing
    /// changes.
    pub(super) fn serve_extensions(&self, client: ClientId, params: ServeExtensionsParams) -> Result<(), AppError> {
        let ServeExtensionsParams { extensions, takeover } = params;
        let mut state = self.state.borrow_mut();
        let State { clients, pending, .. } = &mut *state;
        for (id, other) in clients.iter_mut().filter(|(id, _)| **id != client) {
            let taken: Vec<String> = other
                .extensions
                .extract_if(.., |extension| takeover && extensions.contains(extension))
                .collect();
            if let Some(owned) = other.extensions.iter().find(|extension| extensions.contains(extension)) {
                return Err(AppError::ExtensionOwned(owned.clone()));
            }
            if taken.is_empty() {
                continue;
            }
            // The drop of a sender fails its receiver.
            pending.retain(|_, request| request.client != *id || !taken.contains(&request.extension));
            other
                .writer
                .send(ServerMessage::Notification(ServerNotification::ExtensionTaken(
                    ExtensionTakenParams { extensions: taken },
                )));
        }
        if let Some(client) = clients.get_mut(&client) {
            client.extensions = extensions;
        }
        Ok(())
    }

    /// Give `response` of `client` to its waiting request. A late answer after a cancel, or the id of a request that
    /// another client got, does nothing.
    pub(super) fn answer(&self, client: ClientId, response: Response) {
        let Some(RequestId::Number(id)) = response.id else {
            return;
        };
        let mut state = self.state.borrow_mut();
        if state.pending.get(&id).is_none_or(|pending| pending.client != client) {
            return;
        }
        let Some(pending) = state.pending.remove(&id) else {
            return;
        };
        let answer = match response.outcome {
            ResponseOutcome::Result(value) => Ok(value),
            ResponseOutcome::Error(error) => Err(error),
        };
        // The plugin stopped waiting, and its cancel comes next.
        _ = pending.answer.send(answer);
    }

    /// Give `client` the notices and the events of `session`, which a request of the client opens, until the drop of the
    /// result. `None` when the client left.
    pub(super) fn expect(&self, client: ClientId, session: SessionId) -> Option<Loading<'_>> {
        self.state
            .borrow_mut()
            .clients
            .get_mut(&client)?
            .loading
            .insert(session);
        Some(Loading {
            hub: self,
            client,
            session,
        })
    }

    /// Whether `client` subscribes to the session that `session` works for.
    fn subscribes_to_parent(&self, client: ClientId, session: SessionId) -> bool {
        let parent = self.sessions().ok().and_then(|sessions| sessions.parent(session));
        let state = self.state.borrow();
        let subscriptions = state.clients.get(&client).map(|client| &client.subscriptions);
        parent.is_some_and(|parent| subscriptions.is_some_and(|known| known.contains_key(&parent)))
    }

    /// Subscribe `client` to the new session `session`, and hold it open.
    pub(super) fn hold(&self, client: ClientId, session: SessionId) -> Result<(), AppError> {
        let attachment = self.sessions()?.attach(session)?;
        self.subscribe(client, session);
        self.attach(client, session, attachment);
        Ok(())
    }

    /// Open `session` when it is not open, hold it, and send it to `client` with the saved events of `page`. Each open
    /// session that works for it comes after it. A view of an earlier load ends first, so no update comes twice.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`SessionService::hold`] and [`SessionService::view`]. A client that subscribed
    /// before keeps its subscription when the session stays open, with a new snapshot of its live state.
    pub(super) async fn load(&self, client: ClientId, session: SessionId, page: EventPage) -> Result<(), AppError> {
        let sessions = self.sessions()?;
        let loading = self.expect(client, session);
        let attachment = sessions.hold_settled(session).await?;
        let earlier = self
            .forget(client, session)
            .map(|subscription| subscription.attachment.is_some());
        let Some(sink) = self.sink(client, session) else {
            // The client left, so no one reads the answer.
            return Err(AppError::Stopped);
        };
        let view = match sessions.view(session, page, Audience::Client, sink).await {
            Ok(view) => view,
            Err(error) => {
                drop(loading);
                if earlier.is_some() || self.subscribes_to_parent(client, session) {
                    self.subscribe(client, session);
                }
                if earlier == Some(true) {
                    self.attach(client, session, attachment);
                }
                return Err(error);
            }
        };
        self.add(client, session, view, Some(attachment));
        self.subscribe_children(client, session);
        Ok(())
    }

    /// Stop the updates of `session` and of the sessions that work for it to `client`, and hold it no more. A session
    /// that the client loaded itself stays. A session that works for a subscribed one keeps its updates, and loses only
    /// its hold. A session without a subscription changes nothing.
    pub(super) fn unsubscribe(&self, client: ClientId, session: SessionId) {
        let mut ended = Vec::new();
        {
            let mut state = self.state.borrow_mut();
            let Some(client) = state.clients.get_mut(&client) else {
                return;
            };
            let Some(subscription) = client.subscriptions.get(&session) else {
                return;
            };
            if subscription
                .parent
                .is_some_and(|parent| client.subscriptions.contains_key(&parent))
            {
                let attachment = client
                    .subscriptions
                    .get_mut(&session)
                    .and_then(|subscription| subscription.attachment.take());
                drop(state);
                drop(attachment);
                return;
            }
            let mut left = vec![session];
            while let Some(session) = left.pop() {
                ended.extend(client.subscriptions.remove(&session));
                left.extend(
                    client
                        .subscriptions
                        .iter()
                        .filter(|(_, subscription)| {
                            subscription.parent == Some(session) && subscription.attachment.is_none()
                        })
                        .map(|(id, _)| *id),
                );
            }
        }
        // The drop of a view and of an attachment calls the session, so the borrow ends first.
        drop(ended);
    }

    /// Hold the session `session` open for its subscriber `client` with `attachment`.
    fn attach(&self, client: ClientId, session: SessionId, attachment: Attachment) {
        let mut state = self.state.borrow_mut();
        let subscription = state
            .clients
            .get_mut(&client)
            .and_then(|client| client.subscriptions.get_mut(&session));
        // The drop of an attachment calls the session, so the borrow ends first.
        let left = match subscription {
            Some(subscription) => subscription.attachment.replace(attachment),
            None => Some(attachment),
        };
        drop(state);
        drop(left);
    }

    fn sessions(&self) -> Result<Rc<SessionService>, AppError> {
        self.sessions.get().and_then(Weak::upgrade).ok_or(AppError::Stopped)
    }

    /// Subscribe `client` to the open session `session` from now on, and to each open session that works for it. A session
    /// that it subscribes to or loads already changes nothing.
    fn subscribe(&self, client: ClientId, session: SessionId) {
        let known = self
            .state
            .borrow()
            .clients
            .get(&client)
            .is_none_or(|client| client.subscriptions.contains_key(&session) || client.loading.contains(&session));
        if known {
            return;
        }
        let (Ok(sessions), Some(sink)) = (self.sessions(), self.sink(client, session)) else {
            return;
        };
        // A session that closed meanwhile has no update to send.
        if let Ok(view) = sessions.view_from_now(session, sink) {
            self.add(client, session, view, None);
            self.subscribe_children(client, session);
        }
    }

    fn subscribe_children(&self, client: ClientId, parent: SessionId) {
        if let Ok(sessions) = self.sessions() {
            for child in sessions.open_children(parent) {
                self.subscribe(client, child);
            }
        }
    }

    fn add(&self, client: ClientId, session: SessionId, view: View, attachment: Option<Attachment>) {
        let parent = self.sessions().ok().and_then(|sessions| sessions.parent(session));
        let subscription = Subscription {
            parent,
            _view: view,
            attachment,
        };
        let mut state = self.state.borrow_mut();
        let left = match state.clients.get_mut(&client) {
            Some(client) => client.subscriptions.insert(session, subscription),
            None => Some(subscription),
        };
        drop(state);
        drop(left);
    }

    /// Take `session` from the subscriptions of `client`.
    fn forget(&self, client: ClientId, session: SessionId) -> Option<Subscription> {
        self.state
            .borrow_mut()
            .clients
            .get_mut(&client)?
            .subscriptions
            .remove(&session)
    }

    /// The sink that sends the updates of `session` to `client`. A snapshot goes as its updates, and the close of the
    /// session as its state. `None` when the client left.
    fn sink(&self, client: ClientId, session: SessionId) -> Option<ViewSink> {
        let writer = self.state.borrow().clients.get(&client)?.writer.clone();
        let hub = self.this.clone();
        let send = move |update: SessionUpdate| {
            let params = SessionUpdateParams {
                session_id: session,
                update,
            };
            writer.send(ServerMessage::Notification(ServerNotification::SessionUpdate(
                Box::new(params),
            )));
        };
        let snapshots = self.state.borrow().clients.get(&client)?.writer.clone();
        Some(Rc::new(move |event| match event {
            ViewEvent::Snapshot(snapshot) => snapshots.send(ServerMessage::Snapshot(session, snapshot.updates)),
            ViewEvent::Update(update) => send(update),
            ViewEvent::Closed => {
                send(SessionUpdate::Live(LiveUpdate::State(StateUpdate {
                    state: SessionState::Closed,
                    started_at: None,
                })));
                if let Some(hub) = hub.upgrade() {
                    drop(hub.forget(client, session));
                }
            }
        }))
    }

    /// Send `notice` to its clients. Return whether a client got it.
    pub(super) fn tell(&self, notice: NoticeParams) -> bool {
        self.send(notice.session_id, &ServerNotification::Notice(notice))
    }

    /// Send `notification` to the clients of `session`, or to every client for the whole process. Return whether a client
    /// got it.
    fn send(&self, session: Option<SessionId>, notification: &ServerNotification) -> bool {
        let parent = session.and_then(|session| self.sessions().ok()?.parent(session));
        let gets = |client: &&Client| match session {
            None => client.initialized,
            Some(session) => {
                client.subscriptions.contains_key(&session)
                    || client.loading.contains(&session)
                    || parent.is_some_and(|parent| client.subscriptions.contains_key(&parent))
            }
        };
        let state = self.state.borrow();
        let mut sent = false;
        for client in state.clients.values().filter(gets) {
            client.writer.send(ServerMessage::Notification(notification.clone()));
            sent = true;
        }
        sent
    }
}

impl Observer for Hub {
    fn notice(&self, notice: NoticeParams) {
        let text = format!("{}: {}", notice.source, notice.text);
        if !self.tell(notice) {
            warn(&text);
        }
    }

    fn event(&self, event: ExtensionEventParams) {
        // An event is transient, so without a client it goes nowhere.
        self.send(event.session_id, &ServerNotification::ExtensionEvent(event));
    }

    fn login_finished(&self, params: LoginFinishedParams) {
        self.send(None, &ServerNotification::LoginFinished(params));
    }

    fn mcp_login_finished(&self, params: McpLoginFinishedParams) {
        self.send(None, &ServerNotification::McpLoginFinished(params));
    }

    fn catalog_changed(&self) {
        self.send(None, &ServerNotification::CatalogChanged(EmptyParams {}));
    }

    fn profile_reloaded(&self) {
        self.send(None, &ServerNotification::ProfileReloaded(EmptyParams {}));
    }

    fn session_opened(&self, session: SessionId, parent: Option<SessionId>) {
        let Some(parent) = parent else { return };
        let subscribers: Vec<ClientId> = self
            .state
            .borrow()
            .clients
            .iter()
            .filter(|(_, client)| client.subscriptions.contains_key(&parent))
            .map(|(id, _)| *id)
            .collect();
        for client in subscribers {
            self.subscribe(client, session);
        }
    }

    fn request(&self, params: ExtensionRequestParams) -> Option<(i64, oneshot::Receiver<Answer>)> {
        let mut state = self.state.borrow_mut();
        let (client, writer) = state
            .clients
            .iter()
            .find(|(_, client)| client.extensions.contains(&params.extension))
            .map(|(id, client)| (*id, client.writer.clone()))?;
        state.last_request += 1;
        let id = state.last_request;
        let (answer, receiver) = oneshot::channel();
        let extension = params.extension.clone();
        state.pending.insert(
            id,
            Pending {
                client,
                extension,
                answer,
            },
        );
        writer.send(ServerMessage::Request(
            RequestId::Number(id),
            ServerRequest::ExtensionRequest(params),
        ));
        Some((id, receiver))
    }

    fn cancel_request(&self, id: i64) {
        let mut state = self.state.borrow_mut();
        let Some(pending) = state.pending.remove(&id) else {
            return;
        };
        if let Some(client) = state.clients.get(&pending.client) {
            let params = CancelRequestParams {
                request_id: RequestId::Number(id),
            };
            client
                .writer
                .send(ServerMessage::Notification(ServerNotification::CancelRequest(params)));
        }
    }
}
