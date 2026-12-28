//! A client of the server in this process. It speaks the protocol with typed messages, and it gives the plugins of the
//! terminal interface their sessions.
//!
//! The client keeps one [`Mirror`] for each session that the server subscribes it to: the ones that it opened, and the
//! ones that work for them. Each handle and each listener of a plugin reads from there.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};
use yuke_ai::Blob;
use yuke_js::{Fact, FactSink, Sessions, SessionsError, ViewEvent, ViewSink};
use yuke_protocol::{
    AddPluginsParams, AddPluginsResult, ApplyPluginsParams, CancelLoginParams, CancelRequestParams, CheckPluginsParams,
    CheckPluginsResult, ClientNotification, ClientRequest, EmptyParams, EventNumber, ExtensionResult,
    FindPluginsParams, FindPluginsResult, ForkSessionParams, GetBlobParams, Input, InputId, InputKind, InputParams,
    InputSource, InteractionId, InteractionRespondParams, InteractionResponse, JobId, ListCatalogParams,
    ListCatalogResult, ListEventsParams, ListPluginsResult, ListSessionsParams, ListSessionsResult, LiveUpdate,
    LoadHistory, LoadSessionParams, LoginId, LoginOutcome, LoginParams, LoginResult, LogoutParams,
    McpCompleteLoginParams, McpLoginParams, McpLoginResult, McpLogoutParams, NewSessionParams, NoticeParams,
    PluginLoad, PutBlobParams, RemoveInputParams, RemovePluginParams, RenameSessionParams, RequestExtensionParams,
    RequestId, ResponseError, ServerNotification, ServerResult, SessionId, SessionParams, SessionRow, SessionSettings,
    SessionSnapshot, SessionState, SessionTitle, SessionUpdate, SessionUpdateParams, SetApiKeyParams,
    SetSettingsParams, StateUpdate, StopJobParams, StoredEvent, SyncPluginsResult,
};

use super::mirror::Mirror;
use super::wire::{ClientMessage, ServerMessage};
use crate::app::GRACE;

/// The end of a connection that a client uses. It can go to another thread before the client starts.
pub(crate) struct ClientEnd {
    pub(super) server: mpsc::UnboundedSender<ClientMessage>,
    pub(super) messages: mpsc::UnboundedReceiver<ServerMessage>,
}

/// The client. Its drop ends its connection.
pub(crate) struct Client {
    this: Weak<Client>,
    server: mpsc::UnboundedSender<ClientMessage>,
    state: RefCell<State>,
}

#[derive(Default)]
struct State {
    last_request: i64,
    /// The server has gone, so no request gets an answer.
    ended: bool,
    /// The requests without an answer yet.
    waiting: HashMap<i64, oneshot::Sender<Result<ServerResult, ResponseError>>>,
    sessions: BTreeMap<SessionId, Session>,
    /// What the server sent of each session that an open loads now.
    loading: HashMap<SessionId, Loading>,
    /// The count of the handles of each session, with the ones that open now.
    users: HashMap<SessionId, usize>,
    /// Keeps each session that the client created until its first handle, or for [`GRACE`].
    created: HashMap<SessionId, User>,
    /// One open of a session runs at a time.
    turns: HashMap<SessionId, Rc<tokio::sync::Mutex<()>>>,
    last_view: u64,
    watches: Vec<(u64, FactSink)>,
    last_watch: u64,
    logins: HashMap<LoginId, Login>,
    /// The count of the login requests without an answer. The end of a login can come before its answer.
    starting_logins: usize,
    /// The plugins whose terminal part did not load, each with the text of its failure. The server does not know them.
    failed_parts: HashMap<String, String>,
}

/// A session that the client subscribes to.
struct Session {
    mirror: Mirror,
    views: Vec<(u64, ViewSink)>,
    /// The client opened the session itself. Else its parent brings it.
    held: bool,
    /// The mirror knows the number of the last saved event.
    loaded: bool,
}

/// The snapshot of a loading session, and the updates after it.
#[derive(Default)]
struct Loading {
    snapshot: Option<SessionSnapshot>,
    updates: Vec<SessionUpdate>,
}

/// A login that the client started.
enum Login {
    Running,
    Waiting(oneshot::Sender<LoginOutcome>),
    Ended(LoginOutcome),
    /// A login that ended while a login request waits for its answer. It can be the one of another client.
    Early(LoginOutcome),
}

