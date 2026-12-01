//! A session that runs turns on its context and saves each commit of a turn in a store.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::sync::Arc;
use yuke_protocol::{
    CommitEvent, ConsumedInput, EventNumber, Input, InputRemoved, InputSource, LiveUpdate, SessionEvent, SessionId,
    SessionSettings, SessionUpdate, StoredEvent,
};

use async_trait::async_trait;
use yuke_engine::{CancellationToken, Commit, Driver, Inbox, Journal, Outcome, RoundError, TurnEnd, TurnError};

use crate::input_hook::{InputDecision, InputHook, NoInputHook};
use crate::store::{NewestTurn, Opened, SessionWriter, Store, StoreError};
use crate::updates::{SessionObserver, Updates};
use crate::{PromptSection, prompt_text};

/// The result of a call that was open when its turn stopped. The model reads it.
const OUTCOME_UNKNOWN: &str = "The turn stopped before it saved the result of this call. The call can have run.";

/// The failure of a turn that stopped before it saved its end.
const TURN_STOPPED: &str = "the turn stopped before it saved its end";

/// The plugin name of the notes of the session.
const SESSION_SOURCE: &str = "host:session";

/// Whether `source` is a note of the session. The input hook does not check such a note.
fn is_session_note(source: &InputSource) -> bool {
    matches!(source, InputSource::Plugin { name } if name == SESSION_SOURCE)
}

/// The hidden note about `newest_turn`, when that turn was cancelled or failed. The user sees nothing, because the
/// transcript already shows the end of that turn.
fn interruption_note(newest_turn: &NewestTurn) -> Option<Input> {
    match newest_turn {
        NewestTurn::Ended(TurnEnd::Cancelled) => Some(Input::notification(
            SESSION_SOURCE,
            None,
            "The user cancelled the previous turn before it ended.",
        )),
        NewestTurn::Ended(TurnEnd::Failed { error }) => Some(Input::notification(
            SESSION_SOURCE,
            None,
            &format!("The previous turn ended with an error: {error}"),
        )),
        NewestTurn::Empty | NewestTurn::Open | NewestTurn::Ended(TurnEnd::Completed { .. } | TurnEnd::Stopped) => None,
    }
}

/// A session that one writer owns. Each turn runs on the context of the session. The session saves each commit of
/// the turn in its store before the turn goes on. A new session stays in memory until [`Session::save`].
pub struct Session {
    /// The parent session.
    parent: Option<SessionId>,
    settings: SessionSettings,
    /// The sections of the system prompt of each turn. They never change.
    prompt: Vec<PromptSection>,
    context: Vec<yuke_ai::Block>,
    store: Arc<dyn Store>,
    id: SessionId,
    storage: Storage,
    /// The newest saved turn. An open turn of the store ends at the open of the session, so it is never open here.
    newest_turn: NewestTurn,
    /// The input tokens of the newest saved answer, or `None` after a newer replacement. The next turn starts from them.
    input_tokens: Option<u64>,
}

/// What the store holds of a session.
enum Storage {
    /// The store has no session yet. `first` is settings event 1, and `later` holds the next settings events in order.
    /// [`Session::save`] writes them with these numbers.
    Unsaved {
        first: Box<SessionSettings>,
        later: Vec<SessionSettings>,
    },
    /// The store holds the session. `None` after a failed or dropped write: memory can be behind the store until
    /// [`Session::recover`].
    Saved(Option<Box<dyn SessionWriter>>),
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.id)
            .field("settings", &self.settings)
            .field("context", &self.context)
            .finish_non_exhaustive()
    }
}

/// The journal and the inbox of one turn. A dropped turn drops its input state, and the next turn takes the pending
/// inputs again.
struct TurnJournal<'a> {
    writer: &'a dyn SessionWriter,
    inputs: TurnInputs<'a>,
    updates: &'a Updates<'a>,
    /// The input tokens of the newest saved answer: from before the turn, then from each answer that the turn saves. A
    /// saved replacement clears them.
    input_tokens: Cell<Option<u64>>,
}

