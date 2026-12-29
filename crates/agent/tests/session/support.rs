//! The fixtures that only the session tests use: settings, inputs, a tool that sends input, and a store that fails a
//! chosen commit. The shared ones live in `yuke-testing` and in `yuke_agent::testing`.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use yuke_protocol::{
    CommitEvent, ConsumedInput, EventNumber, Input, InputId, PendingInput, SessionEvent, SessionId, SessionSettings,
    SessionSummary,
};

use async_trait::async_trait;
use yuke_agent::{
    EventPage, ListPosition, Loaded, MemoryStore, Opened, PromptSection, Session, SessionPage, SessionWriter, Store,
    StoreError,
};
use yuke_engine::{Commit, Tool, ToolContent, ToolContext};

pub(crate) use yuke_agent::testing::{prompt, user_input};

/// Session settings for the shared test target.
pub(crate) fn settings() -> SessionSettings {
    yuke_agent::testing::settings("test-model")
}

/// A session in `store` with `settings`, `prompt`, and `parent`, which the store holds.
pub(crate) async fn created(
    store: Arc<dyn Store>,
    settings: &SessionSettings,
    prompt: &[PromptSection],
    parent: Option<SessionId>,
) -> Session {
    let mut session = Session::new(store, settings.clone(), prompt.to_vec(), parent);
    session.save().await.unwrap();
    session
}

/// The records of the inputs that the commits of session `id` consumed, in event order.
pub(crate) async fn consumed_inputs(store: &dyn Store, id: SessionId) -> Vec<ConsumedInput> {
    store
        .load(id, EventPage::After(EventNumber(0)))
        .await
        .map(|loaded| loaded.events)
        .unwrap()
        .into_iter()
        .flat_map(|stored| match stored.event {
            SessionEvent::Commit(CommitEvent { consumed, .. }) => consumed,
            SessionEvent::Settings(_) => Vec::new(),
        })
        .collect()
}

/// A tool that sends one input to its session, and answers "sent".
pub(crate) struct SendsInput {
    pub(crate) store: Arc<dyn Store>,
    pub(crate) session: SessionId,
    pub(crate) text: &'static str,
}

#[async_trait(?Send)]
impl Tool for SendsInput {
    async fn call(
        &self,
        _: &str,
        _: &ToolContext<'_>,
    ) -> Result<ToolContent, Box<dyn std::error::Error + Send + Sync>> {
        self.store.accept_input(self.session, user_input(self.text)).await?;
        Ok("sent".into())
    }
}

/// A failure mode for a test store.
#[derive(Debug, Clone, Copy)]
pub(crate) enum StoreBehavior {
    /// Fail the commit at this position without a save. Count commits from 1.
    FailCommit(usize),
    /// Wait forever before the commit at this position.
    StallCommit(usize),
    /// Save the settings. Do not answer the write.
    StallSettings,
    /// Fail each read of the pending inputs.
    FailPending,
    /// Fail each read of the pending inputs after this many commits.
    FailPendingAfterCommits(usize),
    /// Refuse each open, as if another writer held the session.
    RefuseOpen,
    /// Fail the first create without a save.
    FailFirstCreate,
}

/// A memory store with one selected failure mode.
#[derive(Debug)]
pub(crate) struct FailingStore {
    store: MemoryStore,
    failure: Arc<Failure>,
}

/// The failure mode of a [`FailingStore`] and the count of the commits of all its writers.
#[derive(Debug)]
struct Failure {
    behavior: StoreBehavior,
    commits: AtomicUsize,
    creates: AtomicUsize,
}

/// A writer of a [`FailingStore`].
#[derive(Debug)]
struct FailingWriter {
    writer: Box<dyn SessionWriter>,
    failure: Arc<Failure>,
}

impl FailingStore {
    pub(crate) fn new(behavior: StoreBehavior) -> Arc<Self> {
        Arc::new(FailingStore {
            store: MemoryStore::new(),
            failure: Arc::new(Failure {
                behavior,
                commits: AtomicUsize::new(0),
                creates: AtomicUsize::new(0),
            }),
        })
    }

    fn wrap(&self, writer: Box<dyn SessionWriter>) -> Box<dyn SessionWriter> {
        let failure = Arc::clone(&self.failure);
        Box::new(FailingWriter { writer, failure })
    }
}