/// The events for sinks. They go out after the borrow of the state, because a sink can call the client.
#[derive(Default)]
struct Outbox {
    views: Vec<(ViewSink, ViewEvent)>,
    facts: Vec<(FactSink, Fact)>,
}

impl Outbox {
    fn fact(&mut self, state: &State, fact: &Fact) {
        self.facts
            .extend(state.watches.iter().map(|(_, sink)| (Rc::clone(sink), fact.clone())));
    }

    fn send(self) {
        // The order of the server: a listener hears an update before a handle.
        for (sink, fact) in self.facts {
            sink(fact);
        }
        for (sink, event) in self.views {
            sink(event);
        }
    }
}

/// One user of a session. The drop of the last one leaves the session.
struct User {
    client: Weak<Client>,
    session: SessionId,
}

impl Drop for User {
    fn drop(&mut self) {
        if let Some(client) = self.client.upgrade() {
            client.leave(self.session);
        }
    }
}

/// An open handle. Its drop ends the view, then the use of the session.
struct OpenHandle {
    view: u64,
    user: User,
}

impl Drop for OpenHandle {
    fn drop(&mut self) {
        if let Some(client) = self.user.client.upgrade()
            && let Some(session) = client.state.borrow_mut().sessions.get_mut(&self.user.session)
        {
            session.views.retain(|(id, _)| *id != self.view);
        }
    }
}

/// A watch of the facts. Its drop ends it.
struct Watch {
    client: Weak<Client>,
    id: u64,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(client) = self.client.upgrade() {
            client.state.borrow_mut().watches.retain(|(id, _)| *id != self.id);
        }
    }
}

/// A request that waits for its answer. A drop before the answer cancels it.
struct Waiting<'a> {
    client: &'a Client,
    id: i64,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if self.client.state.borrow_mut().waiting.remove(&self.id).is_some() {
            self.client
                .notify(ClientNotification::CancelRequest(CancelRequestParams {
                    request_id: RequestId::Number(self.id),
                }));
        }
    }
}

/// Counts a login request in [`State::starting_logins`] until its drop.
struct StartingLogin<'a>(&'a Client);

impl Drop for StartingLogin<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.borrow_mut();
        state.starting_logins -= 1;
        if state.starting_logins == 0 {
            // Each login of this client has its answer, so the rest belongs to other clients.
            state.logins.retain(|_, login| !matches!(login, Login::Early(_)));
        }
    }
}

/// The error of an answer of the wrong type. The server answers each request with its own result.
fn wrong_answer() -> SessionsError {
    "the server gave the answer of another request".into()
}

/// The result of `$request` as the variant `$variant`.
macro_rules! answer {
    ($client:ident, $variant:ident($params:expr)) => {
        match $client.request(ClientRequest::$variant($params)).await? {
            ServerResult::$variant(result) => Ok(result),
            _ => Err(wrong_answer()),
        }
    };
}

impl Client {
    /// The client of `end`, on this thread.
    pub(crate) fn start(end: ClientEnd) -> Rc<Client> {
        let ClientEnd { server, mut messages } = end;
        let client = Rc::new_cyclic(|this| Client {
            this: this.clone(),
            server,
            state: RefCell::default(),
        });
        let reader = Rc::downgrade(&client);
        tokio::task::spawn_local(async move {
            while let Some(message) = messages.recv().await {
                let Some(client) = reader.upgrade() else { return };
                client.read(message);
            }
            if let Some(client) = reader.upgrade() {
                client.end();
            }
        });
        client
    }

    /// Tell `notice` of a terminal part to the listeners of the terminal parts.
    pub(crate) fn tell(&self, notice: NoticeParams) {
        let mut outbox = Outbox::default();
        outbox.fact(&self.state.borrow(), &Fact::Notice(notice));
        outbox.send();
    }

    /// Set the names of the plugins whose terminal part did not load, each with the text of its failure.
    pub(crate) fn set_failed_parts(&self, failed: Vec<(String, String)>) {
        self.state.borrow_mut().failed_parts = failed.into_iter().collect();
    }

    /// Load the server parts of the plugins and the providers again. A drop of the wait ends a reload that waits for a turn.
    pub(crate) async fn reload_profile(&self) -> Result<(), SessionsError> {
        answer!(self, ReloadProfile(EmptyParams {})).map(drop)
    }

