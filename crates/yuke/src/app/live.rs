//! One open session: a task that runs its turns, and the parts that the app shares with that task.

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use yuke_protocol::{
    BackgroundUpdate, CommitEvent, ExtensionRequestParams, ExtensionState, Input, InputAccepted, InputId, InputRemoved,
    InteractionClosed, InteractionId, InteractionRequest, InteractionRequested, InteractionResponse, Job, JobUpdate,
    LiveUpdate, McpServer, McpServerState, ModelReference, NoticeLevel, NoticeParams, SessionEvent, SessionId,
    SessionOpened, SessionSettings, SessionSnapshot, SessionState, SessionSummary, SessionUpdate, StateUpdate,
    StoredEvent,
};

use async_trait::async_trait;
use tokio::sync::{Notify, oneshot, watch};
use tokio::task::JoinHandle;
use yuke_agent::{EventPage, Loaded, Session, SessionError, SessionObserver, StoreError};
use yuke_ai::ToolDefinition;
use yuke_engine::{CancellationToken, Driver, MediaStore, ModelAccess, Toolset, chain_text};
use yuke_js::{Handle, RequestFailure, ScriptSession, ScriptTool, SessionHost, ViewEvent, ViewSink};
use yuke_mcp::{McpTool, OnChange, Servers, Services};

use super::facts::Facts;
use super::sessions::SessionService;
use super::trust;
use super::unsaved::Unsaved;
use super::{AppError, Observer, RunMode, SOURCE, Shared, model_of, save_settings};
use crate::config::read_json;
use crate::prompt::deferred_tools;

/// An open session.
pub(super) struct LiveSession {
    parts: Rc<Parts>,
    /// The task that runs the turns. The close takes it.
    task: RefCell<Option<JoinHandle<()>>>,
}

/// The parts of an open session that the app and the task of the session share.
struct Parts {
    /// A turn holds the lock for its whole run, so new settings never meet a turn.
    session: Arc<tokio::sync::Mutex<Session>>,
    /// The cancellation token of the running turn, or `None` while the session is idle.
    turn: RefCell<Option<CancellationToken>>,
    /// The host of the tools. The `closed` token of the host ends the task,
    /// and the token of each turn is a child of that token.
    host: Rc<Host>,
    /// The session of the plugins. Each turn takes its tools. A reload replaces it while it holds the session lock.
    script: RefCell<Rc<ScriptSession>>,
    /// The MCP servers of the session. Each turn takes their tools.
    servers: Servers,
}

impl LiveSession {
    /// Open the plugins of `session`, and start its task, which runs its turns. The open does not wait for the plugins;
    /// the first turn does.
    pub(super) async fn start(
        session: Session,
        runtime: &Handle,
        shared: Rc<Shared>,
        service: Weak<SessionService>,
    ) -> Result<LiveSession, AppError> {
        let folder = session.settings().folder.clone();
        let settings = RefCell::new(session.settings().clone());
        let parent = session.parent();
        let id = session.id();
        let saved = Cell::new(session.is_saved());
        let session = Arc::new(tokio::sync::Mutex::new(session));
        let host = Rc::new(Host {
            settings,
            parent,
            saved,
            output: Rc::new(Output::new(
                id,
                Rc::clone(&shared.observer),
                Rc::clone(&shared.last_question),
                Rc::clone(&shared.facts),
            )),
            shared,
            service,
            wake: Notify::new(),
            released: Notify::new(),
            accepted: Cell::new(0),
            handled: watch::Sender::new(0),
            closed: CancellationToken::new(),
            ended: CancellationToken::new(),
            session: Arc::downgrade(&session),
        });
        let script = runtime
            .open_session(Rc::clone(&host) as Rc<dyn SessionHost>)
            .await
            .map_err(|error| AppError::Internal(chain_text(&error)))?;
        let servers = start_servers(&host, &folder);
        let parts = Rc::new(Parts {
            session,
            turn: RefCell::default(),
            host,
            script: RefCell::new(Rc::new(script)),
            servers,
        });
        Ok(LiveSession {
            task: RefCell::new(Some(tokio::task::spawn_local(Rc::clone(&parts).run()))),
            parts,
        })
    }

    /// Save `input`, show it to the views, and wake the task. The task runs a turn when the session is idle.
    pub(super) async fn accept(&self, input: Input) -> Result<InputId, StoreError> {
        self.parts.host.accept(input).await
    }

    /// Write the session to the store, unless the store holds it.
    pub(super) async fn save(&self) -> Result<(), StoreError> {
        self.parts.host.save().await
    }

    /// Whether the store holds the session.
    pub(super) fn is_saved(&self) -> bool {
        self.parts.host.saved.get()
    }

    /// The events of `page`, also of an unsaved session.
    pub(super) async fn events(&self, page: EventPage) -> Result<Vec<StoredEvent>, StoreError> {
        Ok(self.parts.host.load(page).await?.events)
    }

    /// The facts of the session from memory, as the store gives them. An unsaved session has no title, because a rename
    /// saves it.
    pub(super) fn summary(&self) -> SessionSummary {
        let host = &self.parts.host;
        let settings = host.settings.borrow();
        let id = host.output.session;
        SessionSummary {
            session_id: id,
            model: settings.model.clone(),
            folder: settings.folder.clone(),
            title: None,
            created_at: id.created_at(),
            updated_at: id.created_at(),
            fork_of: None,
            parent: host.parent,
        }
    }

    /// Remove the pending input `input_id`, and tell the views. Return `false` when the input is not pending. An
    /// unsaved session has no input.
    // A removal between the take of a turn and the commit of its input fails that commit. The window is a few store
    // reads, or an `input.before` hook of a later input, so the session recovers instead of a lock.
    pub(super) async fn remove_input(&self, input_id: InputId) -> Result<bool, StoreError> {
        let host = &self.parts.host;
        if !host.saved.get() {
            return Ok(false);
        }
        match host.shared.store.remove_input(host.output.session, input_id).await {
            Ok(()) => {}
            Err(StoreError::InputNotPending(_)) => return Ok(false),
            Err(error) => return Err(error),
        }
        host.output
            .publish(SessionUpdate::Live(LiveUpdate::InputRemoved(InputRemoved { input_id })));
        Ok(true)
    }

    /// Wait until the session runs no turn and has handled each input that it accepted before the call, or until its
    /// close. A failed turn counts as handled, and its input waits for the next wake.
    pub(super) async fn idle(&self) {
        let host = &self.parts.host;
        let accepted = host.accepted.get();
        let mut handled = host.handled.subscribe();
        loop {
            if *handled.borrow_and_update() >= accepted && self.state() == SessionState::Idle {
                return;
            }
            tokio::select! {
                // The host owns the sender, so the channel stays open while `idle` runs.
                Ok(()) = handled.changed() => {}
                () = host.closed.cancelled() => return,
            }
        }
    }

    /// [`LiveSession::idle`] for a client: at a close it also waits for the last update of the session, so the client reads
    /// the end of the turn and of the session before the answer.
    pub(super) async fn idle_for_client(&self) {
        self.idle().await;
        let host = &self.parts.host;
        if host.closed.is_cancelled() {
            host.ended.cancelled().await;
        }
    }

    /// Tell the task that the last holder left, so it reports when the session has no work. The waiting input stays.
    pub(super) fn release(&self) {
        self.parts.host.released.notify_one();
    }

    /// The MCP servers of the session.
    pub(super) fn servers(&self) -> &Servers {
        &self.parts.servers
    }

    /// Each MCP server of the session and its state.
    pub(super) fn mcp_servers(&self) -> Vec<McpServer> {
        self.parts.servers.states()
    }

    /// The lock of the session, so no turn starts while the caller holds it. `None` while a turn runs or starts.
    pub(super) fn try_hold(&self) -> Option<tokio::sync::OwnedMutexGuard<Session>> {
        Arc::clone(&self.parts.session).try_lock_owned().ok()
    }

    /// Wait for the end of the turn that runs now.
    pub(super) async fn turn_end(&self) {
        drop(self.parts.session.lock().await);
    }

    /// The session of the plugins now.
    pub(super) fn script_session(&self) -> Rc<ScriptSession> {
        Rc::clone(&self.parts.script.borrow())
    }

