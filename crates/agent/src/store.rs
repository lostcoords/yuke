//! The durable steps of a session, and the types that a store saves and loads.

use std::fmt;
use std::path::Path;

use async_trait::async_trait;
use yuke_engine::{Commit, Ended, TurnEnd};
use yuke_protocol::{
    CommitEvent, ConsumedInput, EventNumber, Input, InputId, InputKind, PendingInput, SessionEvent, SessionId,
    SessionSettings, SessionSummary, SessionTitle, StoredEvent,
};

use crate::PromptSection;

/// Saves and loads sessions. Each method is one atomic durable step. One writer at a time owns a session: a create, a
/// fork, and [`Store::open_session`] give its [`SessionWriter`]. A second [`Store::open_session`] gets
/// [`StoreError::Owned`] until the first writer drops and its writes end. Any caller can accept input.
///
/// Each commit and each settings change of the writer also save one [`SessionEvent`](yuke_protocol::SessionEvent) with
/// the next event number of the session. A reader of [`Store::load`] sees each of them once and in order. An accepted
/// input is no event: it enters the events with the commit that consumes it.
#[async_trait]
pub trait Store: Send + Sync {
    /// Save the new session `id` with `settings` and the system prompt sections `prompt`, and give its writer. Its first
    /// event holds the settings. The sections never change. [`SessionId::generate`] makes `id`, so no session has it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Failed`] when the save fails.
    async fn create_session(
        &self,
        id: SessionId,
        settings: &SessionSettings,
        prompt: &[PromptSection],
        parent: Option<SessionId>,
    ) -> Result<Box<dyn SessionWriter>, StoreError>;

    /// Save a new session with the events of session `source` up to the end of a completed turn, and give its writer.
    /// `through` is the event number of that end. `None` takes the newest completed turn, and a source with no
    /// completed turn gives the settings before its first commit. The copy has the settings at that point and every
    /// blob of the source, no pending input, and no open turn. It also has the prompt of the source. A writer of
    /// `source` can keep writing during the fork.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown source, [`StoreError::NotACompletedTurn`] when event `through`
    /// does not end a completed turn, and [`StoreError::Failed`] when the save fails. A failed save leaves no new
    /// session. When the delete of a partial copy fails, the error of that delete returns in place of the first one.
    async fn fork_session(
        &self,
        source: SessionId,
        through: Option<EventNumber>,
    ) -> Result<(Opened, Box<dyn SessionWriter>), StoreError>;

    /// Rename session `id` without changing its events, settings, or activity times.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown session, and [`StoreError::Failed`] when the save fails.
    async fn rename_session(&self, id: SessionId, title: &SessionTitle) -> Result<(), StoreError>;

    /// Save `input` as a pending input of session `id` until a commit consumes it.
    /// If the session has no title, [`title_of`] gives the title from the first message with text.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown session, and [`StoreError::Failed`] when the save fails.
    async fn accept_input(&self, id: SessionId, input: Input) -> Result<InputId, StoreError>;

    /// Remove the pending input `input` of session `id`. Any caller can remove an input. When the removal comes before a
    /// commit that consumes the input, the commit fails, and the session is stale until [`crate::Session::recover`].
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown session. Returns [`StoreError::InputNotPending`] when the input is
    /// not pending, for example because a commit consumed it. Returns [`StoreError::Failed`] when the save fails.
    async fn remove_input(&self, id: SessionId, input: InputId) -> Result<(), StoreError>;

    /// The saved facts of at most `limit` sessions after `after`, newest first: the newest turn start, turn end, or
    /// settings change orders them. A fork saves its copied events anew, so it comes first. With `folder`, only the
    /// sessions whose newest settings name that folder count. With `parent`, only the sessions of that parent count, and
    /// `None` takes the sessions without a parent. `None` for `after` starts at the newest session.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Failed`] when the load fails.
    async fn list_sessions(
        &self,
        folder: Option<&Path>,
        parent: Option<SessionId>,
        after: Option<ListPosition>,
        limit: usize,
    ) -> Result<SessionPage, StoreError>;

    /// The saved facts of session `id`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown session, and [`StoreError::Failed`] when the load fails.
    async fn session_summary(&self, id: SessionId) -> Result<SessionSummary, StoreError>;

    /// Load session `id`, and give its writer.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown session, [`StoreError::Owned`] when another writer holds the
    /// session, and [`StoreError::Failed`] when the load fails.
    async fn open_session(&self, id: SessionId) -> Result<(Opened, Box<dyn SessionWriter>), StoreError>;

    /// Load session `id` without its writer.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown session, and [`StoreError::Failed`] when the load fails.
    async fn read_session(&self, id: SessionId) -> Result<Opened, StoreError>;

    /// The inputs of session `id` that no commit consumed, in id order.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown session, and [`StoreError::Failed`] when the load fails.
    async fn pending(&self, id: SessionId) -> Result<Vec<PendingInput>, StoreError>;