    /// The server has gone: fail each wait, and close each session.
    fn end(&self) {
        let mut outbox = Outbox::default();
        let mut state = self.state.borrow_mut();
        state.ended = true;
        state.waiting.clear();
        state.logins.clear();
        for session in state.sessions.keys().copied().collect::<Vec<_>>() {
            Self::close_session(&mut state, session, &mut outbox);
        }
        drop(state);
        outbox.send();
    }

    /// Remove `session`, and tell its views and the watches that it closed.
    fn close_session(state: &mut State, session: SessionId, outbox: &mut Outbox) {
        if let Some(ended) = state.sessions.remove(&session) {
            let views = ended.views.into_iter();
            outbox.views.extend(views.map(|(_, sink)| (sink, ViewEvent::Closed)));
            outbox.fact(state, &Fact::Closed { session_id: session });
        }
    }

    /// Send `message`. Return whether the server still reads.
    fn send(&self, message: ClientMessage) -> bool {
        self.server.send(message).is_ok()
    }

    fn notify(&self, notification: ClientNotification) {
        // A server that has gone runs no turn and no request.
        _ = self.send(ClientMessage::Notification(notification));
    }

    /// The id of the next request.
    fn next_request(&self) -> i64 {
        let mut state = self.state.borrow_mut();
        state.last_request += 1;
        state.last_request
    }

    /// Send `call` without a wait for its answer.
    fn post(&self, call: ClientRequest) {
        let id = RequestId::Number(self.next_request());
        // A server that has gone holds nothing for the client.
        _ = self.send(ClientMessage::Request(id, call));
    }

    /// Send `call`, and wait for its result. A drop of the wait cancels the request.
    async fn request(&self, call: ClientRequest) -> Result<ServerResult, SessionsError> {
        let (answer, answered) = oneshot::channel();
        let id = self.next_request();
        // The wait starts first, so the answer finds it.
        self.state.borrow_mut().waiting.insert(id, answer);
        let _waiting = Waiting { client: self, id };
        if self.state.borrow().ended || !self.send(ClientMessage::Request(RequestId::Number(id), call)) {
            self.state.borrow_mut().waiting.remove(&id);
        }
        match answered.await {
            Ok(result) => result.map_err(|error| error.message.into()),
            Err(_) => Err("the server ended the connection".into()),
        }
    }

    /// Handle one message of the server.
    fn read(&self, message: ServerMessage) {
        let mut outbox = Outbox::default();
        match message {
            ServerMessage::Response(Some(RequestId::Number(id)), result) => {
                if let Some(waiting) = self.state.borrow_mut().waiting.remove(&id) {
                    // The caller stopped its wait.
                    _ = waiting.send(result);
                }
            }
            ServerMessage::Snapshot(session, updates) => self.shown(session, updates, &mut outbox),
            ServerMessage::Notification(notification) => match notification {
                ServerNotification::SessionUpdate(params) => {
                    let SessionUpdateParams { session_id, update } = *params;
                    self.updated(session_id, update, &mut outbox);
                }
                ServerNotification::Notice(notice) => outbox.fact(&self.state.borrow(), &Fact::Notice(notice)),
                ServerNotification::CatalogChanged(EmptyParams {}) => {
                    outbox.fact(&self.state.borrow(), &Fact::CatalogChanged);
                }
                ServerNotification::LoginFinished(params) => self.login_ended(params.login_id, params.outcome),
                ServerNotification::McpLoginFinished(params) => self.login_ended(params.login_id, params.outcome),
                // The client serves no plugin, and the terminal parts read the state of their server part.
                // The thread of the terminal parts follows each load of the server parts itself.
                ServerNotification::ProfileReloaded(EmptyParams {})
                | ServerNotification::ExtensionEvent(_)
                | ServerNotification::CancelRequest(_)
                | ServerNotification::ExtensionTaken(_) => {}
            },
            // The client names no other id, and it serves no plugin.
            ServerMessage::Response(..) | ServerMessage::Request(..) => {}
        }
        outbox.send();
    }

