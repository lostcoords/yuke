//! The yuke protocol: JSON-RPC 2.0 messages between a yuke server and its clients, in the conventions of the Agent
//! Client Protocol. The session types of the messages are the types that `yuke-agent` and its stores save.

mod auth;
#[cfg(test)]
mod bindings;
mod catalog;
mod event;
mod id;
mod input;
mod interaction;
mod mcp;
mod message;
mod plugin;
mod session;
mod update;

pub use auth::{
    CancelLoginParams, LoginFinishedParams, LoginOutcome, LoginParams, LoginResult, LogoutParams, SetApiKeyParams,
};
pub use catalog::{
    ListCatalogParams, ListCatalogResult, ModelInfo, ProviderCredential, ProviderInfo, ProviderState, ReasoningChoice,
    ReasoningSelection,
};
pub use event::{CommitEvent, SessionEvent, StoredEvent};
pub use id::{DraftId, EventNumber, InputId, InstanceId, InteractionId, JobId, LoginId, SessionId};
pub use input::{ConsumedInput, Input, InputError, InputKind, InputSource, PendingInput};
pub use interaction::{
    InteractionRequest, InteractionRespondParams, InteractionResponse, Question, QuestionAnswer, QuestionOption,
};
pub use mcp::{
    ListMcpServersResult, McpCompleteLoginParams, McpLoginFinishedParams, McpLoginParams, McpLoginResult,
    McpLogoutParams, McpServer, McpServerSource, McpServerState,
};
pub use message::{
    ClientNotification, ClientRequest, EmptyParams, EmptyResult, ExtensionCancelParams, ExtensionEventParams,
    ExtensionRequestParams, ExtensionResult, ExtensionTakenParams, ForkSessionParams, GetBlobParams, GetBlobResult,
    GetSessionParams, Implementation, InitializeParams, InitializeResult, InputParams, InputResult, Job, JobKind,
    JobState, JsonRpc, ListEventsParams, ListEventsResult, ListJobsResult, ListSessionsParams, ListSessionsResult,
    LoadHistory, LoadSessionParams, NewSessionParams, NoticeLevel, NoticeParams, Notification, PROTOCOL_VERSION,
    PutBlobParams, RemoveInputParams, RemoveInputResult, RemoveSessionParams, RenameSessionParams, Request,
    RequestExtensionParams, RequestId, Response, ResponseError, ResponseOutcome, ServeExtensionsParams,
    ServerNotification, ServerRequest, ServerResult, SessionParams, SessionResult, SetSettingsParams, StopJobParams,
    UpdateCredentialParams,
};
pub use plugin::{
    AddPluginsParams, AddPluginsResult, AddedPlugin, ApplyPluginsParams, CheckPluginsParams, CheckPluginsResult,
    FailedPlugin, FindPluginsParams, FindPluginsResult, FoundPlugin, ListPluginsResult, LockedPlugin, ManagedPlugin,
    PluginChange, PluginLoad, PluginLog, PluginOrigin, PluginSource, PluginState, PluginTarget, RemovePluginParams,
    SyncPluginsResult,
};
pub use session::{ModelReference, SessionRow, SessionSettings, SessionSummary, SessionTitle, SessionTitleError};
pub use update::{
    BackgroundUpdate, BlockPosition, BlockStarted, BlockStopped, DraftCommitted, DraftDiscardReason, DraftDiscarded,
    DraftModelUpdate, DraftStarted, ExtensionState, InputAccepted, InputRemoved, InteractionClosed,
    InteractionRequested, JobUpdate, LiveUpdate, ModelUpdate, ReasoningDelta, ReasoningSectionStarted, RefusalDelta,
    ResponseCompleted, RetryScheduled, RoundFailed, SessionOpened, SessionSnapshot, SessionState, SessionUpdate,
    SessionUpdateParams, StartedBlock, StateUpdate, TextDelta, ToolFinished, ToolInputDelta, ToolOutput, ToolStarted,
};
