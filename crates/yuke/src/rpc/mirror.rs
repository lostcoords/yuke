//! What a client knows of one session: the live state from its snapshot and its later updates.

use std::collections::BTreeMap;

use yuke_js::Fact;
use yuke_protocol::{
    BackgroundUpdate, CommitEvent, EventNumber, ExtensionState, InputAccepted, InputRemoved, InteractionClosed,
    InteractionId, InteractionRequested, Job, JobState, JobUpdate, LiveUpdate, McpServer, SessionEvent, SessionId,
    SessionOpened, SessionSettings, SessionSnapshot, SessionState, SessionUpdate, StateUpdate, StoredEvent,
};

use crate::app::Unsaved;

/// The live state of an open session.
#[derive(Default)]
pub(super) struct Mirror {
    /// The session that this session works for.
    pub(super) parent: Option<SessionId>,
    /// The number of the last saved event that came.
    pub(super) last: Option<EventNumber>,
    settings: Option<SessionSettings>,
    running: bool,
    /// The start of the running turn.
    started_at: Option<u64>,
    /// The work of the running turn that no event holds yet.
    unsaved: Unsaved,
    /// The pending inputs in the order of their acceptance.
    pending: Vec<InputAccepted>,
    /// The running jobs, oldest first.
    jobs: Vec<Job>,
    background: bool,
    servers: Vec<McpServer>,
    extensions: BTreeMap<String, serde_json::Value>,
    questions: BTreeMap<InteractionId, InteractionRequested>,
}

impl Mirror {
    /// The live state after the updates of a snapshot.
    pub(super) fn of(updates: &[SessionUpdate]) -> Mirror {
        let mut mirror = Mirror::default();
        for update in updates {
            mirror.apply(update);
        }
        mirror
    }

    /// Keep what `update` changes.
    pub(super) fn apply(&mut self, update: &SessionUpdate) {
        self.unsaved.apply(update);
        let live = match update {
            SessionUpdate::Saved(event) => {
                self.last = self.last.max(Some(event.event_number));
                match &event.event {
                    SessionEvent::Settings(settings) => self.settings = Some(settings.clone()),
                    SessionEvent::Commit(CommitEvent { consumed, .. }) => self
                        .pending
                        .retain(|pending| consumed.iter().all(|input| input.id != pending.input_id)),
                }
                return;
            }
            SessionUpdate::Live(live) => live,
        };
        match live {
            LiveUpdate::Opened(SessionOpened { parent }) => self.parent = *parent,
            LiveUpdate::Settings(settings) => self.settings = Some(settings.clone()),
            LiveUpdate::State(StateUpdate { state, started_at }) => {
                self.running = *state == SessionState::Running;
                self.started_at = *started_at;
            }
            LiveUpdate::InputAccepted(accepted) => self.pending.push(accepted.clone()),
            LiveUpdate::InputRemoved(InputRemoved { input_id }) => {
                self.pending.retain(|pending| pending.input_id != *input_id);
            }
            LiveUpdate::Job(JobUpdate { job }) => {
                let known = self.jobs.iter().position(|known| known.id == job.id);
                match (known, job.state == JobState::Running) {
                    // The jobs keep the order of their starts.
                    (Some(index), true) => self.jobs[index].clone_from(job),
                    (Some(index), false) => drop(self.jobs.remove(index)),
                    (None, true) => self.jobs.push(job.clone()),
                    (None, false) => {}
                }
            }
            LiveUpdate::Background(BackgroundUpdate { available }) => self.background = *available,
            LiveUpdate::McpServer(server) => match self.servers.iter_mut().find(|known| known.name == server.name) {
                Some(known) => known.clone_from(server),
                None => self.servers.push(server.clone()),
            },
            LiveUpdate::ExtensionState(ExtensionState { extension, state }) => match state {
                Some(state) => drop(self.extensions.insert(extension.clone(), state.clone())),
                None => drop(self.extensions.remove(extension)),
            },
            LiveUpdate::InteractionRequested(question) => {
                self.questions.insert(question.interaction_id, question.clone());
            }
            LiveUpdate::InteractionClosed(InteractionClosed { interaction_id }) => {
                self.questions.remove(interaction_id);
            }
            // The unsaved work took the ones that a snapshot has.
            LiveUpdate::Loaded
            | LiveUpdate::TurnUnconfirmed
            | LiveUpdate::DraftStarted(_)
            | LiveUpdate::Model(_)
            | LiveUpdate::DraftCommitted(_)
            | LiveUpdate::DraftDiscarded(_)
            | LiveUpdate::ToolStarted(_)
            | LiveUpdate::ToolOutput(_)
            | LiveUpdate::ToolFinished(_)
            | LiveUpdate::RetryScheduled(_)
            | LiveUpdate::RoundFailed(_) => {}
        }
    }

    fn state(&self) -> SessionState {
        if self.running {
            SessionState::Running
        } else {
            SessionState::Idle
        }
    }

    /// The snapshot of the session now with the saved events `events`, as the server gives one.
    pub(super) fn snapshot(&self, events: Vec<StoredEvent>) -> SessionSnapshot {
        let mut live = vec![LiveUpdate::Opened(SessionOpened { parent: self.parent })];
        live.extend(self.settings.clone().map(LiveUpdate::Settings));
        let mut updates: Vec<SessionUpdate> = live.into_iter().map(SessionUpdate::Live).collect();
        updates.extend(events.into_iter().map(SessionUpdate::Saved));

        let mut live = vec![LiveUpdate::State(StateUpdate {
            state: self.state(),
            started_at: self.started_at,
        })];
        live.extend(self.pending.iter().cloned().map(LiveUpdate::InputAccepted));
        live.extend(self.jobs.iter().cloned().map(|job| LiveUpdate::Job(JobUpdate { job })));
        if self.background {
            live.push(LiveUpdate::Background(BackgroundUpdate { available: true }));
        }
        live.extend(self.servers.iter().cloned().map(LiveUpdate::McpServer));
        live.extend(self.extensions.iter().map(|(extension, state)| {
            LiveUpdate::ExtensionState(ExtensionState {
                extension: extension.clone(),
                state: Some(state.clone()),
            })
        }));
        live.extend(self.questions.values().cloned().map(LiveUpdate::InteractionRequested));
        updates.extend(live.into_iter().map(SessionUpdate::Live));
        updates.extend(self.unsaved.updates());
        updates.push(SessionUpdate::Live(LiveUpdate::Loaded));
        SessionSnapshot { updates }
    }

    /// The fact that the session `session` is open.
    pub(super) fn opened(&self, session: SessionId) -> Fact {
        Fact::Opened {
            session_id: session,
            parent: self.parent,
            state: self.state(),
            jobs: self.jobs.clone(),
            interactions: self.questions.keys().copied().collect(),
        }
    }
}