    /// Take the snapshot `updates` of `session`.
    fn shown(&self, session: SessionId, updates: Vec<SessionUpdate>, outbox: &mut Outbox) {
        let mut state = self.state.borrow_mut();
        let mirror = Mirror::of(&updates);
        let held = state.loading.contains_key(&session);
        let last = state.sessions.get(&session).and_then(|known| known.mirror.last);
        // The snapshot has the events that the server saved since the last update, and no update repeats them.
        let missed: Vec<Fact> = updates
            .iter()
            .filter(|update| matches!(update, SessionUpdate::Saved(event) if last.is_some_and(|last| event.event_number > last)))
            .map(|update| Fact::Update {
                session_id: session,
                update: Box::new(update.clone()),
            })
            .collect();
        for fact in &missed {
            outbox.fact(&state, fact);
        }
        if let Some(loading) = state.loading.get_mut(&session) {
            *loading = Loading {
                snapshot: Some(SessionSnapshot { updates }),
                updates: Vec::new(),
            };
        }
        if let Some(known) = state.sessions.get_mut(&session) {
            known.mirror = mirror;
            known.held |= held;
            known.loaded |= held;
            return;
        }
        let opened = mirror.opened(session);
        let entry = Session {
            mirror,
            views: Vec::new(),
            held,
            loaded: held,
        };
        state.sessions.insert(session, entry);
        outbox.fact(&state, &opened);
    }

    /// Take `update` of `session`. An update of a session that the client left goes nowhere.
    fn updated(&self, session: SessionId, update: SessionUpdate, outbox: &mut Outbox) {
        let mut state = self.state.borrow_mut();
        if let SessionUpdate::Live(LiveUpdate::State(StateUpdate {
            state: SessionState::Closed,
            ..
        })) = update
        {
            Self::close_session(&mut state, session, outbox);
            return;
        }
        let Some(known) = state.sessions.get_mut(&session) else {
            return;
        };
        known.mirror.apply(&update);
        let views = known.views.iter();
        outbox
            .views
            .extend(views.map(|(_, sink)| (Rc::clone(sink), ViewEvent::Update(update.clone()))));
        if let Some(loading) = state.loading.get_mut(&session)
            && loading.snapshot.is_some()
        {
            loading.updates.push(update.clone());
        }
        let fact = Fact::Update {
            session_id: session,
            update: Box::new(update),
        };
        outbox.fact(&state, &fact);
    }

    /// Count one more user of `session`.
    fn enter(&self, session: SessionId) -> User {
        *self.state.borrow_mut().users.entry(session).or_default() += 1;
        User {
            client: self.this.clone(),
            session,
        }
    }

    /// Count one user of `session` less. The last one ends the subscription, unless the parent of the session brings it.
    fn leave(&self, session: SessionId) {
        let mut outbox = Outbox::default();
        let mut state = self.state.borrow_mut();
        match state.users.get_mut(&session) {
            Some(count) if *count > 1 => {
                *count -= 1;
                return;
            }
            _ => drop(state.users.remove(&session)),
        }
        state.turns.remove(&session);
        let Some(known) = state.sessions.get_mut(&session) else {
            return;
        };
        if !known.held {
            return;
        }
        (known.held, known.loaded) = (false, false);
        let parent = known.mirror.parent;
        if parent.is_none_or(|parent| !state.sessions.contains_key(&parent)) {
            // As the server does: the sessions that only this one brings go with it.
            let mut left = vec![session];
            while let Some(session) = left.pop() {
                Self::close_session(&mut state, session, &mut outbox);
                // A child that loads now gets its own hold.
                let brought = |id: &SessionId, child: &Session| {
                    child.mirror.parent == Some(session) && !child.held && !state.loading.contains_key(id)
                };
                let children = state.sessions.iter().filter(|(id, child)| brought(id, child));
                left.extend(children.map(|(id, _)| *id));
            }
        }
        drop(state);
        // No one waits for the answer. The next open comes after it, because the server keeps the order of a session.
        self.post(ClientRequest::UnsubscribeSession(SessionParams { session_id: session }));
        outbox.send();
    }

    /// Keep the new session `session` until its first handle, or for [`GRACE`], as the server keeps one without a holder.
    fn keep_created(&self, session: SessionId) {
        let user = self.enter(session);
        {
            let mut state = self.state.borrow_mut();
            if let Some(known) = state.sessions.get_mut(&session) {
                known.held = true;
            }
            state.created.insert(session, user);
        }
        let client = self.this.clone();
        tokio::task::spawn_local(async move {
            tokio::time::sleep(GRACE).await;
            if let Some(client) = client.upgrade() {
                client.release_created(session);
            }
        });
    }

    fn release_created(&self, session: SessionId) {
        let user = self.state.borrow_mut().created.remove(&session);
        // The drop calls the client, so the borrow ends first.
        drop(user);
    }