    /// The events of `page` of session `id`, in event-number order, and its pending inputs, in id order. The two come
    /// from one moment. An input stops being pending when a commit consumes it or a removal names it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown session, and [`StoreError::Failed`] when the load fails.
    async fn load(&self, id: SessionId, page: EventPage) -> Result<Loaded, StoreError>;

    /// Save `bytes` as a blob of session `id`, and return its [`blob_of`] reference. Only this session reads the blob.
    /// The same bytes again give the same blob. Any caller can put a blob.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown session, and [`StoreError::Failed`] when the save fails.
    async fn put_blob(&self, id: SessionId, bytes: Vec<u8>) -> Result<yuke_ai::Blob, StoreError>;

    /// The bytes of the blob with `digest` in session `id`, or `None` when the session has no such blob. The read
    /// blocks, because the request encoder reads blobs synchronously.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown session, and [`StoreError::Failed`] when the read fails.
    fn read_blob(&self, id: SessionId, digest: &yuke_ai::Digest) -> Result<Option<Vec<u8>>, StoreError>;

    /// Delete session `id` with its events, pending inputs, and blobs.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown session, [`StoreError::Owned`] while a writer holds the
    /// session, and [`StoreError::Failed`] when the delete fails.
    async fn delete_session(&self, id: SessionId) -> Result<(), StoreError>;
}

/// The one writer of a session. Only it saves settings and commits. Its drop frees the session after the writes that
/// it started end.
#[async_trait]
pub trait SessionWriter: Send + Sync + fmt::Debug {
    /// Replace the settings of the session with `settings`. Return the event number of the settings event only after
    /// the durable write succeeds.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Failed`] when the save fails.
    async fn set_settings(&self, settings: &SessionSettings) -> Result<EventNumber, StoreError>;

