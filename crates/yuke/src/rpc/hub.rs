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
    ExtensionCancelParams, ExtensionEventParams, ExtensionRequestParams, JsonRpc, LiveUpdate, LoginFinishedParams,
    McpLoginFinishedParams, NoticeParams, Notification, Request, RequestId, Response, ResponseOutcome,
    ServerNotification, ServerRequest, SessionId, SessionState, SessionUpdate, SessionUpdateParams, StateUpdate,
};

use super::Writer;
use crate::app::{Answer, AppError, Attachment, Audience, Observer, SessionService, View, warn};

/// The number of a client. The numbers go on, so no later client gets the number of an earlier one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ClientId(u64);

/// The connected clients.
///
/// - A client subscribes to each session that it creates, forks, or loads, and each open session that works for one of them.
/// - The updates of a session go to its subscribers.
/// - A notice or an event of a session goes to its subscribers, and to every client when it has none. A session can send
///   one before the client that opens it subscribes to it.
/// - A notice that no client gets goes to stderr.
#[derive(Default)]
pub(super) struct Hub {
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
    written: JoinHandle<()>,
    /// The plugins whose requests the client answers.
    extensions: Vec<String>,
    subscriptions: HashMap<SessionId, Subscription>,
    /// The sessions that a load of the client opens now. The load subscribes to them itself.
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
    answer: oneshot::Sender<Answer>,
}