    /// The snapshot of the session `session` for the new view `view`, and the updates that came after it.
    async fn show(
        &self,
        session: SessionId,
        tail: usize,
        view: (u64, ViewSink),
    ) -> Result<(SessionSnapshot, Vec<SessionUpdate>), SessionsError> {
        let closed = || SessionsError::from(format!("the session {session} closed"));
        let loaded = self
            .state
            .borrow()
            .sessions
            .get(&session)
            .is_some_and(|known| known.loaded);
        if loaded {
            let mut events = match tail {
                0 => Vec::new(),
                _ => self.events_before(session, None, tail).await?,
            };
            let mut state = self.state.borrow_mut();
            let known = state.sessions.get_mut(&session).ok_or_else(closed)?;
            // The update of a newer event is still on its way.
            events.retain(|event| Some(event.event_number) <= known.mirror.last);
            known.views.push(view);
            return Ok((known.mirror.snapshot(events), Vec::new()));
        }

        self.state.borrow_mut().loading.insert(session, Loading::default());
        // The mirror needs the number of the last event, also when the view wants none.
        let history = LoadHistory::Tail {
            limit: page_limit(tail.max(1)),
        };
        let result = self
            .request(ClientRequest::LoadSession(LoadSessionParams {
                session_id: session,
                history,
            }))
            .await;
        let mut state = self.state.borrow_mut();
        let loading = state.loading.remove(&session).unwrap_or_default();
        result?;
        let known = state.sessions.get_mut(&session).ok_or_else(closed)?;
        let mut snapshot = loading.snapshot.ok_or_else(closed)?;
        if tail == 0 {
            snapshot
                .updates
                .retain(|update| !matches!(update, SessionUpdate::Saved(_)));
        }
        known.views.push(view);
        Ok((snapshot, loading.updates))
    }

    fn login_ended(&self, id: LoginId, outcome: LoginOutcome) {
        let mut state = self.state.borrow_mut();
        match state.logins.remove(&id) {
            // The caller stopped its wait.
            Some(Login::Waiting(waiting)) => _ = waiting.send(outcome),
            Some(Login::Running | Login::Ended(_)) => drop(state.logins.insert(id, Login::Ended(outcome))),
            Some(Login::Early(_)) | None if state.starting_logins > 0 => {
                state.logins.insert(id, Login::Early(outcome));
            }
            // Another client started the login.
            Some(Login::Early(_)) | None => {}
        }
    }

    fn starting_login(&self) -> StartingLogin<'_> {
        self.state.borrow_mut().starting_logins += 1;
        StartingLogin(self)
    }

    /// Keep the end of the login `id` for [`Sessions::wait_for_login`].
    fn login_started(&self, id: LoginId) {
        let mut state = self.state.borrow_mut();
        let login = match state.logins.remove(&id) {
            Some(Login::Early(outcome)) => Login::Ended(outcome),
            _ => Login::Running,
        };
        state.logins.insert(id, login);
    }
}

/// `limit` as the protocol writes it.
fn page_limit(limit: usize) -> u32 {
    u32::try_from(limit).unwrap_or(u32::MAX)
}

#[async_trait(?Send)]
impl Sessions for Client {
    async fn create(&self, settings: SessionSettings, parent: Option<SessionId>) -> Result<SessionId, SessionsError> {
        let id = answer!(self, NewSession(NewSessionParams { settings, parent }))?.session_id;
        self.keep_created(id);
        Ok(id)
    }

    async fn fork(&self, id: SessionId, through: Option<EventNumber>) -> Result<SessionId, SessionsError> {
        let params = ForkSessionParams {
            session_id: id,
            through,
        };
        let id = answer!(self, ForkSession(params))?.session_id;
        self.keep_created(id);
        Ok(id)
    }

    async fn list(&self, params: ListSessionsParams) -> Result<ListSessionsResult, SessionsError> {
        answer!(self, ListSessions(params))
    }

    async fn get(&self, id: SessionId) -> Result<SessionRow, SessionsError> {
        answer!(self, GetSession(yuke_protocol::GetSessionParams { session_id: id }))
    }

    async fn remove(&self, id: SessionId) -> Result<(), SessionsError> {
        answer!(
            self,
            RemoveSession(yuke_protocol::RemoveSessionParams { session_id: id })
        )
        .map(drop)
    }