    /// Save `commit` after the commits of the session. Keep the records of its `consumed` inputs in the same event, and
    /// remove those pending inputs in the same step. The commit starts with their model blocks. Replay the saved
    /// commits in order: apply `replaced`, then append `blocks`. Return the event number of the commit only after the
    /// durable write succeeds.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::InputNotPending`] when a consumed input is not pending, and [`StoreError::Failed`] when
    /// the save fails. A failed commit saves nothing.
    async fn commit(&self, commit: &Commit<'_>, consumed: &[ConsumedInput]) -> Result<EventNumber, StoreError>;
}

/// The position in [`Store::list_sessions`] after which a page starts. A store gives it, and a caller passes it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ListPosition(pub u64);

/// A page of [`Store::list_sessions`].
#[derive(Debug, Clone, PartialEq)]
pub struct SessionPage {
    /// The saved facts of the sessions, newest first.
    pub sessions: Vec<SessionSummary>,
    /// The position after the last session of the page. `None` when no older session exists.
    pub next: Option<ListPosition>,
}

/// The initial title from the user text of a message. Notifications and textless inputs give no title.
pub fn title_of(input: &Input) -> Option<SessionTitle> {
    if input.kind() != InputKind::Message {
        return None;
    }
    let text: Vec<&str> = input
        .content()
        .iter()
        .filter_map(|block| match block {
            yuke_ai::Block::UserText { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    SessionTitle::from_text(&text.join("\n"))
}

/// The title of a fork of a session that has `title`: `title` behind a "Fork" prefix, cut to the title limit.
pub fn fork_title_of(title: &str) -> Option<SessionTitle> {
    SessionTitle::from_text(&format!("Fork — {title}"))
}

/// The blob of `bytes`: their SHA-256 and their length. Each store finds a blob by this digest.
pub fn blob_of(bytes: &[u8]) -> yuke_ai::Blob {
    use sha2::Digest;

    yuke_ai::Blob {
        digest: yuke_ai::Digest(sha2::Sha256::digest(bytes).into()),
        len: bytes.len(),
    }
}

/// The saved events that [`Store::load`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventPage {
    /// The events with a number above this one, or each event.
    After(Option<EventNumber>),
    /// The last `limit` events with a number below `before`, or the last `limit` events.
    Before {
        /// The number above the page. The page never holds this event.
        before: Option<EventNumber>,
        /// The most events of the page.
        limit: usize,
    },
}

impl EventPage {
    /// The events of the page in `events`, which holds the events from number 1 without a gap.
    pub fn select<T>(self, events: &[T]) -> &[T] {
        // Event number `n` sits at index `n - 1`, so the events after it start at index `n`, and the events before it
        // end at index `n - 1`.
        let index = |number: u64| usize::try_from(number).unwrap_or(usize::MAX).min(events.len());
        match self {
            EventPage::After(after) => &events[after.map_or(0, |after| index(after.0))..],
            EventPage::Before { before, limit } => {
                let end = before.map_or(events.len(), |before| index(before.0.saturating_sub(1)));
                &events[end.saturating_sub(limit)..end]
            }
        }
    }
}

/// The saved events and the pending inputs of a session at one moment, as [`Store::load`] gives them.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    /// The events of the requested page.
    pub events: Vec<StoredEvent>,
    /// The inputs that no commit consumed.
    pub pending: Vec<PendingInput>,
}

/// A loaded session.
#[derive(Debug)]
pub struct Opened {
    /// The id of the session.
    pub id: SessionId,
    /// The current settings.
    pub settings: SessionSettings,
    /// The sections of the system prompt of the session, in order.
    pub prompt: Vec<PromptSection>,
    /// The model context: the head of the newest replacement, the blocks that it keeps, and the blocks after it.
    pub context: Vec<yuke_ai::Block>,
    /// The parent session.
    pub parent: Option<SessionId>,
    /// The newest turn of the session.
    pub newest_turn: NewestTurn,
    /// The input tokens of the newest answer. It is `None` without an answer, without a provider count, or after a newer
    /// replacement.
    pub input_tokens: Option<u64>,
}

impl Opened {
    /// The session `id` from its saved `events`: the newest settings, and the context, the newest turn, and the input
    /// tokens of a replay of the commits. `None` without a settings event.
    pub fn replay(
        id: SessionId,
        parent: Option<SessionId>,
        prompt: Vec<PromptSection>,
        events: &[StoredEvent],
    ) -> Option<Opened> {
        let mut settings = None;
        let mut context = Vec::new();
        let mut newest_turn = NewestTurn::Empty;
        let mut input_tokens = None;
        for stored in events {
            match &stored.event {
                SessionEvent::Settings(event_settings) => settings = Some(event_settings),
                SessionEvent::Commit(CommitEvent { commit, .. }) => {
                    commit.apply(&mut context);
                    newest_turn = commit
                        .end
                        .as_ref()
                        .map_or(NewestTurn::Open, |ended| NewestTurn::Ended(ended.end.clone()));
                    input_tokens = commit.input_tokens(input_tokens);
                }
            }
        }
        Some(Opened {
            id,
            settings: settings?.clone(),
            prompt,
            parent,
            context,
            newest_turn,
            input_tokens,
        })
    }
}

/// The number of events that a fork of `events` copies. `through` names the end of a completed turn. `None` takes the
/// newest one, or the events before the first commit when no turn completed.
///
/// # Errors
///
/// Returns [`StoreError::NotACompletedTurn`] when `through` names no end of a completed turn.
pub fn fork_cut(events: &[StoredEvent], through: Option<EventNumber>) -> Result<usize, StoreError> {
    let completed = |stored: &StoredEvent| {
        matches!(
            &stored.event,
            SessionEvent::Commit(CommitEvent { commit, .. })
                if matches!(&commit.end, Some(Ended { end: TurnEnd::Completed { .. }, .. }))
        )
    };
    match through {
        Some(through) => {
            let cut = usize::try_from(through.0).map_err(|_| StoreError::NotACompletedTurn)?;
            match cut.checked_sub(1).and_then(|index| events.get(index)) {
                Some(stored) if completed(stored) => Ok(cut),
                _ => Err(StoreError::NotACompletedTurn),
            }
        }
        None => Ok(events
            .iter()
            .rposition(completed)
            .map(|index| index + 1)
            .or_else(|| {
                events
                    .iter()
                    .position(|stored| matches!(stored.event, SessionEvent::Commit(..)))
            })
            .unwrap_or(events.len())),
    }
}

/// The newest turn of a session, as its newest commit shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewestTurn {
    /// The session has no commit.
    Empty,
    /// The newest commit has no end. A failed write, a dropped turn, or a stopped process leaves the turn open.
    Open,
    /// The newest commit ends the turn.
    Ended(TurnEnd),
}

impl NewestTurn {
    /// Whether a turn is open.
    pub fn is_open(&self) -> bool {
        matches!(self, NewestTurn::Open)
    }
}

/// The failure of a [`Store`] method.
#[derive(Debug)]
pub enum StoreError {
    /// Another writer holds the session.
    Owned,
    /// The store has no session with this id.
    NotFound,
    /// The event that a fork names does not end a completed turn.
    NotACompletedTurn,
    /// A commit consumes this input, or a caller removes it, but the input is not pending.
    InputNotPending(InputId),
    /// The store failed to save or load.
    Failed(Box<dyn std::error::Error + Send + Sync>),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Owned => f.write_str("another writer holds the session"),
            Self::NotFound => f.write_str("the store has no such session"),
            Self::NotACompletedTurn => f.write_str("the event does not end a completed turn"),
            Self::InputNotPending(InputId(id)) => write!(f, "input {id} is not pending"),
            // The text names no cause, because `source` returns it.
            Self::Failed(_) => f.write_str("the store failed"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Failed(error) => Some(error.as_ref()),
            Self::Owned | Self::NotFound | Self::NotACompletedTurn | Self::InputNotPending(_) => None,
        }
    }
}