    /// Open the plugins of the session in the JavaScript runtime `runtime`. The session keeps its host and its jobs.
    pub(super) async fn open_plugins(&self, runtime: &Handle) -> Result<ScriptSession, AppError> {
        runtime
            .open_session(Rc::clone(&self.parts.host) as Rc<dyn SessionHost>)
            .await
            .map_err(|error| AppError::Internal(chain_text(&error)))
    }

    /// Give the next turn the tools and hooks of `script`, and close the old plugins. The caller holds the guard of
    /// [`LiveSession::try_hold`], so no turn uses the old plugins.
    pub(super) async fn replace_plugins(&self, script: ScriptSession) {
        let old = std::mem::replace(&mut *self.parts.script.borrow_mut(), Rc::new(script));
        close_plugins(&self.parts.host.shared, &old).await;
    }

    /// Tell the watches of the facts, or only the watch `only`, that the session is open.
    pub(super) fn announce(&self, only: Option<u64>) {
        self.parts
            .host
            .output
            .announce(self.parts.host.parent, &self.jobs(), only);
    }

    /// Whether a turn runs.
    pub(super) fn state(&self) -> SessionState {
        if self.parts.turn.borrow().is_some() {
            SessionState::Running
        } else {
            SessionState::Idle
        }
    }

    /// Give `response` to the open question `id`.
    pub(super) fn answer(&self, id: InteractionId, response: InteractionResponse) -> Result<(), AppError> {
        self.parts.host.output.answer_question(id, response)
    }

    /// Cancel the running turn.
    pub(super) fn cancel(&self) {
        if let Some(token) = self.parts.turn.borrow().as_ref() {
            token.cancel();
        }
    }

    /// Watch the session: `sink` receives its snapshot with the saved events of `page`, then each later update that the
    /// snapshot does not hold, until the drop of the result.
    pub(super) async fn view(&self, page: EventPage, audience: Audience, sink: ViewSink) -> Result<View, AppError> {
        let host = &self.parts.host;
        // The drop of the view removes its listener, also after a failed read.
        let view = host.output.watch(audience, sink);
        // Before the read, so a later change of the settings comes as a saved event in the page or after it.
        let settings = host.settings.borrow().clone();
        let loaded = host.load(page).await?;
        self.show(view.id, settings, loaded);
        Ok(view)
    }

    /// Watch the session from now on, with a snapshot of its live state. The snapshot holds no saved event and no
    /// pending input, because it does not wait for the store.
    pub(super) fn view_from_now(&self, sink: ViewSink) -> View {
        let host = &self.parts.host;
        let view = host.output.watch(Audience::Client, sink);
        let settings = host.settings.borrow().clone();
        let nothing = Loaded {
            events: Vec::new(),
            pending: Vec::new(),
        };
        self.show(view.id, settings, nothing);
        view
    }

    /// Send the listener `id` a snapshot of `settings`, `loaded`, and the live state.
    fn show(&self, id: u64, settings: SessionSettings, loaded: Loaded) {
        self.parts.host.output.show(id, settings, loaded, || LiveNow {
            parent: self.parent(),
            state: self.state(),
            jobs: self.jobs(),
            servers: self.mcp_servers(),
        });
    }

    /// The session that this session works for.
    pub(super) fn parent(&self) -> Option<SessionId> {
        self.parts.host.parent
    }

    /// Save `settings`. It fails while a turn runs or input waits, and it never waits for a turn. The session keeps its
    /// system prompt.
    pub(super) async fn set_settings(&self, settings: SessionSettings) -> Result<(), AppError> {
        let Ok(mut session) = self.parts.session.try_lock() else {
            return Err(AppError::Busy);
        };
        let host = &self.parts.host;
        let output = &host.output;
        // The session lock keeps a later input on the new settings.
        if host.has_pending_input().await? {
            return Err(AppError::Busy);
        }
        recover(&mut session, output).await?;
        let saved = save_settings(&mut session, settings, &host.shared).await?;
        host.settings.borrow_mut().clone_from(session.settings());
        output.publish(SessionUpdate::Saved(saved));
        Ok(())
    }

    /// The running background jobs, oldest first.
    pub(super) fn jobs(&self) -> Vec<Job> {
        self.parts
            .host
            .shared
            .processes
            .jobs()
            .running(self.parts.host.output.session)
    }

    /// Stop the running turn, and start no other.
    pub(super) fn stop(&self) {
        self.parts.host.closed.cancel();
    }

    /// Stop the running turn, wait for the task to end, end the views of the plugins, stop the jobs, and end the views
    /// of the clients. Waiting input stays saved and starts no turn.
    pub(super) async fn close(&self) {
        self.stop();
        let task = self.task.borrow_mut().take();
        if let Some(task) = task
            && let Err(error) = task.await
        {
            self.parts.host.shared.warn(&format!("A session task failed: {error}"));
        }
        // After the last update of the turn, and before the plugin cleanup, which can wait for the end of a handle.
        self.parts.host.output.end_views();
        // The task ends first, so no turn takes the tools of the closed plugins.
        let script = Rc::clone(&self.parts.script.borrow());
        close_plugins(&self.parts.host.shared, &script).await;
        self.parts
            .host
            .shared
            .processes
            .jobs()
            .close_session(self.parts.host.output.session)
            .await;
        self.parts
            .host
            .shared
            .cancel_mcp_logins(self.parts.host.output.session, None);
        self.parts.servers.close().await;
        // The clients also get the ends of the jobs.
        self.parts.host.output.end_clients();
        self.parts.host.ended.cancel();
    }
}

/// Close the plugins `script` of a session. A failure is a warning.
pub(super) async fn close_plugins(shared: &Shared, script: &ScriptSession) {
    if let Err(error) = script.close().await {
        shared.warn(&format!(
            "The plugins of a session did not close: {}",
            chain_text(&error)
        ));
    }
}

// A session that the app drops without a close still ends its views, its task, and its turn.
impl Drop for LiveSession {
    fn drop(&mut self) {
        self.parts.host.output.end_views();
        self.parts.host.output.end_clients();
        self.parts.host.closed.cancel();
    }
}

/// The updates of one session on their way to its views.
struct Output {
    session: SessionId,
    observer: Rc<dyn Observer>,
    sent: RefCell<Sent>,
    facts: Rc<Facts>,
    /// The id of the last question of any session, so an id names one question also after a close and a load.
    last_question: Rc<Cell<u64>>,
}

/// The live state of a session that its output does not keep.
struct LiveNow {
    parent: Option<SessionId>,
    state: SessionState,
    jobs: Vec<Job>,
    servers: Vec<McpServer>,
}

/// The state of the session output.
struct Sent {
    /// Whether a turn runs, from the last published state, so a fact of the open agrees with the updates.
    running: bool,
    /// The start of the running turn.
    started_at: Option<u64>,
    /// The work of the running turn that no event holds yet.
    unsaved: Unsaved,
    /// The views and the facts of the session have ended. Nothing announces the session again.
    ended: bool,
    /// The inputs that a published commit consumed or a published removal named. An `inputAccepted` can come after
    /// them, because the store saves an input before the server publishes it, so the output drops it.
    gone: HashSet<InputId>,
    /// The open questions that appear in snapshots and live updates.
    questions: BTreeMap<InteractionId, Question>,
    /// Whether a background request moves a job, as the last update told.
    background: bool,
    /// The state of each plugin that shows one, with the open of the plugins that set it.
    extensions: BTreeMap<String, (u64, serde_json::Value)>,
    /// The listener of each view.
    listeners: Vec<Listener>,
    /// The id of the last view.
    last_view: u64,
}

/// Who reads a view. The close of a session ends the views of the plugins first, because the cleanup of a plugin can
/// wait for the end of its handle. The views of the clients also get the ends of the jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Audience {
    Plugin,
    Client,
}

impl Sent {
    /// Whether `update` goes out. A late `inputAccepted` of an input that left does not.
    fn admit(&mut self, update: &SessionUpdate) -> bool {
        match update {
            SessionUpdate::Saved(StoredEvent {
                event: SessionEvent::Commit(CommitEvent { consumed, .. }),
                ..
            }) => self.gone.extend(consumed.iter().map(|input| input.id)),
            SessionUpdate::Live(LiveUpdate::InputRemoved(InputRemoved { input_id })) => {
                self.gone.insert(*input_id);
            }
            SessionUpdate::Live(LiveUpdate::InputAccepted(InputAccepted { input_id, .. })) => {
                return !self.gone.contains(input_id);
            }
            _ => {}
        }
        true
    }