    async fn open(&self, id: SessionId, tail: usize, sink: ViewSink) -> Result<Box<dyn Any>, SessionsError> {
        let user = self.enter(id);
        self.release_created(id);
        let (turn, view) = {
            let mut state = self.state.borrow_mut();
            state.last_view += 1;
            let view = state.last_view;
            (Rc::clone(state.turns.entry(id).or_default()), view)
        };
        let _turn = turn.lock().await;
        let (snapshot, later) = self.show(id, tail, (view, Rc::clone(&sink))).await?;
        sink(ViewEvent::Snapshot(snapshot));
        for update in later {
            sink(ViewEvent::Update(update));
        }
        Ok(Box::new(OpenHandle { view, user }))
    }

    fn watch_facts(&self, sink: FactSink) -> Box<dyn Any> {
        let (id, open) = {
            let mut state = self.state.borrow_mut();
            state.last_watch += 1;
            let id = state.last_watch;
            state.watches.push((id, Rc::clone(&sink)));
            let sessions = state.sessions.iter();
            let open: Vec<Fact> = sessions.map(|(id, known)| known.mirror.opened(*id)).collect();
            (id, open)
        };
        for fact in open {
            sink(fact);
        }
        Box::new(Watch {
            client: self.this.clone(),
            id,
        })
    }

    async fn request_extension(&self, params: RequestExtensionParams) -> Result<serde_json::Value, SessionsError> {
        let ExtensionResult(value) = answer!(self, RequestExtension(params))?;
        Ok(value)
    }

    async fn events_before(
        &self,
        id: SessionId,
        before: Option<EventNumber>,
        limit: usize,
    ) -> Result<Vec<StoredEvent>, SessionsError> {
        let params = ListEventsParams {
            session_id: id,
            before,
            limit: page_limit(limit),
        };
        Ok(answer!(self, ListEvents(params))?.events)
    }

    async fn input(&self, id: SessionId, input: Input) -> Result<InputId, SessionsError> {
        if *input.source() != InputSource::User || input.kind() != InputKind::Message {
            return Err("only the server part of a plugin can notify the model".into());
        }
        let model_content = (input.model_content() != input.content()).then(|| input.model_content().to_vec());
        let params = InputParams {
            session_id: id,
            content: input.content().to_vec(),
            model_content,
        };
        Ok(answer!(self, Input(params))?.input_id)
    }

    fn cancel(&self, id: SessionId) {
        self.notify(ClientNotification::Cancel(SessionParams { session_id: id }));
    }

    fn background(&self, id: SessionId) {
        self.notify(ClientNotification::Background(SessionParams { session_id: id }));
    }

    async fn idle(&self, id: SessionId) -> Result<(), SessionsError> {
        answer!(self, WaitForIdle(SessionParams { session_id: id })).map(drop)
    }

    async fn set_settings(&self, id: SessionId, settings: SessionSettings) -> Result<(), SessionsError> {
        let params = SetSettingsParams {
            session_id: id,
            settings,
        };
        answer!(self, SetSettings(params)).map(drop)
    }

    async fn rename(&self, id: SessionId, title: SessionTitle) -> Result<(), SessionsError> {
        answer!(self, RenameSession(RenameSessionParams { session_id: id, title })).map(drop)
    }

    async fn put_blob(&self, id: SessionId, bytes: Vec<u8>) -> Result<Blob, SessionsError> {
        answer!(
            self,
            PutBlob(PutBlobParams {
                session_id: id,
                data: bytes
            })
        )
    }

    async fn get_blob(&self, id: SessionId, blob: Blob) -> Result<Vec<u8>, SessionsError> {
        Ok(answer!(self, GetBlob(GetBlobParams { session_id: id, blob }))?.data)
    }

    async fn remove_input(&self, id: SessionId, input_id: InputId) -> Result<bool, SessionsError> {
        let params = RemoveInputParams {
            session_id: id,
            input_id,
        };
        Ok(answer!(self, RemoveInput(params))?.removed)
    }

    async fn respond(
        &self,
        id: SessionId,
        interaction_id: InteractionId,
        response: InteractionResponse,
    ) -> Result<(), SessionsError> {
        let params = InteractionRespondParams {
            session_id: id,
            interaction_id,
            response,
        };
        answer!(self, InteractionRespond(params)).map(drop)
    }

    async fn stop_job(&self, id: SessionId, job_id: &str) -> Result<(), SessionsError> {
        let params = StopJobParams {
            session_id: id,
            job_id: JobId(job_id.to_owned()),
        };
        answer!(self, StopJob(params)).map(drop)
    }