/// Marks a session as loading for one client until its drop.
struct Loading<'a> {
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
    /// Let the clients subscribe to the sessions of `sessions`.
    pub(super) fn set_sessions(&self, sessions: &Rc<SessionService>) {
        if self.sessions.set(Rc::downgrade(sessions)).is_err() {
            unreachable!("a server starts one app");
        }
    }

    /// Add a client that `writer` reaches. `written` ends after the last message of `writer`.
    pub(super) fn connect(&self, writer: Writer, written: JoinHandle<()>) -> ClientId {
        let mut state = self.state.borrow_mut();
        state.last_client += 1;
        let id = ClientId(state.last_client);
        state.clients.insert(
            id,
            Client {
                writer,
                written,
                extensions: Vec::new(),
                subscriptions: HashMap::new(),
                loading: HashSet::new(),
            },
        );
        id
    }

    /// Remove `client`, and give it `drain_limit` to read its last messages. The sessions that it held stay open while
    /// another client or a plugin holds them, or while they have work.
    pub(super) async fn disconnect(&self, client: ClientId, drain_limit: Duration) {
        self.release(client);
        let removed = self.state.borrow_mut().clients.remove(&client);
        let Some(Client {
            writer,
            mut written,
            subscriptions,
            ..
        }) = removed
        else {
            return;
        };
        // The writer ends when its last sender drops, and each view holds one.
        drop((writer, subscriptions));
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

    /// Disconnect every client.
    pub(super) async fn disconnect_all(self: &Rc<Self>, drain_limit: Duration) {
        let clients: Vec<ClientId> = self.state.borrow().clients.keys().copied().collect();
        let mut ends = JoinSet::new();
        for client in clients {
            let hub = Rc::clone(self);
            ends.spawn_local(async move { hub.disconnect(client, drain_limit).await });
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

    /// Let `client` answer the requests of the plugins `extensions`, and of no other plugin.
    ///
    /// # Errors
    ///
    /// Returns the name of a plugin that another client serves. Then nothing changes.
    pub(super) fn serve_extensions(&self, client: ClientId, extensions: Vec<String>) -> Result<(), String> {
        let mut state = self.state.borrow_mut();
        let taken = extensions.iter().find(|extension| {
            state
                .clients
                .iter()
                .any(|(id, other)| *id != client && other.extensions.contains(extension))
        });
        if let Some(taken) = taken {
            return Err(taken.clone());
        }
        if let Some(client) = state.clients.get_mut(&client) {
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

    /// Subscribe `client` to the new session `session`, and hold it open.
    pub(super) fn hold(self: &Rc<Self>, client: ClientId, session: SessionId) -> Result<(), AppError> {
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
    pub(super) async fn load(
        self: &Rc<Self>,
        client: ClientId,
        session: SessionId,
        page: EventPage,
    ) -> Result<(), AppError> {
        let sessions = self.sessions()?;
        let loading = match self.state.borrow_mut().clients.get_mut(&client) {
            Some(connected) => {
                connected.loading.insert(session);
                Loading {
                    hub: self,
                    client,
                    session,
                }
            }
            // The client left, so no one reads the session.
            None => return Ok(()),
        };
        let attachment = sessions.hold(session).await?;
        let earlier = self
            .forget(client, session)
            .map(|subscription| subscription.attachment.is_some());
        let Some(sink) = self.sink(client, session) else {
            return Ok(());
        };
        let view = match sessions.view(session, page, Audience::Client, sink).await {
            Ok(view) => view,
            Err(error) => {
                drop(loading);
                if let Some(held) = earlier {
                    self.subscribe(client, session);
                    if held {
                        self.attach(client, session, attachment);
                    }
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
    fn subscribe(self: &Rc<Self>, client: ClientId, session: SessionId) {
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

    fn subscribe_children(self: &Rc<Self>, client: ClientId, parent: SessionId) {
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
    fn sink(self: &Rc<Self>, client: ClientId, session: SessionId) -> Option<ViewSink> {
        let writer = self.state.borrow().clients.get(&client)?.writer.clone();
        let hub = Rc::downgrade(self);
        let send = move |update: SessionUpdate| {
            notify(
                &writer,
                ServerNotification::SessionUpdate(Box::new(SessionUpdateParams {
                    session_id: session,
                    update,
                })),
            );
        };
        Some(Rc::new(move |event| match event {
            ViewEvent::Snapshot(snapshot) => snapshot.updates.into_iter().for_each(&send),
            ViewEvent::Update(update) => send(update),
            ViewEvent::Closed => {
                send(SessionUpdate::Live(LiveUpdate::State(StateUpdate {
                    state: SessionState::Closed,
                })));
                if let Some(hub) = hub.upgrade() {
                    drop(hub.forget(client, session));
                }
            }
        }))
    }

    /// Send `notification` to each subscriber of `session`, or to every client without a session or a subscriber. Return
    /// whether a client got it.
    fn send(&self, session: Option<SessionId>, notification: &ServerNotification) -> bool {
        let state = self.state.borrow();
        let subscribes = |client: &&Client| session.is_some_and(|session| client.subscriptions.contains_key(&session));
        let mut clients: Vec<&Client> = state.clients.values().filter(subscribes).collect();
        if clients.is_empty() {
            clients = state.clients.values().collect();
        }
        for client in &clients {
            notify(&client.writer, notification.clone());
        }
        !clients.is_empty()
    }
}

fn notify(writer: &Writer, notification: ServerNotification) {
    writer.send(&Notification {
        jsonrpc: JsonRpc::V2,
        message: notification,
    });
}

/// The [`Observer`] of the app, which gives what it gets to the clients. A session that opens needs an [`Rc`] of the hub.
pub(super) struct Outlet(pub(super) Rc<Hub>);

impl Observer for Outlet {
    fn notice(&self, notice: NoticeParams) {
        let text = format!("{}: {}", notice.source, notice.text);
        if !self.0.send(notice.session_id, &ServerNotification::Notice(notice)) {
            warn(&text);
        }
    }

    fn event(&self, event: ExtensionEventParams) {
        // An event is transient, so without a client it goes nowhere.
        self.0
            .send(event.session_id, &ServerNotification::ExtensionEvent(event));
    }

    fn login_finished(&self, params: LoginFinishedParams) {
        self.0.send(None, &ServerNotification::LoginFinished(params));
    }

    fn mcp_login_finished(&self, params: McpLoginFinishedParams) {
        self.0.send(None, &ServerNotification::McpLoginFinished(params));
    }

    fn session_opened(&self, session: SessionId, parent: Option<SessionId>) {
        let Some(parent) = parent else { return };
        let subscribers: Vec<ClientId> = self
            .0
            .state
            .borrow()
            .clients
            .iter()
            .filter(|(_, client)| client.subscriptions.contains_key(&parent))
            .map(|(id, _)| *id)
            .collect();
        for client in subscribers {
            self.0.subscribe(client, session);
        }
    }

    fn request(&self, params: ExtensionRequestParams) -> Option<(i64, oneshot::Receiver<Answer>)> {
        let mut state = self.0.state.borrow_mut();
        let (client, writer) = state
            .clients
            .iter()
            .find(|(_, client)| client.extensions.contains(&params.extension))
            .map(|(id, client)| (*id, client.writer.clone()))?;
        state.last_request += 1;
        let id = state.last_request;
        let (answer, receiver) = oneshot::channel();
        state.pending.insert(id, Pending { client, answer });
        writer.send(&Request {
            jsonrpc: JsonRpc::V2,
            id: RequestId::Number(id),
            call: ServerRequest::ExtensionRequest(params),
        });
        Some((id, receiver))
    }

    fn cancel_request(&self, id: i64) {
        let mut state = self.0.state.borrow_mut();
        let Some(pending) = state.pending.remove(&id) else {
            return;
        };
        if let Some(client) = state.clients.get(&pending.client) {
            notify(
                &client.writer,
                ServerNotification::ExtensionCancel(ExtensionCancelParams {
                    request_id: RequestId::Number(id),
                }),
            );
        }
    }
}