    /// The updates that show the session: its open, `settings`, the events and pending inputs of `loaded`, the live state of
    /// `now`, the open questions, and the unsaved work of the turn.
    fn snapshot(&self, settings: SessionSettings, loaded: Loaded, now: LiveNow) -> Vec<SessionUpdate> {
        let LiveNow {
            parent,
            state,
            jobs,
            servers,
        } = now;
        let mut updates = vec![
            SessionUpdate::Live(LiveUpdate::Opened(SessionOpened { parent })),
            SessionUpdate::Live(LiveUpdate::Settings(settings)),
        ];
        updates.extend(loaded.events.into_iter().map(SessionUpdate::Saved));
        updates.push(SessionUpdate::Live(LiveUpdate::State(StateUpdate {
            state,
            started_at: self.started_at,
        })));
        updates.extend(loaded.pending.into_iter().map(|pending| {
            SessionUpdate::Live(LiveUpdate::InputAccepted(InputAccepted {
                input_id: pending.id,
                input: pending.input,
            }))
        }));
        updates.extend(
            jobs.into_iter()
                .map(|job| SessionUpdate::Live(LiveUpdate::Job(JobUpdate { job }))),
        );
        if self.background {
            updates.push(SessionUpdate::Live(LiveUpdate::Background(BackgroundUpdate {
                available: true,
            })));
        }
        updates.extend(
            servers
                .into_iter()
                .map(|server| SessionUpdate::Live(LiveUpdate::McpServer(server))),
        );
        updates.extend(self.extensions.iter().map(|(extension, (_, state))| {
            SessionUpdate::Live(LiveUpdate::ExtensionState(ExtensionState {
                extension: extension.clone(),
                state: Some(state.clone()),
            }))
        }));
        updates.extend(self.questions.iter().map(|(id, question)| {
            SessionUpdate::Live(LiveUpdate::InteractionRequested(InteractionRequested {
                interaction_id: *id,
                source: question.source.clone(),
                request: question.request.clone(),
            }))
        }));
        updates.extend(self.unsaved.updates());
        updates.push(SessionUpdate::Live(LiveUpdate::Loaded));
        updates
    }
}

/// The listener of a view of a session.
struct Listener {
    id: u64,
    audience: Audience,
    sink: ViewSink,
    /// The updates that wait for the snapshot of a read, or `None` while no read runs.
    waiting: Option<Vec<SessionUpdate>>,
}

/// A view of an open session. Its drop ends it.
pub(crate) struct View {
    output: Weak<Output>,
    id: u64,
}

impl Drop for View {
    fn drop(&mut self) {
        if let Some(output) = self.output.upgrade() {
            output
                .sent
                .borrow_mut()
                .listeners
                .retain(|listener| listener.id != self.id);
        }
    }
}

/// Move the saved events of `updates`, which came during the read of `loaded`, to its end, because the unsaved work of the
/// snapshot can belong to them. Give the updates that add to the snapshot: not the acceptance of an input that it shows as
/// pending or consumed, and not an update of the unsaved work, which the snapshot has already.
fn after(loaded: &mut Loaded, mut updates: Vec<SessionUpdate>) -> Vec<SessionUpdate> {
    let last = loaded.events.last().map(|event| event.event_number);
    updates.retain(|update| match update {
        SessionUpdate::Saved(event) => {
            if last.is_none_or(|last| event.event_number > last) {
                loaded.events.push(event.clone());
            }
            false
        }
        SessionUpdate::Live(_) => !Unsaved::covers(update),
    });
    let mut known: HashSet<InputId> = loaded.pending.iter().map(|pending| pending.id).collect();
    for event in &loaded.events {
        if let SessionEvent::Commit(CommitEvent { consumed, .. }) = &event.event {
            known.extend(consumed.iter().map(|input| input.id));
            // An event that came during the read can consume an input that the read still saw.
            loaded
                .pending
                .retain(|pending| consumed.iter().all(|input| input.id != pending.id));
        }
    }
    updates.retain(|update| match update {
        SessionUpdate::Live(LiveUpdate::InputAccepted(InputAccepted { input_id, .. })) => !known.contains(input_id),
        _ => true,
    });
    updates
}

/// An open question of the session.
struct Question {
    source: String,
    request: InteractionRequest,
    /// Takes the answer of the user.
    answer: oneshot::Sender<InteractionResponse>,
}

impl Output {
    /// The output of the session `session`. The observer gets its notices and the requests of its plugins.
    fn new(session: SessionId, observer: Rc<dyn Observer>, last_question: Rc<Cell<u64>>, facts: Rc<Facts>) -> Self {
        Output {
            session,
            observer,
            facts,
            sent: RefCell::new(Sent {
                running: false,
                started_at: None,
                unsaved: Unsaved::default(),
                ended: false,
                gone: HashSet::new(),
                questions: BTreeMap::new(),
                background: false,
                extensions: BTreeMap::new(),
                listeners: Vec::new(),
                last_view: 0,
            }),
            last_question,
        }
    }

    /// Send `update` to each listener. A listener gets it after a read that runs for it.
    fn publish(&self, update: SessionUpdate) {
        let sinks: Vec<_> = {
            let mut sent = self.sent.borrow_mut();
            if !sent.admit(&update) {
                return;
            }
            if let SessionUpdate::Live(LiveUpdate::State(StateUpdate { state, started_at })) = &update {
                sent.running = *state == SessionState::Running;
                sent.started_at = *started_at;
            }
            sent.unsaved.apply(&update);
            sent.listeners
                .iter_mut()
                .filter_map(|listener| {
                    if let Some(waiting) = &mut listener.waiting {
                        waiting.push(update.clone());
                        None
                    } else {
                        Some(Rc::clone(&listener.sink))
                    }
                })
                .collect()
        };
        self.facts.update(self.session, &update);
        if let Some((last, others)) = sinks.split_last() {
            for sink in others {
                sink(ViewEvent::Update(update.clone()));
            }
            last(ViewEvent::Update(update));
        }
    }

    /// Add a listener with `sink`. It keeps the updates until [`Output::show`] sends its snapshot.
    fn watch(self: &Rc<Self>, audience: Audience, sink: ViewSink) -> View {
        let mut sent = self.sent.borrow_mut();
        sent.last_view += 1;
        let id = sent.last_view;
        sent.listeners.push(Listener {
            id,
            audience,
            sink,
            waiting: Some(Vec::new()),
        });
        View {
            output: Rc::downgrade(self),
            id,
        }
    }

    /// Send the listener `id` its snapshot of `settings`, `loaded` and `now`, then the kept updates that add to it.
    /// `now` gives the live state for the snapshot.
    fn show(&self, id: u64, settings: SessionSettings, mut loaded: Loaded, now: impl FnOnce() -> LiveNow) {
        let mut sent = self.sent.borrow_mut();
        let Some(listener) = sent.listeners.iter_mut().find(|listener| listener.id == id) else {
            return;
        };
        let (sink, waiting) = (Rc::clone(&listener.sink), listener.waiting.take().unwrap_or_default());
        let kept = after(&mut loaded, waiting);
        let updates = sent.snapshot(settings, loaded, now());
        drop(sent);
        sink(ViewEvent::Snapshot(SessionSnapshot { updates }));
        for update in kept {
            sink(ViewEvent::Update(update));
        }
    }

    /// End the views of the plugins, and tell each watch of the facts that the session closed.
    fn end_views(&self) {
        self.sent.borrow_mut().ended = true;
        self.facts.closed(self.session);
        self.end(Audience::Plugin);
    }

    /// End the views of the clients.
    fn end_clients(&self) {
        self.end(Audience::Client);
    }

    /// Send each view of `audience` its end, and remove it. A later open of the session starts new views.
    fn end(&self, audience: Audience) {
        let views: Vec<_> = self
            .sent
            .borrow_mut()
            .listeners
            .extract_if(.., |listener| listener.audience == audience)
            .collect();
        for view in views {
            (view.sink)(ViewEvent::Closed);
        }
    }

    /// Tell the watches of the facts, or only the watch `only`, that the session is open with `parent` and `jobs`.
    fn announce(&self, parent: Option<SessionId>, jobs: &[Job], only: Option<u64>) {
        let (state, questions) = {
            let sent = self.sent.borrow();
            if sent.ended {
                return;
            }
            let state = if sent.running {
                SessionState::Running
            } else {
                SessionState::Idle
            };
            (state, sent.questions.keys().copied().collect::<Vec<_>>())
        };
        self.facts.opened(self.session, parent, state, jobs, &questions, only);
    }

