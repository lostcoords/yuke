//! The sessions, the model catalog, the credentials, and the plugin manager of the consumer, for
//! `ctx.get("sessions")` and `ctx.get("catalog")` of the plugins, and for `yuke:internal/sessions` of the bundled
//! plugins. The methods mirror the requests of the protocol.

use std::any::Any;
use std::error::Error;
use std::rc::Rc;

use async_trait::async_trait;
use serde::Serialize;
use yuke_protocol::{
    AddPluginsParams, AddPluginsResult, ApplyPluginsParams, CheckPluginsParams, CheckPluginsResult, EventNumber,
    FindPluginsParams, FindPluginsResult, Input, InputId, InteractionId, InteractionResponse, Job, ListCatalogResult,
    ListPluginsResult, ListSessionsParams, ListSessionsResult, LoginId, LoginOutcome, LoginResult, McpLoginResult,
    McpServer, NoticeParams, RequestExtensionParams, SessionId, SessionRow, SessionSettings, SessionSnapshot,
    SessionState, SessionTitle, SessionUpdate, SetApiKeyParams, StoredEvent, SyncPluginsResult,
};

/// The failure of a request. The plugin gets its text.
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

/// The sessions and the catalog that the plugins use. The consumer gives one value to each runtime. Each async call runs
/// as a local task of the host runtime. A sync call runs on the engine task, so it must not block.
#[async_trait(?Send)]
pub trait Sessions {
    /// Create a session with `settings`, and open it.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn create(&self, settings: SessionSettings, parent: Option<SessionId>) -> Result<SessionId, SessionsError>;

    /// Fork session `id` through event `through`, and open the fork.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn fork(&self, id: SessionId, through: Option<EventNumber>) -> Result<SessionId, SessionsError>;

    /// A page of the saved sessions, newest first.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn list(&self, params: ListSessionsParams) -> Result<ListSessionsResult, SessionsError>;

    /// The row of the saved session `id`.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn get(&self, id: SessionId) -> Result<SessionRow, SessionsError>;

    /// Delete the saved session `id` and its descendants, which are not open.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn remove(&self, id: SessionId) -> Result<(), SessionsError>;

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

    /// Send a request to the server part of a plugin, and give its answer. A drop of the future cancels the request.
    ///
    /// # Errors
    ///
    /// Returns why the request failed, or the failure of the plugin.
    async fn request_extension(&self, params: RequestExtensionParams) -> Result<serde_json::Value, SessionsError>;

