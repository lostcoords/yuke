//! The requests, the views, and the facts of the consumer, for `ctx.get("sessions")` and `ctx.get("catalog")` of the
//! plugins, and for `yuke:internal/sessions` of the bundled plugins.

use std::any::Any;
use std::error::Error;
use std::rc::Rc;

use async_trait::async_trait;
use serde::Serialize;
use yuke_protocol::{
    ClientNotification, ClientRequest, Input, InputId, InteractionId, Job, LoginId, LoginOutcome, NoticeParams,
    ServerResult, SessionId, SessionSnapshot, SessionState, SessionUpdate,
};

/// The failure of a request. The plugin gets its text, and also the `code` of a
/// [`ResponseError`](yuke_protocol::ResponseError).
pub type SessionsError = Box<dyn Error + Send + Sync>;

/// What a view of a session receives: first its snapshot, then each later update that the snapshot does not hold, and at
/// the close of the session its end.
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::large_enum_variant,
    reason = "an update is the common event, so a box of it costs an allocation for each update"
)]
pub enum ViewEvent {
    /// The session when the view starts.
    Snapshot(SessionSnapshot),
    /// A later update.
    Update(SessionUpdate),
    /// The session closed. No event follows, also when the session opens again.
    Closed,
}

/// Receives the events of one view after the host state borrow ends. A call must not block.
pub type ViewSink = Rc<dyn Fn(ViewEvent)>;

/// A fact of the consumer for `ctx.addListener` of the plugins. It reports what happened, and no answer changes it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", content = "data")]
pub enum Fact {
    /// An update of the open session `session_id`. The update is the same as the update that a view gets.
    #[serde(rename = "session.update", rename_all = "camelCase")]
    Update {
        /// The session of the update.
        session_id: SessionId,
        /// The update.
        update: Box<SessionUpdate>,
    },
    /// The session `session_id` is open, with its parent, its state, its running jobs, and its open interactions now.
    #[serde(rename = "session.opened", rename_all = "camelCase")]
    Opened {
        /// The session that is open.
        session_id: SessionId,
        /// The session that this session works for, as a subagent does. A session without one has no field.
        #[serde(skip_serializing_if = "Option::is_none")]
        parent: Option<SessionId>,
        /// Whether a turn runs now.
        state: SessionState,
        /// The running jobs now, oldest first.
        jobs: Vec<Job>,
        /// The open interactions now, oldest first.
        interactions: Vec<InteractionId>,
    },
    /// The session `session_id` closed. A later open of it starts with a new [`Fact::Opened`].
    #[serde(rename = "session.closed", rename_all = "camelCase")]
    Closed {
        /// The session that closed.
        session_id: SessionId,
    },
    /// A notice of the consumer or of a plugin.
    #[serde(rename = "notice")]
    Notice(NoticeParams),
    /// A login, a logout, or a credential changed the providers that are ready, so the catalog can list other models.
    #[serde(rename = "catalog.changed")]
    CatalogChanged,
}

impl Fact {
    /// The name of the event of the fact, as `ctx.addListener` names it.
    #[must_use]
    pub const fn event(&self) -> &'static str {
        match self {
            Self::Update { .. } => "session.update",
            Self::Opened { .. } => "session.opened",
            Self::Closed { .. } => "session.closed",
            Self::Notice(_) => "notice",
            Self::CatalogChanged => "catalog.changed",
        }
    }
}

/// Receives the facts of one watch after the host state borrow ends. A call must not block.
pub type FactSink = Rc<dyn Fn(Fact)>;

/// The way of the plugins to yuke: the app for the server parts, and a client of the server for the terminal parts. Each
/// async call runs as a local task of the host runtime. A sync call runs on the engine task, so it must not block.
#[async_trait(?Send)]
pub trait Sessions {
    /// Make the request `call`, and give its result. Dropping the future ends the wait. The request can still finish.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn request(&self, call: ClientRequest) -> Result<ServerResult, SessionsError>;

    /// Send `notification`, which has no answer.
    fn notify(&self, notification: ClientNotification);

    /// Open session `id` when it is not open, hold it, and watch it: `sink` receives its snapshot with its last `tail`
    /// saved events, then its later updates. The drop of the result ends the hold and the view.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn open(&self, id: SessionId, tail: usize, sink: ViewSink) -> Result<Box<dyn Any>, SessionsError>;

    /// Watch the facts: `sink` first gets [`Fact::Opened`] for each open session, then each later fact. The watch holds
    /// no session. The drop of the result ends the watch.
    fn watch_facts(&self, sink: FactSink) -> Box<dyn Any>;

    /// Save `input`, a notification of a plugin, for the open session `id`. Only the app takes one.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn notify_model(&self, _id: SessionId, _input: Input) -> Result<InputId, SessionsError> {
        Err("only the server part of a plugin can notify the model".into())
    }

    /// Wait for the end of the login `id` that this client started, and give its outcome. The login can have ended.
    /// Only one call can wait for a login, and only a client starts one.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn wait_for_login(&self, id: LoginId) -> Result<LoginOutcome, SessionsError> {
        Err(format!("no login {} is in progress", id.0).into())
    }
}