    /// Tell whether a background request moves a job now. An equal value sends no update.
    fn set_background(&self, available: bool) {
        let before = std::mem::replace(&mut self.sent.borrow_mut().background, available);
        if before != available {
            self.publish(SessionUpdate::Live(LiveUpdate::Background(BackgroundUpdate {
                available,
            })));
        }
    }

    /// Set the state of the plugin `extension` to `state`, or remove it, for the open `owner` of the plugins. A state of a
    /// later open stays, and an equal state sends no update.
    fn set_extension_state(&self, owner: u64, extension: &str, state: Option<serde_json::Value>) {
        {
            let states = &mut self.sent.borrow_mut().extensions;
            let earlier = states.get(extension);
            if earlier.is_some_and(|(earlier, _)| *earlier > owner) {
                return;
            }
            let changed = earlier.map(|(_, state)| state) != state.as_ref();
            match &state {
                Some(state) => drop(states.insert(extension.to_owned(), (owner, state.clone()))),
                None => drop(states.remove(extension)),
            }
            if !changed {
                return;
            }
        }
        self.publish(SessionUpdate::Live(LiveUpdate::ExtensionState(ExtensionState {
            extension: extension.to_owned(),
            state,
        })));
    }

    /// Open the question `request` of `source`, and return its id and the receiver of its answer.
    fn open_question(
        &self,
        source: &str,
        request: InteractionRequest,
    ) -> (InteractionId, oneshot::Receiver<InteractionResponse>) {
        let mut sent = self.sent.borrow_mut();
        let id = InteractionId(self.last_question.get() + 1);
        self.last_question.set(id.0);
        let (answer, answered) = oneshot::channel();
        let update = LiveUpdate::InteractionRequested(InteractionRequested {
            interaction_id: id,
            source: source.to_owned(),
            request: request.clone(),
        });
        sent.questions.insert(
            id,
            Question {
                source: source.to_owned(),
                request,
                answer,
            },
        );
        drop(sent);
        self.publish(SessionUpdate::Live(update));
        (id, answered)
    }

    /// End the question `id` without an answer, when it is still open.
    fn close_question(&self, id: InteractionId) {
        let question = self.sent.borrow_mut().questions.remove(&id);
        if question.is_some() {
            let update = LiveUpdate::InteractionClosed(InteractionClosed { interaction_id: id });
            self.publish(SessionUpdate::Live(update));
        }
    }

    /// End the open question `id` with `response`.
    fn answer_question(&self, id: InteractionId, response: InteractionResponse) -> Result<(), AppError> {
        let mut sent = self.sent.borrow_mut();
        let Entry::Occupied(open) = sent.questions.entry(id) else {
            return Err(AppError::NoInteraction(id));
        };
        check_answer(&open.get().request, &response)?;
        let question = open.remove();
        let update = LiveUpdate::InteractionClosed(InteractionClosed { interaction_id: id });
        drop(sent);
        self.publish(SessionUpdate::Live(update));
        // The asker closes the question before it stops waiting, so an open question has a receiver.
        drop(question.answer.send(response));
        Ok(())
    }

    /// Send a notice of yuke about the session.
    fn notice(&self, level: NoticeLevel, text: &str) {
        self.observer.notice(NoticeParams {
            session_id: Some(self.session),
            level,
            source: SOURCE.to_owned(),
            text: text.to_owned(),
        });
    }
}

// A turn sends its updates through the output, so they wait while a view reads its snapshot.
impl SessionObserver for Output {
    fn update(&self, update: SessionUpdate) {
        self.publish(update);
    }
}

impl Parts {
    /// Run the task of the session. Each wake runs the pending input, until the app closes the session.
    async fn run(self: Rc<Self>) {
        // An open alone runs nothing, so a load only reads. The waiting input runs at the next wake.
        loop {
            tokio::select! {
                () = self.host.wake.notified() => {
                    let accepted = self.host.accepted.get();
                    self.run_waiting_turns().await;
                    self.host.handled.send_replace(accepted);
                    // A failure leaves its input saved for the next wake. A session with no holder gets no wake, so
                    // the countdown starts after a failure too.
                    if let Some(service) = self.host.service.upgrade() {
                        service.report_idle(self.host.output.session);
                    }
                }
                () = self.host.released.notified() => {
                    if let Some(service) = self.host.service.upgrade() {
                        service.report_idle(self.host.output.session);
                    }
                }
                () = self.host.closed.cancelled() => return,
            }
        }
    }

    /// The tools of the next turn: the tools of the plugins and of the MCP servers. The first turn waits for the plugins
    /// and the servers. A cancel or a close ends the wait, and the turn then ends as cancelled, so it needs no tool.
    async fn toolset(&self, script: &ScriptSession, token: &CancellationToken) -> Result<Toolset, String> {
        tokio::select! {
            tools = async {
                let tools = script.tools().await;
                self.servers.ready().await;
                tools
            } => toolset_of(tools, self.servers.tools(), &self.host.folder()),
            () = token.cancelled() => Ok(Toolset::new()),
        }
    }

    /// Mark a turn as running, tell the views, and give the token of the turn. `None` after the close.
    fn start_turn(&self) -> Option<CancellationToken> {
        let token = {
            let mut turn = self.turn.borrow_mut();
            if self.host.closed.is_cancelled() {
                return None;
            }
            let token = self.host.closed.child_token();
            *turn = Some(token.clone());
            token
        };
        if let Some(service) = self.host.service.upgrade() {
            service.touch(self.host.output.session);
        }
        self.host
            .output
            .publish(SessionUpdate::Live(LiveUpdate::State(StateUpdate {
                state: SessionState::Running,
                started_at: Some(crate::auth::millis(std::time::SystemTime::now())),
            })));
        Some(token)
    }

    /// Mark the session as idle, and tell the views.
    fn finish_turn(&self) {
        *self.turn.borrow_mut() = None;
        self.host
            .output
            .publish(SessionUpdate::Live(LiveUpdate::State(StateUpdate {
                state: SessionState::Idle,
                started_at: None,
            })));
    }

    /// Run one turn after another while input waits.
    async fn run_waiting_turns(&self) {
        let output = &self.host.output;
        loop {
            // A wake with no input must not prevent new settings.
            match self.host.has_pending_input().await {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    output.notice(NoticeLevel::Error, &chain_text(&error));
                    return;
                }
            }
            let mut session = self.session.lock().await;
            if let Err(error) = recover(&mut session, output).await {
                output.notice(NoticeLevel::Error, &chain_text(&error));
                return;
            }
            // The settings name the model and the folder, so each turn takes both from the settings of that moment.
            let model = match model_of(&session.settings().model, &self.host.shared) {
                Ok(model) => model,
                Err(error) => {
                    output.notice(NoticeLevel::Error, &chain_text(&error));
                    return;
                }
            };
            self.host.settings.borrow_mut().clone_from(session.settings());
            let Some(token) = self.start_turn() else {
                return;
            };
            // The session lock is held, so a reload cannot replace the plugins during this turn.
            let script = Rc::clone(&self.script.borrow());
            let toolset = self.toolset(&script, &token).await;
            let prepared = match toolset {
                Ok(toolset) => {
                    let mut sections = session.prompt().to_vec();
                    sections.extend(deferred_tools(&toolset));
                    script
                        .build_prompt(&sections, &token)
                        .await
                        .map(|prompt| (toolset, prompt))
                        .map_err(|error| chain_text(&error))
                }
                Err(error) => Err(error),
            };
            let ended = match prepared {
                Ok((toolset, prompt)) => {
                    let hooks = script.hooks(token.clone());
                    let shared = &self.host.shared;
                    let driver = Driver::new(&*shared.machine.transport, &model, &*shared.timer)
                        .toolset(&toolset)
                        .hooks(&hooks);
                    // The session saves a round failure as the end of the turn.
                    Some(
                        session
                            .turn(driver)
                            .input_hook(&hooks)
                            .prompt(prompt)
                            .observer(output.as_ref())
                            .cancellation_token(token)
                            .run()
                            .await,
                    )
                }
                Err(error) => {
                    output.notice(NoticeLevel::Error, &error);
                    None
                }
            };
            drop(session);
            self.finish_turn();
            // Without a turn, the input that waits runs at the next wake.
            let Some(ended) = ended else {
                return;
            };
            match ended {
                Ok(_) | Err(SessionError::Round(_) | SessionError::NoInput) => {}
                // A stale session recovers at the next wake, so a store failure does not repeat at once. A failed input
                // hook leaves its input pending for the next wake too.
                Err(error @ (SessionError::Store(_) | SessionError::Stale | SessionError::InputHook(_))) => {
                    output.notice(NoticeLevel::Error, &chain_text(&error));
                    return;
                }
            }
        }
    }
}