/// The input state of one turn.
struct TurnInputs<'a> {
    store: &'a dyn Store,
    id: SessionId,
    hook: &'a dyn InputHook,
    /// It gets the removal of each input that the hook removes.
    observer: Option<&'a dyn SessionObserver>,
    /// The records of the inputs that the turn took and that no saved commit consumed. They are still pending.
    taken: RefCell<Vec<ConsumedInput>>,
}

/// Why a turn could not take its input.
enum TakeError {
    Store(StoreError),
    Hook(Box<dyn std::error::Error + Send + Sync>),
}

impl From<StoreError> for TakeError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<TakeError> for SessionError {
    fn from(error: TakeError) -> Self {
        match error {
            TakeError::Store(error) => Self::Store(error),
            TakeError::Hook(error) => Self::InputHook(error),
        }
    }
}

impl TurnInputs<'_> {
    /// Take each pending input that the turn did not take, and return their model blocks in input order. The input
    /// hook checks each input first. The notes of the session pass without the hook.
    async fn take(&self) -> Result<Vec<yuke_ai::Block>, TakeError> {
        let pending = self.store.pending(self.id).await?;
        let mut blocks = Vec::new();
        for mut input in pending {
            if self.taken.borrow().iter().any(|known| known.id == input.id) {
                continue;
            }
            let decision = if is_session_note(input.input.source()) {
                InputDecision::Keep
            } else {
                self.hook.before_input(&input).await.map_err(TakeError::Hook)?
            };
            // A client can remove the input while the hook waits, and a turn must not consume a removed input.
            if decision != InputDecision::Remove
                && !self
                    .store
                    .pending(self.id)
                    .await?
                    .iter()
                    .any(|pending| pending.id == input.id)
            {
                continue;
            }
            match decision {
                InputDecision::Keep => {}
                InputDecision::Replace(model_content) => {
                    input.input = input
                        .input
                        .with_model_content(model_content)
                        .map_err(|error| TakeError::Hook(error.into()))?;
                }
                InputDecision::Remove => {
                    match self.store.remove_input(self.id, input.id).await {
                        Ok(()) => {
                            if let Some(observer) = self.observer {
                                observer.update(SessionUpdate::Live(LiveUpdate::InputRemoved(InputRemoved {
                                    input_id: input.id,
                                })));
                            }
                        }
                        // A client removed the input during the hook, and that removal sent its update.
                        Err(StoreError::InputNotPending(_)) => {}
                        Err(error) => return Err(error.into()),
                    }
                    continue;
                }
            }
            let (consumed, model_blocks) = input.into_consumed();
            self.taken.borrow_mut().push(consumed);
            blocks.extend(model_blocks);
        }
        Ok(blocks)
    }
}

#[async_trait(?Send)]
impl Inbox for TurnJournal<'_> {
    async fn take(&self) -> Result<Vec<yuke_ai::Block>, Box<dyn std::error::Error + Send + Sync>> {
        self.inputs.take().await.map_err(|error| match error {
            TakeError::Store(error) => error.into(),
            TakeError::Hook(error) => error,
        })
    }
}

#[async_trait(?Send)]
impl Journal for TurnJournal<'_> {
    async fn commit(&self, commit: &Commit<'_>) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        // The first commit after a take starts with the taken model blocks, so it consumes their inputs. The records
        // leave `taken` before the save. After a failed save, the next turn takes the pending inputs again.
        let consumed = self.inputs.taken.take();
        let event_number = self.writer.commit(commit, &consumed).await?;
        self.input_tokens.set(commit.input_tokens(self.input_tokens.get()));
        self.updates.committed(event_number, commit, consumed);
        Ok(())
    }
}

/// The blob reader of one session.
struct SessionBlobs<'a> {
    store: &'a dyn Store,
    id: SessionId,
}

impl yuke_ai::BlobStore for SessionBlobs<'_> {
    fn read(
        &self,
        digest: &yuke_ai::Digest,
    ) -> Result<Option<std::borrow::Cow<'_, [u8]>>, Box<dyn std::error::Error + Send + Sync>> {
        Ok(self.store.read_blob(self.id, digest)?.map(std::borrow::Cow::Owned))
    }
}