    /// At most `limit` saved events of session `id` with a number below `before`, or its last `limit` events.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn events_before(
        &self,
        id: SessionId,
        before: Option<EventNumber>,
        limit: usize,
    ) -> Result<Vec<StoredEvent>, SessionsError>;

    /// Save `input` for the open session `id`. A turn starts when the session is idle.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn input(&self, id: SessionId, input: Input) -> Result<InputId, SessionsError>;

    /// Cancel the running turn of session `id`.
    fn cancel(&self, id: SessionId);

    /// Move each job that a call of session `id` waits for out of its call.
    fn background(&self, id: SessionId);

    /// Whether [`Sessions::background`] moves a job of session `id` now.
    fn has_movable(&self, id: SessionId) -> bool;

    /// Wait until the open session `id` runs no turn and has handled each input that it accepted before the call, or until
    /// its close. A failed turn counts as handled, and its input waits for the next wake.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn idle(&self, id: SessionId) -> Result<(), SessionsError>;

    /// Save `settings` for the open session `id`.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn set_settings(&self, id: SessionId, settings: SessionSettings) -> Result<(), SessionsError>;

    /// Rename an open or closed session without changing its history or activity times.
    /// [`SessionTitle`] contains normalized whitespace and 1 to 200 Unicode scalar values.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn rename(&self, id: SessionId, title: SessionTitle) -> Result<(), SessionsError>;

    /// Save `bytes` in the store of the open session `id`, and return the blob that names them.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn put_blob(&self, id: SessionId, bytes: Vec<u8>) -> Result<yuke_ai::Blob, SessionsError>;

    /// The bytes of `blob` in the store of the session `id`, as for the image of a message.
    ///
    /// # Errors
    ///
    /// Returns why the request failed, as for a blob that the session does not have.
    async fn get_blob(&self, id: SessionId, blob: yuke_ai::Blob) -> Result<Vec<u8>, SessionsError>;

    /// Remove the pending input `input_id` of the open session `id`. Return `false` when the input is not pending.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn remove_input(&self, id: SessionId, input_id: InputId) -> Result<bool, SessionsError>;

    /// Give `response` to the open question `interaction_id` of session `id`.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    fn respond(
        &self,
        id: SessionId,
        interaction_id: InteractionId,
        response: InteractionResponse,
    ) -> Result<(), SessionsError>;

    /// The running jobs of the open session `id`.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    fn jobs(&self, id: SessionId) -> Result<Vec<Job>, SessionsError>;

    /// Stop the job `job_id` of the open session `id`, and wait for its end.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn stop_job(&self, id: SessionId, job_id: &str) -> Result<(), SessionsError>;

    /// The MCP servers of the open session `id`.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    fn mcp_servers(&self, id: SessionId) -> Result<Vec<McpServer>, SessionsError>;

    /// Close session `id` at once. Its running jobs stop.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn close(&self, id: SessionId) -> Result<(), SessionsError>;

    /// The providers of the catalog with their models: every provider with `all`, else only the ready ones. Only a ready
    /// provider has models.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn catalog(&self, all: bool) -> Result<ListCatalogResult, SessionsError>;

    /// Start a device login of `provider`, and give its code, as `auth/login` does.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn login(&self, provider: String) -> Result<LoginResult, SessionsError>;

    /// Wait for the end of the login `id` from [`Sessions::login`], and give its outcome. The login can have ended.
    /// Only one call can wait for a login.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn wait_for_login(&self, id: LoginId) -> Result<LoginOutcome, SessionsError>;

    /// Ask the login `id` to stop, as `auth/cancelLogin` does. A login that ended has nothing to stop.
    fn cancel_login(&self, id: LoginId);

    /// Start the login of the MCP server `server` of the open session `id`, and give its page, as `mcp/login` does.
    /// [`Sessions::wait_for_login`] waits for its end.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn mcp_login(&self, id: SessionId, server: String) -> Result<McpLoginResult, SessionsError>;

    /// Finish the MCP login `id` with the address of the redirect, as `mcp/completeLogin` does.
    ///
    /// # Errors
    ///
    /// Returns why the address is not the redirect of the login, or why the login is not in progress.
    fn complete_mcp_login(&self, id: LoginId, redirect_url: &str) -> Result<(), SessionsError>;

    /// Ask the MCP login `id` to stop, as `mcp/cancelLogin` does. A login that ended has nothing to stop.
    fn cancel_mcp_login(&self, id: LoginId);

    /// Remove the stored login of the MCP server `server` of the open session `id`, as `mcp/logout` does.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn mcp_logout(&self, id: SessionId, server: String) -> Result<(), SessionsError>;

    /// Store an API key, as `auth/setApiKey` does.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn set_api_key(&self, params: SetApiKeyParams) -> Result<(), SessionsError>;

    /// Remove what yuke stored for `provider`, as `auth/logout` does.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn logout(&self, provider: String) -> Result<(), SessionsError>;

    /// The plugins of `config.json` with their state, as `plugin/list` gives them.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn list_plugins(&self) -> Result<ListPluginsResult, SessionsError>;

    /// Install the locked commits and lock the new Git plugins, as `plugin/sync` does.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn sync_plugins(&self) -> Result<SyncPluginsResult, SessionsError>;

    /// The new commits of the Git plugins of the target, as `plugin/check` gives them.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn check_plugins(&self, params: CheckPluginsParams) -> Result<CheckPluginsResult, SessionsError>;

    /// Write the new commits of changes into `plugins.lock`, as `plugin/apply` does.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn apply_plugins(&self, params: ApplyPluginsParams) -> Result<(), SessionsError>;

    /// The plugins of a Git repository, as `plugin/find` gives them.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn find_plugins(&self, params: FindPluginsParams) -> Result<FindPluginsResult, SessionsError>;

    /// Add plugins of a Git repository to `config.json`, and install and lock them, as `plugin/add` does.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn add_plugins(&self, params: AddPluginsParams) -> Result<AddPluginsResult, SessionsError>;

    /// Remove a plugin from `config.json` and `plugins.lock`, as `plugin/remove` does.
    ///
    /// # Errors
    ///
    /// Returns why the request failed.
    async fn remove_plugin(&self, params: yuke_protocol::RemovePluginParams) -> Result<(), SessionsError>;
}