/// Recover a stale session, and publish the end of a turn that the store held as open.
async fn recover(session: &mut Session, output: &Output) -> Result<(), AppError> {
    if let Some(event) = session.recover().await? {
        output.publish(SessionUpdate::Saved(event));
    }
    Ok(())
}

/// The toolset of a turn from the tools of the plugins and of the MCP servers. The tools run in `folder`.
fn toolset_of(
    tools: Result<Vec<(ToolDefinition, ScriptTool)>, yuke_js::Error>,
    mcp: Vec<(ToolDefinition, McpTool)>,
    folder: &Path,
) -> Result<Toolset, String> {
    let mut toolset = Toolset::new();
    toolset.set_folder(folder.to_string_lossy());
    for (definition, tool) in tools.map_err(|error| chain_text(&error))? {
        toolset.add(definition, tool).map_err(|error| chain_text(&error))?;
    }
    for (definition, tool) in mcp {
        toolset.add(definition, tool).map_err(|error| chain_text(&error))?;
    }
    Ok(toolset)
}

/// The source of the questions about MCP servers.
const MCP_SOURCE: &str = "host:mcp";

/// Start the MCP servers of the user config and of `.mcp.json` in `folder` for the session of `host`. The project
/// servers start after the trust. Each change of a server state is a live update of the session.
fn start_servers(host: &Rc<Host>, folder: &Path) -> Servers {
    let output = Rc::clone(&host.output);
    let project = match read_json::<yuke_mcp::Config>(&folder.join(".mcp.json")) {
        Ok(project) => project.unwrap_or_default(),
        Err(error) => {
            output.notice(NoticeLevel::Error, &error);
            yuke_mcp::Config::default()
        }
    };
    let on_change: OnChange = Rc::new(move |server| {
        // The notice names the command of the TUI. It is also what the log of a `yuke -p` run shows.
        if server.state == McpServerState::NeedsLogin {
            output.notice(
                NoticeLevel::Warn,
                &format!("The MCP server {} needs a login: run /mcp", server.name),
            );
        }
        output.publish(SessionUpdate::Live(LiveUpdate::McpServer(server)));
    });
    let shared = &host.shared;
    let variable = |name: &str| (shared.machine.variable)(name).and_then(|value| value.into_string().ok());
    let user: Vec<_> = shared.mcp.servers.clone().into_iter().collect();
    let entries: Vec<_> = project.servers.clone().into_iter().collect();
    let trust = trust_of(Rc::clone(host), folder.to_owned(), project);
    let services = Services {
        media: Rc::clone(host) as Rc<dyn MediaStore>,
        http: Arc::clone(&shared.machine.http),
        data: shared.machine.paths.data.clone(),
    };
    Servers::start(&user, &entries, trust, &variable, folder, services, on_change)
}

/// Whether the user trusts the project servers `project` of `folder`: a kept confirm, or a yes to the question now. A
/// yes is kept. The close of the session ends the question.
async fn trust_of(host: Rc<Host>, folder: PathBuf, project: yuke_mcp::Config) -> bool {
    let output = &host.output;
    let data = &host.shared.machine.paths.data;
    let key = match trust::key(&folder, &project) {
        Ok(key) => key,
        Err(error) => {
            output.notice(
                NoticeLevel::Error,
                &format!("The project MCP servers have no key: {error}"),
            );
            return false;
        }
    };
    if trust::trusted(data, &key) {
        return true;
    }
    let question = trust::question(&folder, &project);
    if !trust::started(&host.ask(MCP_SOURCE, question, host.closed.clone()).await) {
        return false;
    }
    if let Err(error) = trust::trust(data, &key) {
        output.notice(
            NoticeLevel::Warn,
            &format!("yuke did not keep the trust of the MCP servers: {error}"),
        );
    }
    true
}

/// Closes an open question when its asker stops waiting.
struct OpenQuestion<'a> {
    output: &'a Output,
    id: InteractionId,
}

impl Drop for OpenQuestion<'_> {
    fn drop(&mut self) {
        self.output.close_question(self.id);
    }
}

/// Cancels a request of a plugin when its waiter stops waiting.
struct PendingRequest<'a> {
    observer: &'a dyn Observer,
    id: i64,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        self.observer.cancel_request(self.id);
    }
}

/// Fail an answer that does not fit `request`: not one answer per question, an option that its question does not
/// offer, more than one option without `multiple`, a typed text without `other`, or an answer with neither.
fn check_answer(request: &InteractionRequest, response: &InteractionResponse) -> Result<(), AppError> {
    let InteractionRequest::Questions { questions } = request;
    let InteractionResponse::Questions { answers } = response else {
        return Ok(());
    };
    let invalid = |text: String| Err(AppError::Invalid(text));
    if answers.len() != questions.len() {
        return invalid(format!(
            "the answer count {} is not the question count {}",
            answers.len(),
            questions.len()
        ));
    }
    for question in questions {
        let id = &question.id;
        let mut matching = answers.iter().filter(|answer| answer.id == *id);
        let (Some(answer), None) = (matching.next(), matching.next()) else {
            return invalid(format!("the question {id:?} has no single answer"));
        };
        if let Some(value) = answer
            .values
            .iter()
            .find(|value| !question.options.iter().any(|option| option.label == **value))
        {
            return invalid(format!("the question {id:?} offers no option {value:?}"));
        }
        if !question.multiple && answer.values.len() > 1 {
            return invalid(format!("the question {id:?} takes one option"));
        }
        if answer.other.is_some() && !question.other {
            return invalid(format!("the question {id:?} takes no typed text"));
        }
        if answer.values.is_empty() && answer.other.is_none() {
            return invalid(format!("the answer to the question {id:?} is empty"));
        }
    }
    Ok(())
}

/// The session of the tools: its folder, its blob store, and the input of its background jobs.
struct Host {
    /// The session of [`Parts`]. The plugins can keep the host after the close, which must free the session.
    session: std::sync::Weak<tokio::sync::Mutex<Session>>,
    /// Whether the store holds the session. Only [`Host::save`] sets it, so a call reads it without the lock.
    saved: Cell<bool>,
    /// The parent session.
    parent: Option<SessionId>,
    /// The settings of the session now. A saved change of the settings and each turn set them.
    settings: RefCell<SessionSettings>,
    shared: Rc<Shared>,
    /// The service of the open sessions, which closes the session after its countdown.
    service: Weak<SessionService>,
    output: Rc<Output>,
    /// Wakes the task to run the waiting input. Many wakes before the task runs count as one.
    wake: Notify,
    /// Tells the task that the last holder of the session left.
    released: Notify,
    /// The inputs that the session accepted.
    accepted: Cell<u64>,
    /// The accepted inputs at the start of the last run of the turns that ended.
    handled: watch::Sender<u64>,
    /// The close of the session. It ends each open question.
    closed: CancellationToken,
    /// The end of the close: each client got its last update.
    ended: CancellationToken,
}

impl Host {
    /// Write the session to the store, unless the store holds it.
    async fn save(&self) -> Result<(), StoreError> {
        // A turn runs only in a saved session, so the lock waits for no turn. A second caller finds the session saved.
        if !self.saved.get() {
            // The session closed before its save, so nothing can save it.
            let session = self.session.upgrade().ok_or(StoreError::NotFound)?;
            session.lock().await.save().await?;
            self.saved.set(true);
        }
        Ok(())
    }

    /// The events of `page` and the pending inputs. An unsaved session has its settings events in memory and no input.
    async fn load(&self, page: EventPage) -> Result<Loaded, StoreError> {
        if !self.saved.get()
            && let Some(shared) = self.session.upgrade()
        {
            let session = shared.lock().await;
            // A save can end while the lock waits.
            if !session.is_saved() {
                return Ok(Loaded {
                    events: page.select(&session.unsaved_events()).to_vec(),
                    pending: Vec::new(),
                });
            }
        }
        self.shared.store.load(self.output.session, page).await
    }