impl Session {
    /// A new session with a new id, `settings`, and the system prompt sections `prompt`, for `store`. The store gets
    /// nothing until [`Session::save`].
    pub fn new(
        store: Arc<dyn Store>,
        settings: SessionSettings,
        prompt: Vec<PromptSection>,
        parent: Option<SessionId>,
    ) -> Session {
        Session {
            storage: Storage::Unsaved {
                first: Box::new(settings.clone()),
                later: Vec::new(),
            },
            parent,
            settings,
            prompt,
            context: Vec::new(),
            store,
            id: SessionId::generate(),
            newest_turn: NewestTurn::Empty,
            input_tokens: None,
        }
    }

    /// Create a session in `store` with `settings` and the system prompt sections `prompt`, save it, and own it.
    ///
    /// # Errors
    ///
    /// Returns the error of [`Session::save`].
    pub async fn create(
        store: Arc<dyn Store>,
        settings: &SessionSettings,
        prompt: &[PromptSection],
        parent: Option<SessionId>,
    ) -> Result<Session, StoreError> {
        let mut session = Session::new(store, settings.clone(), prompt.to_vec(), parent);
        session.save().await?;
        Ok(session)
    }

    /// Write a new session to its store with its settings events and their numbers. A saved session writes nothing.
    ///
    /// # Errors
    ///
    /// Returns the error of [`Store::create_session`], and the session stays unsaved. Returns the error of
    /// [`SessionWriter::set_settings`], and the session is stale.
    pub async fn save(&mut self) -> Result<(), StoreError> {
        // The store can create the session after the caller drops this future, so a dropped save leaves it stale.
        let Storage::Unsaved { first, later } = std::mem::replace(&mut self.storage, Storage::Saved(None)) else {
            return Ok(());
        };
        let created = self
            .store
            .create_session(self.id, &first, &self.prompt, self.parent)
            .await;
        let writer = match created {
            Ok((_, writer)) => writer,
            Err(error) => {
                // A failed create saves nothing.
                self.storage = Storage::Unsaved { first, later };
                return Err(error);
            }
        };
        for settings in &later {
            writer.set_settings(settings).await?;
        }
        self.storage = Storage::Saved(Some(writer));
        Ok(())
    }

    /// Open session `id` of `store`, and own it. A turn that the store holds as open ends as [`TurnEnd::Failed`], and
    /// each call without a result gets an error result. The session starts no turn, so the pending inputs wait for
    /// [`Session::turn`].
    ///
    /// # Errors
    ///
    /// Returns the error of [`Store::open_session`], or of the commit that ends an open turn.
    pub async fn open(store: Arc<dyn Store>, id: SessionId) -> Result<Session, StoreError> {
        let (mut opened, writer) = store.open_session(id).await?;
        // No observer saw the session yet, so a load of its events shows the end of an open turn.
        end_open_turn(&mut opened, &*writer).await?;
        Ok(Session::from_opened(store, opened, writer))
    }

    /// Copy session `source` of `store` up to the end of a completed turn into a new session, and own the copy.
    /// `through` is the event number of that end, and `None` takes the newest one, as in [`Store::fork_session`]. The
    /// source does not change.
    ///
    /// # Errors
    ///
    /// Returns the error of [`Store::fork_session`].
    pub async fn fork(
        store: Arc<dyn Store>,
        source: SessionId,
        through: Option<EventNumber>,
    ) -> Result<Session, StoreError> {
        let (opened, writer) = store.fork_session(source, through).await?;
        Ok(Session::from_opened(store, opened, writer))
    }

    fn from_opened(store: Arc<dyn Store>, opened: Opened, writer: Box<dyn SessionWriter>) -> Session {
        Session {
            settings: opened.settings,
            prompt: opened.prompt,
            context: opened.context,
            store,
            id: opened.id,
            parent: opened.parent,
            storage: Storage::Saved(Some(writer)),
            newest_turn: opened.newest_turn,
            input_tokens: opened.input_tokens,
        }
    }