#[async_trait]
impl SessionWriter for FailingWriter {
    async fn set_settings(&self, settings: &SessionSettings) -> Result<EventNumber, StoreError> {
        let event_number = self.writer.set_settings(settings).await?;
        if matches!(self.failure.behavior, StoreBehavior::StallSettings) {
            std::future::pending::<()>().await;
        }
        Ok(event_number)
    }

    async fn commit(&self, commit: &Commit<'_>, consumed: &[ConsumedInput]) -> Result<EventNumber, StoreError> {
        let number = self.failure.commits.fetch_add(1, Ordering::SeqCst) + 1;
        if let StoreBehavior::FailCommit(fail_at) = self.failure.behavior
            && number == fail_at
        {
            return Err(StoreError::Failed("the disk is full".into()));
        }
        if let StoreBehavior::StallCommit(stall_at) = self.failure.behavior
            && number == stall_at
        {
            std::future::pending::<()>().await;
        }
        self.writer.commit(commit, consumed).await
    }
}

#[async_trait]
impl Store for FailingStore {
    async fn create_session(
        &self,
        id: SessionId,
        settings: &SessionSettings,
        prompt: &[PromptSection],
        parent: Option<SessionId>,
    ) -> Result<Box<dyn SessionWriter>, StoreError> {
        let first = self.failure.creates.fetch_add(1, Ordering::SeqCst) == 0;
        if first && matches!(self.failure.behavior, StoreBehavior::FailFirstCreate) {
            return Err(StoreError::Failed("the disk is full".into()));
        }
        Ok(self.wrap(self.store.create_session(id, settings, prompt, parent).await?))
    }

    async fn fork_session(
        &self,
        source: SessionId,
        through: Option<EventNumber>,
    ) -> Result<(Opened, Box<dyn SessionWriter>), StoreError> {
        let (opened, writer) = self.store.fork_session(source, through).await?;
        Ok((opened, self.wrap(writer)))
    }

    async fn rename_session(&self, id: SessionId, title: &yuke_protocol::SessionTitle) -> Result<(), StoreError> {
        self.store.rename_session(id, title).await
    }

    async fn accept_input(&self, id: SessionId, input: Input) -> Result<InputId, StoreError> {
        self.store.accept_input(id, input).await
    }

    async fn remove_input(&self, id: SessionId, input: InputId) -> Result<(), StoreError> {
        self.store.remove_input(id, input).await
    }

    async fn list_sessions(
        &self,
        folder: Option<&Path>,
        parent: Option<SessionId>,
        after: Option<ListPosition>,
        limit: usize,
    ) -> Result<SessionPage, StoreError> {
        self.store.list_sessions(folder, parent, after, limit).await
    }

    async fn session_summary(&self, id: SessionId) -> Result<SessionSummary, StoreError> {
        self.store.session_summary(id).await
    }

    async fn open_session(&self, id: SessionId) -> Result<(Opened, Box<dyn SessionWriter>), StoreError> {
        if matches!(self.failure.behavior, StoreBehavior::RefuseOpen) {
            return Err(StoreError::Owned);
        }
        let (opened, writer) = self.store.open_session(id).await?;
        Ok((opened, self.wrap(writer)))
    }

    async fn read_session(&self, id: SessionId) -> Result<Opened, StoreError> {
        self.store.read_session(id).await
    }

    async fn pending(&self, id: SessionId) -> Result<Vec<PendingInput>, StoreError> {
        let failing = match self.failure.behavior {
            StoreBehavior::FailPending => true,
            StoreBehavior::FailPendingAfterCommits(after) => self.failure.commits.load(Ordering::SeqCst) >= after,
            _ => false,
        };
        if failing {
            return Err(StoreError::Failed("the disk is gone".into()));
        }
        self.store.pending(id).await
    }

    async fn load(&self, id: SessionId, page: EventPage) -> Result<Loaded, StoreError> {
        self.store.load(id, page).await
    }

    async fn put_blob(&self, id: SessionId, bytes: Vec<u8>) -> Result<yuke_ai::Blob, StoreError> {
        self.store.put_blob(id, bytes).await
    }

    fn read_blob(&self, id: SessionId, digest: &yuke_ai::Digest) -> Result<Option<Vec<u8>>, StoreError> {
        self.store.read_blob(id, digest)
    }

    async fn delete_session(&self, id: SessionId) -> Result<(), StoreError> {
        self.store.delete_session(id).await
    }
}