    /// Save `input`, show it to the views, and wake the task. The task runs a turn when the session is idle. The
    /// first input saves the session.
    async fn accept(&self, input: Input) -> Result<InputId, StoreError> {
        self.save().await?;
        let input_id = self
            .shared
            .store
            .accept_input(self.output.session, input.clone())
            .await?;
        self.output
            .publish(SessionUpdate::Live(LiveUpdate::InputAccepted(InputAccepted {
                input_id,
                input,
            })));
        self.accepted.set(self.accepted.get() + 1);
        self.wake.notify_one();
        Ok(input_id)
    }

    /// Whether an input of the session waits. An unsaved session has no input.
    async fn has_pending_input(&self) -> Result<bool, StoreError> {
        if !self.saved.get() {
            return Ok(false);
        }
        Ok(!self.shared.store.pending(self.output.session).await?.is_empty())
    }
}

#[async_trait(?Send)]
impl MediaStore for Host {
    async fn put_media(&self, bytes: Vec<u8>) -> Result<yuke_ai::Blob, Box<dyn std::error::Error + Send + Sync>> {
        self.save().await?;
        Ok(self.shared.store.put_blob(self.output.session, bytes).await?)
    }
}

#[async_trait(?Send)]
impl SessionHost for Host {
    fn session_id(&self) -> SessionId {
        self.output.session
    }

    fn parent(&self) -> Option<SessionId> {
        self.parent
    }

    fn folder(&self) -> PathBuf {
        self.settings.borrow().folder.clone()
    }

    fn is_closed(&self) -> bool {
        self.closed.is_cancelled()
    }

    fn job_changed(&self, job: Job) {
        self.output
            .publish(SessionUpdate::Live(LiveUpdate::Job(JobUpdate { job })));
    }

    fn background_changed(&self, available: bool) {
        self.output.set_background(available);
    }

    fn set_client_state(&self, owner: u64, extension: &str, state: Option<serde_json::Value>) {
        // The end of the session ends each state, and its last update tells it.
        if !self.closed.is_cancelled() {
            self.output.set_extension_state(owner, extension, state);
        }
    }

    async fn accept_input(&self, input: Input) {
        if let Err(error) = self.accept(input).await {
            self.output.notice(NoticeLevel::Error, &chain_text(&error));
        }
    }

    async fn ask(&self, source: &str, request: InteractionRequest, cancel: CancellationToken) -> InteractionResponse {
        let output = &self.output;
        if self.shared.mode == RunMode::Print {
            let InteractionRequest::Questions { questions } = &request;
            let headers = questions.iter().map(|question| question.header.as_str());
            output.notice(
                NoticeLevel::Warn,
                &format!(
                    "No client can answer the question of {source}: {}",
                    headers.collect::<Vec<_>>().join(", ")
                ),
            );
            return InteractionResponse::Cancelled;
        }
        let (id, answered) = output.open_question(source, request);
        // A dropped wait closes the question too, so an open question always has a waiter.
        let open = OpenQuestion { output, id };
        let response = tokio::select! {
            answered = answered => answered.unwrap_or(InteractionResponse::Cancelled),
            () = cancel.cancelled() => InteractionResponse::Cancelled,
            () = self.closed.cancelled() => InteractionResponse::Cancelled,
        };
        drop(open);
        response
    }

    async fn request(
        &self,
        extension: &str,
        request: String,
        data: serde_json::Value,
    ) -> Result<serde_json::Value, RequestFailure> {
        let params = ExtensionRequestParams {
            session_id: self.output.session,
            extension: extension.to_owned(),
            request,
            data,
        };
        let observer = self.output.observer.as_ref();
        let (id, answer) = observer.request(params).ok_or(RequestFailure::NoClient)?;
        // A dropped wait cancels the request. After an answer, the observer has forgotten the id.
        let pending = PendingRequest { observer, id };
        let answer = answer.await;
        drop(pending);
        match answer {
            Ok(answer) => answer.map_err(RequestFailure::Refused),
            Err(_) => Err(RequestFailure::Disconnected),
        }
    }

    fn model(&self, reference: &ModelReference) -> Result<ModelAccess, Box<dyn std::error::Error + Send + Sync>> {
        Ok(model_of(reference, &self.shared)?)
    }

    fn settings(&self) -> SessionSettings {
        self.settings.borrow().clone()
    }
}

#[cfg(test)]
mod tests {
    use yuke_ai::Block;

    use crate::app::{TokioTimer, open_store};
    use yuke_ai::scripted::ScriptedTransport;
    use yuke_protocol::{
        EventNumber, InputKind, InputSource, JobId, ModelReference, Question, QuestionAnswer, QuestionOption,
    };

    use super::*;
    use crate::app::App;
    use crate::testing::{Place, with_key};

    /// Drops each notice.
    struct Silent;

    impl Observer for Silent {
        fn notice(&self, _notice: NoticeParams) {}
    }

    fn output() -> Rc<Output> {
        Rc::new(Output::new(
            SessionId::generate(),
            Rc::new(Silent),
            Rc::default(),
            Rc::default(),
        ))
    }

    /// Keeps each update of a client view of one output, without the updates of its snapshot.
    struct Recorder {
        updates: Rc<RefCell<Vec<SessionUpdate>>>,
        _view: View,
    }

    impl Recorder {
        fn start(output: &Rc<Output>) -> Recorder {
            let updates = Rc::new(RefCell::new(Vec::new()));
            let kept = Rc::clone(&updates);
            let view = output.watch(
                Audience::Client,
                Rc::new(move |event| {
                    if let ViewEvent::Update(update) = event {
                        kept.borrow_mut().push(update);
                    }
                }),
            );
            output.show(view.id, settings(), nothing(), idle);
            Recorder { updates, _view: view }
        }
    }

    /// The read of a session without events and pending inputs.
    fn nothing() -> Loaded {
        Loaded {
            events: Vec::new(),
            pending: Vec::new(),
        }
    }

    /// The live state of an idle session without jobs and MCP servers.
    fn idle() -> LiveNow {
        LiveNow {
            parent: None,
            state: SessionState::Idle,
            jobs: Vec::new(),
            servers: Vec::new(),
        }
    }

    fn settings() -> SessionSettings {
        SessionSettings {
            model: ModelReference {
                provider: "minimax".to_owned(),
                model: "MiniMax-M3".to_owned(),
            },
            settings: yuke_ai::RequestSettings::new(),
            folder: PathBuf::from("/"),
        }
    }

    fn stored(number: u64) -> StoredEvent {
        StoredEvent {
            event_number: EventNumber(number),
            event: SessionEvent::Settings(settings()),
        }
    }

    fn saved(number: u64) -> SessionUpdate {
        SessionUpdate::Saved(stored(number))
    }

    fn removed(id: u64) -> SessionUpdate {
        SessionUpdate::Live(LiveUpdate::InputRemoved(InputRemoved { input_id: InputId(id) }))
    }

    /// A commit numbered `number` that consumed the input `input`.
    fn consuming(number: u64, input: u64) -> StoredEvent {
        StoredEvent {
            event_number: EventNumber(number),
            event: SessionEvent::Commit(CommitEvent {
                commit: yuke_engine::Commit::blocks(Vec::new()),
                consumed: vec![yuke_protocol::ConsumedInput {
                    id: InputId(input),
                    source: InputSource::User,
                    kind: InputKind::Message,
                    display_content: None,
                    block_count: 0,
                }],
            }),
        }
    }

    fn input() -> Input {
        Input::new(InputSource::User, InputKind::Message, vec![Block::user_text("go")]).unwrap()
    }

    fn accepted(id: u64) -> SessionUpdate {
        SessionUpdate::Live(LiveUpdate::InputAccepted(InputAccepted {
            input_id: InputId(id),
            input: input(),
        }))
    }

    fn job() -> SessionUpdate {
        SessionUpdate::Live(LiveUpdate::Job(JobUpdate { job: running_job() }))
    }

    fn running_job() -> Job {
        Job {
            id: JobId("job-1a2b".to_owned()),
            label: "sleep 30".to_owned(),
            state: yuke_protocol::JobState::Running,
            kind: yuke_protocol::JobKind::Process {
                command: "sleep 30".to_owned(),
                log: PathBuf::from("/tmp/job-1a2b.log"),
                exit_code: None,
            },
        }
    }