    /// The id of the session.
    pub fn id(&self) -> SessionId {
        self.id
    }

    /// The parent session.
    pub fn parent(&self) -> Option<SessionId> {
        self.parent
    }

    /// The current settings.
    pub fn settings(&self) -> &SessionSettings {
        &self.settings
    }

    /// The sections of the system prompt of each turn.
    pub fn prompt(&self) -> &[PromptSection] {
        &self.prompt
    }

    /// The context. A stale session can hold blocks that the store lacks.
    pub fn context(&self) -> &[yuke_ai::Block] {
        &self.context
    }

    /// Whether the store holds the session.
    pub fn is_saved(&self) -> bool {
        matches!(self.storage, Storage::Saved(_))
    }

    /// The settings events of an unsaved session, numbered from 1. A saved session has none here: its store holds them.
    pub fn unsaved_events(&self) -> Vec<StoredEvent> {
        let Storage::Unsaved { first, later } = &self.storage else {
            return Vec::new();
        };
        std::iter::once(&**first)
            .chain(later)
            .zip(1..)
            .map(|(settings, number)| StoredEvent {
                event_number: EventNumber(number),
                event: SessionEvent::Settings(settings.clone()),
            })
            .collect()
    }

    /// Whether a failed or dropped write left memory behind the store. A stale session runs no turn and saves no
    /// settings until [`Session::recover`].
    pub fn is_stale(&self) -> bool {
        matches!(self.storage, Storage::Saved(None))
    }

    /// Open a stale session again from the store: its settings, its context, and its writer. A turn that the store
    /// holds as open ends as failed, and the commit of that end returns, because no observer saw it. A session that
    /// holds its writer matches its store, so its recovery does nothing.
    ///
    /// # Errors
    ///
    /// Returns the error of [`Store::open_session`], for example [`StoreError::Owned`], or of the commit that ends an
    /// open turn. The session stays stale.
    pub async fn recover(&mut self) -> Result<Option<StoredEvent>, StoreError> {
        if !self.is_stale() {
            return Ok(None);
        }
        let (mut opened, writer) = self.store.open_session(self.id).await?;
        let repair = end_open_turn(&mut opened, &*writer).await?;
        self.settings = opened.settings;
        self.context = opened.context;
        self.newest_turn = opened.newest_turn;
        self.input_tokens = opened.input_tokens;
        self.storage = Storage::Saved(Some(writer));
        Ok(repair)
    }