    async fn close(&self, id: SessionId) -> Result<(), SessionsError> {
        answer!(self, CloseSession(SessionParams { session_id: id })).map(drop)
    }

    async fn catalog(&self, all: bool) -> Result<ListCatalogResult, SessionsError> {
        answer!(self, ListCatalog(ListCatalogParams { all }))
    }

    async fn login(&self, provider: String) -> Result<LoginResult, SessionsError> {
        let _starting = self.starting_login();
        let started = answer!(self, Login(LoginParams { provider }))?;
        self.login_started(started.login_id);
        Ok(started)
    }

    async fn wait_for_login(&self, id: LoginId) -> Result<LoginOutcome, SessionsError> {
        let ended = {
            let mut state = self.state.borrow_mut();
            match state.logins.remove(&id) {
                Some(Login::Ended(outcome)) => return Ok(outcome),
                Some(Login::Running) => {
                    let (end, ended) = oneshot::channel();
                    state.logins.insert(id, Login::Waiting(end));
                    ended
                }
                Some(Login::Waiting(_) | Login::Early(_)) | None => {
                    return Err(format!("no login {} is in progress", id.0).into());
                }
            }
        };
        ended.await.map_err(|_| "the server ended the connection".into())
    }

    fn cancel_login(&self, id: LoginId) {
        // The login ended, so it has nothing to stop.
        self.post(ClientRequest::CancelLogin(CancelLoginParams { login_id: id }));
    }

    async fn mcp_login(&self, id: SessionId, server: String) -> Result<McpLoginResult, SessionsError> {
        let _starting = self.starting_login();
        let started = answer!(self, McpLogin(McpLoginParams { session_id: id, server }))?;
        self.login_started(started.login_id);
        Ok(started)
    }

    async fn complete_mcp_login(&self, id: LoginId, redirect_url: &str) -> Result<(), SessionsError> {
        let params = McpCompleteLoginParams {
            login_id: id,
            redirect_url: redirect_url.to_owned(),
        };
        answer!(self, McpCompleteLogin(params)).map(drop)
    }

    fn cancel_mcp_login(&self, id: LoginId) {
        // The login ended, so it has nothing to stop.
        self.post(ClientRequest::McpCancelLogin(CancelLoginParams { login_id: id }));
    }

    async fn mcp_logout(&self, id: SessionId, server: String) -> Result<(), SessionsError> {
        answer!(self, McpLogout(McpLogoutParams { session_id: id, server })).map(drop)
    }

    async fn set_api_key(&self, params: SetApiKeyParams) -> Result<(), SessionsError> {
        answer!(self, SetApiKey(params)).map(drop)
    }

    async fn logout(&self, provider: String) -> Result<(), SessionsError> {
        answer!(self, Logout(LogoutParams { provider })).map(drop)
    }

    async fn list_plugins(&self) -> Result<ListPluginsResult, SessionsError> {
        let mut listed = answer!(self, ListPlugins(EmptyParams {}))?;
        let state = self.state.borrow();
        for plugin in &mut listed.plugins {
            let failure = plugin.name.as_ref().and_then(|name| state.failed_parts.get(name));
            if let Some(error) = failure
                && matches!(plugin.load, PluginLoad::Loaded { .. })
            {
                plugin.load = PluginLoad::Failed { error: error.clone() };
            }
        }
        Ok(listed)
    }

    async fn sync_plugins(&self) -> Result<SyncPluginsResult, SessionsError> {
        answer!(self, SyncPlugins(EmptyParams {}))
    }

    async fn check_plugins(&self, params: CheckPluginsParams) -> Result<CheckPluginsResult, SessionsError> {
        answer!(self, CheckPlugins(params))
    }

    async fn apply_plugins(&self, params: ApplyPluginsParams) -> Result<(), SessionsError> {
        answer!(self, ApplyPlugins(params)).map(drop)
    }

    async fn find_plugins(&self, params: FindPluginsParams) -> Result<FindPluginsResult, SessionsError> {
        answer!(self, FindPlugins(params))
    }

    async fn add_plugins(&self, params: AddPluginsParams) -> Result<AddPluginsResult, SessionsError> {
        answer!(self, AddPlugins(params))
    }

    async fn remove_plugin(&self, params: RemovePluginParams) -> Result<(), SessionsError> {
        answer!(self, RemovePlugin(params)).map(drop)
    }
}