    /// A sink that keeps each event of its view.
    fn collector() -> (ViewSink, Rc<RefCell<Vec<ViewEvent>>>) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let kept = Rc::clone(&events);
        (Rc::new(move |event| kept.borrow_mut().push(event)), events)
    }

    #[test]
    fn a_view_can_change_output_and_answer_a_question_in_its_callback() {
        let output = output();
        let weak = Rc::downgrade(&output);
        let events = Rc::new(RefCell::new(Vec::new()));
        let kept = Rc::clone(&events);
        let sink: ViewSink = Rc::new(move |event| {
            let output = weak.upgrade().unwrap();
            drop(output.watch(Audience::Plugin, Rc::new(|_| {})));
            kept.borrow_mut().push(event.clone());
            if let ViewEvent::Update(SessionUpdate::Live(LiveUpdate::InteractionRequested(InteractionRequested {
                interaction_id,
                ..
            }))) = event
            {
                output
                    .answer_question(interaction_id, InteractionResponse::Cancelled)
                    .unwrap();
            }
        });
        let view = output.watch(Audience::Plugin, sink);
        output.show(view.id, settings(), nothing(), idle);
        let (id, mut answered) = output.open_question("guard", confirm());
        output.end_views();

        assert_eq!(answered.try_recv(), Ok(InteractionResponse::Cancelled));
        assert_eq!(
            *events.borrow(),
            [
                ViewEvent::Snapshot(SessionSnapshot {
                    updates: vec![
                        SessionUpdate::Live(LiveUpdate::Opened(SessionOpened { parent: None })),
                        SessionUpdate::Live(LiveUpdate::Settings(settings())),
                        SessionUpdate::Live(LiveUpdate::State(StateUpdate {
                            state: SessionState::Idle,
                            started_at: None
                        })),
                        SessionUpdate::Live(LiveUpdate::Loaded),
                    ],
                }),
                ViewEvent::Update(requested(id.0, confirm())),
                ViewEvent::Update(closed(id.0)),
                ViewEvent::Closed,
            ]
        );
    }

    #[test]
    fn a_view_gets_its_snapshot_then_only_the_kept_updates_that_it_does_not_hold() {
        let output = output();
        let recorder = Recorder::start(&output);
        let (sink, events) = collector();

        let view = output.watch(Audience::Plugin, sink);
        // The read holds the event 5 and the pending input 7.
        output.publish(accepted(7));
        output.publish(saved(5));
        output.publish(accepted(9));
        let loaded = Loaded {
            events: vec![stored(4), stored(5)],
            pending: vec![yuke_protocol::PendingInput {
                id: InputId(7),
                input: input(),
            }],
        };
        output.show(view.id, settings(), loaded, idle);
        output.publish(saved(6));
        drop(view);
        output.publish(saved(7));

        assert_eq!(
            *events.borrow_mut(),
            [
                ViewEvent::Snapshot(SessionSnapshot {
                    updates: vec![
                        SessionUpdate::Live(LiveUpdate::Opened(SessionOpened { parent: None })),
                        SessionUpdate::Live(LiveUpdate::Settings(settings())),
                        saved(4),
                        saved(5),
                        SessionUpdate::Live(LiveUpdate::State(StateUpdate {
                            state: SessionState::Idle,
                            started_at: None
                        })),
                        accepted(7),
                        SessionUpdate::Live(LiveUpdate::Loaded),
                    ],
                }),
                ViewEvent::Update(accepted(9)),
                ViewEvent::Update(saved(6)),
            ]
        );
        // The other view gets each update as it comes, and no snapshot of this one.
        assert_eq!(
            *recorder.updates.borrow_mut(),
            [accepted(7), saved(5), accepted(9), saved(6), saved(7)]
        );
    }

    #[test]
    fn a_view_drops_the_kept_acceptance_of_an_input_that_its_snapshot_shows_as_consumed() {
        let output = output();
        let (sink, events) = collector();

        let view = output.watch(Audience::Client, sink);
        // The read holds the commit 5, which consumed the input 8.
        output.publish(accepted(8));
        output.publish(saved(5));
        output.publish(saved(6));
        output.publish(job());
        let loaded = Loaded {
            events: vec![stored(4), consuming(5, 8)],
            pending: Vec::new(),
        };
        output.show(view.id, settings(), loaded, || LiveNow {
            state: SessionState::Running,
            jobs: vec![running_job()],
            ..idle()
        });

        assert_eq!(
            *events.borrow_mut(),
            [
                ViewEvent::Snapshot(SessionSnapshot {
                    updates: vec![
                        SessionUpdate::Live(LiveUpdate::Opened(SessionOpened { parent: None })),
                        SessionUpdate::Live(LiveUpdate::Settings(settings())),
                        saved(4),
                        SessionUpdate::Saved(consuming(5, 8)),
                        saved(6),
                        SessionUpdate::Live(LiveUpdate::State(StateUpdate {
                            state: SessionState::Running,
                            started_at: None
                        })),
                        job(),
                        SessionUpdate::Live(LiveUpdate::Loaded),
                    ],
                }),
                ViewEvent::Update(job()),
            ]
        );
    }

    fn answer(text: &str) -> SessionUpdate {
        SessionUpdate::Live(LiveUpdate::Model(yuke_protocol::DraftModelUpdate {
            draft_id: DRAFT.with(|draft| *draft),
            event: yuke_protocol::ModelUpdate::TextDelta(yuke_protocol::TextDelta {
                block_id: 0,
                text: text.to_owned(),
            }),
        }))
    }

    thread_local! {
        static DRAFT: yuke_protocol::DraftId = yuke_protocol::DraftId::generate();
    }

    #[test]
    fn a_view_that_joins_during_an_answer_gets_its_text_once_after_the_event_that_came_during_the_read() {
        let output = output();
        let started = SessionUpdate::Live(LiveUpdate::DraftStarted(yuke_protocol::DraftStarted {
            draft_id: DRAFT.with(|draft| *draft),
        }));
        let (sink, events) = collector();

        let view = output.watch(Audience::Client, sink);
        output.publish(SessionUpdate::Saved(consuming(5, 8)));
        output.publish(started.clone());
        output.publish(answer("Hello"));
        output.publish(answer(", you"));
        // The read saw the session before the event 5, with the input 8 still pending.
        let loaded = Loaded {
            events: vec![stored(4)],
            pending: vec![yuke_protocol::PendingInput {
                id: InputId(8),
                input: input(),
            }],
        };
        output.show(view.id, settings(), loaded, idle);
        output.publish(answer("!"));

        let events = events.borrow();
        let [ViewEvent::Snapshot(snapshot), ViewEvent::Update(later)] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!(
            snapshot.updates[2..4],
            [saved(4), SessionUpdate::Saved(consuming(5, 8))]
        );
        assert_eq!(
            snapshot.updates[5..],
            [started, answer("Hello, you"), SessionUpdate::Live(LiveUpdate::Loaded)]
        );
        assert_eq!(*later, answer("!"));
    }

    #[test]
    fn a_view_whose_read_starts_before_a_turn_gets_the_state_and_a_retry_only_in_its_snapshot() {
        let output = output();
        let running = SessionUpdate::Live(LiveUpdate::State(StateUpdate {
            state: SessionState::Running,
            started_at: Some(5),
        }));
        let failed = SessionUpdate::Live(LiveUpdate::RetryScheduled(yuke_protocol::RetryScheduled {
            after_ms: 0,
            error: "overloaded".to_owned(),
        }));
        let (sink, events) = collector();

        let view = output.watch(Audience::Client, sink);
        output.publish(running.clone());
        output.publish(failed.clone());
        output.show(view.id, settings(), nothing(), || LiveNow {
            state: SessionState::Running,
            ..idle()
        });

        // A state after the snapshot would end the unsaved work that a client keeps of it.
        let events = events.borrow();
        let [ViewEvent::Snapshot(snapshot)] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!(
            snapshot.updates[2..],
            [running, failed, SessionUpdate::Live(LiveUpdate::Loaded)]
        );
    }

    #[test]
    fn a_client_view_gets_the_updates_between_the_end_of_the_plugin_views_and_its_own_end() {
        let output = output();
        let (plugin_sink, plugin) = collector();
        let (client_sink, client) = collector();
        let plugin_view = output.watch(Audience::Plugin, plugin_sink);
        let client_view = output.watch(Audience::Client, client_sink);
        for view in [&plugin_view, &client_view] {
            output.show(view.id, settings(), nothing(), idle);
        }
        plugin.borrow_mut().clear();
        client.borrow_mut().clear();

        output.end_views();
        output.publish(job());
        output.end_clients();

        assert_eq!(*plugin.borrow_mut(), [ViewEvent::Closed]);
        assert_eq!(*client.borrow_mut(), [ViewEvent::Update(job()), ViewEvent::Closed]);
    }

    #[test]
    fn an_input_accepted_that_comes_after_its_consumption_or_removal_is_dropped() {
        let output = output();
        let recorder = Recorder::start(&output);

        output.publish(SessionUpdate::Saved(consuming(5, 8)));
        output.publish(accepted(8));
        output.publish(removed(9));
        output.publish(accepted(9));
        output.publish(accepted(10));

        assert_eq!(
            *recorder.updates.borrow_mut(),
            [SessionUpdate::Saved(consuming(5, 8)), removed(9), accepted(10)]
        );
    }

    /// A question with the options `labels`.
    fn question(id: &str, labels: &[&str], multiple: bool, other: bool) -> Question {
        Question {
            id: id.to_owned(),
            header: id.to_owned(),
            question: format!("{id}?"),
            options: labels
                .iter()
                .map(|label| QuestionOption {
                    label: (*label).to_owned(),
                    description: None,
                })
                .collect(),
            multiple,
            other,
            secret: false,
        }
    }

    fn confirm() -> InteractionRequest {
        InteractionRequest::Questions {
            questions: vec![question("go", &["Yes", "No"], false, false)],
        }
    }

    /// The answers `answers` of `(id, values, other)`.
    fn answers(answers: &[(&str, &[&str], Option<&str>)]) -> InteractionResponse {
        InteractionResponse::Questions {
            answers: answers
                .iter()
                .map(|(id, values, other)| QuestionAnswer {
                    id: (*id).to_owned(),
                    values: values.iter().map(|value| (*value).to_owned()).collect(),
                    other: other.map(str::to_owned),
                })
                .collect(),
        }
    }

    fn requested(id: u64, request: InteractionRequest) -> SessionUpdate {
        SessionUpdate::Live(LiveUpdate::InteractionRequested(InteractionRequested {
            interaction_id: InteractionId(id),
            source: "guard".to_owned(),
            request,
        }))
    }

    fn closed(id: u64) -> SessionUpdate {
        SessionUpdate::Live(LiveUpdate::InteractionClosed(InteractionClosed {
            interaction_id: InteractionId(id),
        }))
    }

    #[test]
    fn an_answer_closes_its_question_and_reaches_the_asker_once() {
        let output = output();
        let recorder = Recorder::start(&output);

        let (id, mut answered) = output.open_question("guard", confirm());
        let first = output.answer_question(id, answers(&[("go", &["Yes"], None)]));
        let second = output.answer_question(id, answers(&[("go", &["No"], None)]));

        assert!(first.is_ok(), "{first:?}");
        assert!(
            matches!(second, Err(AppError::NoInteraction(InteractionId(1)))),
            "{second:?}"
        );
        assert_eq!(answered.try_recv(), Ok(answers(&[("go", &["Yes"], None)])));
        assert_eq!(*recorder.updates.borrow_mut(), [requested(1, confirm()), closed(1)]);
    }

    #[test]
    fn an_answer_that_does_not_fit_its_questions_leaves_them_open() {
        let output = output();
        let request = InteractionRequest::Questions {
            questions: vec![
                question("db", &["SQLite", "Postgres"], true, true),
                question("go", &["Yes", "No"], false, false),
            ],
        };
        let db: (&str, &[&str], Option<&str>) = ("db", &["Postgres"], Some("with pgvector"));

        let (id, mut answered) = output.open_question("guard", request);
        let refusals = [
            (answers(&[db]), "the answer count 1 is not the question count 2"),
            (answers(&[db, db]), "the question \"db\" has no single answer"),
            (
                answers(&[db, ("other", &["Yes"], None)]),
                "the question \"go\" has no single answer",
            ),
            (
                answers(&[("db", &["MySQL"], None), ("go", &["Yes"], None)]),
                "offers no option \"MySQL\"",
            ),
            (
                answers(&[db, ("go", &["Yes", "No"], None)]),
                "the question \"go\" takes one option",
            ),
            (
                answers(&[db, ("go", &[], Some("later"))]),
                "the question \"go\" takes no typed text",
            ),
            (
                answers(&[db, ("go", &[], None)]),
                "the answer to the question \"go\" is empty",
            ),
        ];
        for (response, reason) in refusals {
            let refused = output.answer_question(id, response);
            assert!(
                matches!(&refused, Err(AppError::Invalid(text)) if text.contains(reason)),
                "{reason}: {refused:?}"
            );
        }
        let fitting = answers(&[db, ("go", &["No"], None)]);
        let accepted = output.answer_question(id, fitting.clone());

        assert!(accepted.is_ok(), "{accepted:?}");
        assert_eq!(answered.try_recv(), Ok(fitting));
    }

    #[test]
    fn a_dropped_wait_closes_its_question_and_a_later_answer_finds_none() {
        let output = output();
        let recorder = Recorder::start(&output);

        let (id, _answered) = output.open_question("guard", confirm());
        drop(OpenQuestion { output: &output, id });
        let late = output.answer_question(id, InteractionResponse::Cancelled);

        assert!(matches!(late, Err(AppError::NoInteraction(_))), "{late:?}");
        assert_eq!(*recorder.updates.borrow_mut(), [requested(1, confirm()), closed(1)]);
    }

    #[test]
    fn a_snapshot_holds_each_open_question() {
        let output = output();
        let (sink, events) = collector();

        let (first, _first) = output.open_question("guard", confirm());
        let view = output.watch(Audience::Client, sink);
        // The second question opens during the read, and the third opens and closes during it.
        let (_second, _second_answer) = output.open_question("guard", confirm());
        let (third, _third_answer) = output.open_question("guard", confirm());
        output.close_question(third);
        output.show(view.id, settings(), nothing(), idle);
        output.close_question(first);

        assert_eq!(
            *events.borrow_mut(),
            [
                ViewEvent::Snapshot(SessionSnapshot {
                    updates: vec![
                        SessionUpdate::Live(LiveUpdate::Opened(SessionOpened { parent: None })),
                        SessionUpdate::Live(LiveUpdate::Settings(settings())),
                        SessionUpdate::Live(LiveUpdate::State(StateUpdate {
                            state: SessionState::Idle,
                            started_at: None
                        })),
                        requested(1, confirm()),
                        requested(2, confirm()),
                        SessionUpdate::Live(LiveUpdate::Loaded),
                    ],
                }),
                // A client drops the second copy of question 2.
                ViewEvent::Update(requested(2, confirm())),
                ViewEvent::Update(requested(3, confirm())),
                ViewEvent::Update(closed(3)),
                ViewEvent::Update(closed(1)),
            ]
        );
    }

    #[tokio::test(flavor = "local")]
    async fn after_new_settings_the_host_gives_them_and_their_folder_before_any_turn() {
        let place = Place::new(
            "live",
            "after_new_settings_the_host_gives_them_and_their_folder_before_any_turn",
        );
        let machine = place.machine(Box::new(with_key), Box::new(ScriptedTransport::default()));
        let store = open_store(&place.paths.data).await.unwrap();
        let app = App::start(machine, RunMode::Print, Rc::new(Silent), store, Rc::new(TokioTimer))
            .await
            .unwrap();
        let first = SessionSettings {
            model: ModelReference {
                provider: "minimax".to_owned(),
                model: "MiniMax-M3".to_owned(),
            },
            settings: yuke_ai::RequestSettings::new(),
            folder: place.work.clone(),
        };
        let id = app.sessions().create(first.clone(), None).await.unwrap();
        let other = place.work.join("other");
        std::fs::create_dir(&other).unwrap();
        let mut changed = SessionSettings {
            model: ModelReference {
                provider: "minimax".to_owned(),
                model: "MiniMax-M3.1-Flash".to_owned(),
            },
            folder: other.clone(),
            ..first
        };
        changed.settings.reasoning.effort = Some(yuke_ai::Effort::High);

        app.sessions().set_settings(id, changed.clone()).await.unwrap();
        let live = app.sessions().live(id).unwrap();
        let named = (live.parts.host.settings(), live.parts.host.folder());
        drop(live);
        app.shutdown().await;

        assert_eq!(named, (changed, other));
    }
}