    /// Save `settings` as the current settings, and return the event number of the settings event. An unsaved session
    /// keeps the event until [`Session::save`].
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Stale`] for a stale session, and [`SessionError::Store`] with the error of
    /// [`SessionWriter::set_settings`].
    pub async fn set_settings(&mut self, settings: SessionSettings) -> Result<EventNumber, SessionError> {
        let writer = match &mut self.storage {
            Storage::Unsaved { later, .. } => {
                later.push(settings.clone());
                self.settings = settings;
                return Ok(EventNumber(later.len() as u64 + 1));
            }
            // The store can save after the caller drops this future. So the future holds the writer, and a dropped
            // write leaves the session stale.
            Storage::Saved(writer) => writer.take().ok_or(SessionError::Stale)?,
        };
        let event_number = writer.set_settings(&settings).await?;
        self.settings = settings;
        self.storage = Storage::Saved(Some(writer));
        Ok(event_number)
    }

    /// The next turn with `driver`. The turn takes each pending input as its input. When the turn runs, the session
    /// sets the system prompt, the settings, the session id, the journal, the inbox, and the blob store of the turn.
    pub fn turn<'s>(&'s mut self, driver: Driver<'s>) -> SessionTurn<'s> {
        SessionTurn {
            session: self,
            driver,
            observer: None,
            cancellation_token: CancellationToken::new(),
            prompt: None,
            input_hook: &NoInputHook,
        }
    }
}

/// End the turn that the store holds as open in `opened` with `writer`, the writer of the session. The turn ends as
/// failed, and each of its calls without a result gets an error result. Return the saved commit of that end.
async fn end_open_turn(opened: &mut Opened, writer: &dyn SessionWriter) -> Result<Option<StoredEvent>, StoreError> {
    if !opened.newest_turn.is_open() {
        return Ok(None);
    }
    let results = open_calls(&opened.context)
        .map(|call_id| yuke_ai::Block::ToolResult(yuke_ai::ToolResult::error(call_id, OUTCOME_UNKNOWN)))
        .collect::<Vec<_>>();
    let end = TurnEnd::Failed {
        error: TURN_STOPPED.to_owned(),
    };
    let repair = Commit {
        end: Some(end.clone()),
        ..Commit::blocks(results)
    };
    let event_number = writer.commit(&repair, &[]).await?;
    opened.context.extend_from_slice(&repair.blocks);
    opened.newest_turn = NewestTurn::Ended(end);
    Ok(Some(StoredEvent {
        event_number,
        event: SessionEvent::Commit(CommitEvent {
            commit: repair,
            consumed: Vec::new(),
        }),
    }))
}

/// The ids of the calls in `context` without a result, in call order. One commit saves all results of an answer, so
/// only an answer at the end of the context has calls without a result.
fn open_calls(context: &[yuke_ai::Block]) -> impl Iterator<Item = &str> {
    let answer = context
        .iter()
        .rposition(|block| block.role() == yuke_ai::Role::User)
        .map_or(0, |last_user| last_user + 1);
    context[answer..].iter().filter_map(|block| match block {
        yuke_ai::Block::ToolCall(call) => Some(call.call_id.as_str()),
        _ => None,
    })
}

/// One turn of a session. It does nothing until [`SessionTurn::run`].
#[must_use = "a turn does nothing until the caller runs it"]
pub struct SessionTurn<'s> {
    session: &'s mut Session,
    driver: Driver<'s>,
    observer: Option<&'s dyn SessionObserver>,
    cancellation_token: CancellationToken,
    /// The prompt sections of this turn in place of the saved ones.
    prompt: Option<Vec<PromptSection>>,
    input_hook: &'s dyn InputHook,
}

impl fmt::Debug for SessionTurn<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionTurn")
            .field("session", &self.session.id)
            .field("driver", &self.driver)
            .finish_non_exhaustive()
    }
}

impl<'s> SessionTurn<'s> {
    /// Give each saved commit and live fact of the turn to `observer`.
    pub fn observer(self, observer: &'s dyn SessionObserver) -> Self {
        SessionTurn {
            observer: Some(observer),
            ..self
        }
    }

    /// Check each input with `input_hook` before the turn takes it.
    pub fn input_hook(self, input_hook: &'s dyn InputHook) -> Self {
        SessionTurn { input_hook, ..self }
    }

    /// Stop the turn when `cancellation_token` is cancelled.
    pub fn cancellation_token(self, cancellation_token: CancellationToken) -> Self {
        SessionTurn {
            cancellation_token,
            ..self
        }
    }

    /// Use the system prompt sections `prompt` in this turn. The session does not save them, so the next turn uses the
    /// saved sections again.
    pub fn prompt(self, prompt: Vec<PromptSection>) -> Self {
        SessionTurn {
            prompt: Some(prompt),
            ..self
        }
    }

    /// Run the turn until it ends. After a failed commit, or when the caller drops this future, the session is stale.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Stale`] for a stale session, and [`SessionError::NoInput`] when no input waits, as in an
    /// unsaved session. Returns [`SessionError::Round`] when a round fails, and [`SessionError::Store`] when the store
    /// fails.
    pub async fn run(self) -> Result<Outcome, SessionError> {
        let SessionTurn {
            session,
            driver,
            observer,
            cancellation_token,
            prompt,
            input_hook,
        } = self;
        match session.storage {
            // An input saves its session first.
            Storage::Unsaved { .. } => return Err(SessionError::NoInput),
            Storage::Saved(None) => return Err(SessionError::Stale),
            Storage::Saved(Some(_)) => {}
        }
        let inputs = TurnInputs {
            store: &*session.store,
            id: session.id,
            hook: input_hook,
            observer,
            taken: RefCell::default(),
        };
        let mut input = inputs.take().await?;
        // The note follows the input that starts the turn, so a note alone never starts a turn. A turn that failed
        // before its first commit leaves its note pending, and that note counts here.
        let (noted, started) = {
            let taken = inputs.taken.borrow();
            (
                taken.iter().any(|taken| is_session_note(&taken.source)),
                taken.iter().any(|taken| !is_session_note(&taken.source)),
            )
        };
        if !started {
            return Err(SessionError::NoInput);
        }
        if !noted && let Some(note) = interruption_note(&session.newest_turn) {
            session.store.accept_input(session.id, note).await?;
            input.extend(inputs.take().await?);
        }
        // The future holds the writer while the turn runs, so a dropped future frees the session.
        let Storage::Saved(Some(writer)) = std::mem::replace(&mut session.storage, Storage::Saved(None)) else {
            return Err(SessionError::Stale);
        };
        let updates = Updates::new(observer);
        let turn_journal = TurnJournal {
            writer: &*writer,
            inputs,
            updates: &updates,
            input_tokens: Cell::new(session.input_tokens),
        };
        let blobs = SessionBlobs {
            store: &*session.store,
            id: session.id,
        };
        let session_id = session.id.to_string();
        let system = prompt_text(prompt.as_deref().unwrap_or(&session.prompt));
        let turn = driver
            .turn(&mut session.context, input)
            .system(&system)
            .settings(&session.settings.settings)
            .session_id(&session_id)
            .journal(&turn_journal)
            .inbox(&turn_journal)
            .blobs(&blobs)
            .input_tokens(session.input_tokens)
            .cancellation_token(cancellation_token)
            .observer(&updates);
        let ran = turn.run().await;
        // A saved answer counts even when a later commit of the turn fails.
        session.input_tokens = turn_journal.input_tokens.get();
        let ran = match ran {
            Ok(outcome) => Ok(outcome),
            Err(TurnError::Round(error)) => Err(error),
            // The commit can have saved or not, so the writer drops, and the session is stale.
            Err(TurnError::Commit(error)) => {
                return Err(SessionError::Store(match error.downcast::<StoreError>() {
                    Ok(error) => *error,
                    Err(error) => StoreError::Failed(error),
                }));
            }
        };
        // The driver gives an outcome or a round error only after the store saved the end of the turn.
        session.newest_turn = NewestTurn::Ended(TurnEnd::from_result(ran.as_ref()));
        session.storage = Storage::Saved(Some(writer));
        ran.map_err(SessionError::Round)
    }
}

/// Why a turn of a session failed.
#[derive(Debug)]
pub enum SessionError {
    /// A round failed, and no hook sent it again. The store holds the end of the turn.
    Round(RoundError),
    /// The store failed.
    Store(StoreError),
    /// A failed or dropped write left the session behind its store. [`Session::recover`] opens it again.
    Stale,
    /// No input waits, so no turn ran. A note of the session is no input, and an unsaved session has no input. A removal
    /// of the last input can come between a check and the turn.
    NoInput,
    /// The input hook failed. No turn ran, and the input stays pending.
    InputHook(Box<dyn std::error::Error + Send + Sync>),
}

impl From<StoreError> for SessionError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Round(error) => fmt::Display::fmt(error, f),
            Self::Store(error) => fmt::Display::fmt(error, f),
            Self::Stale => f.write_str("a failed write left the session behind its store"),
            Self::NoInput => f.write_str("no input waits"),
            Self::InputHook(_) => f.write_str("the input hook failed"),
        }
    }
}

impl std::error::Error for SessionError {
    // The text is the text of the inner error, so the source is the source of the inner error.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Round(error) => error.source(),
            Self::Store(error) => error.source(),
            Self::InputHook(error) => Some(&**error),
            Self::Stale | Self::NoInput => None,
        }
    }
}
