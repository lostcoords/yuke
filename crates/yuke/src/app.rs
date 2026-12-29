//! The core that the modes of yuke share: the store, the JavaScript runtime, the jobs, and the open sessions. `yuke -p`
//! and `yuke --rpc` drive their sessions through an [`App`]. The views of a session give its updates, and an [`Observer`]
//! gets the rest.

mod catalog;
mod facts;
mod live;
mod models;
mod plugin_sessions;
mod sessions;
mod test_host;
mod trust;
mod unsaved;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use yuke_agent::{Session, SessionError, Store, StoreError};
use yuke_ai::Credential;
use yuke_ai::catalog::Auth;
use yuke_ai::oauth::Flow;
use yuke_ai::transport::{Exchange, Transport};
use yuke_engine::{CancellationToken, CredentialSource, ModelAccess, Timer, chain_text};
use yuke_js::{Options, PluginCode, PluginFailure, Processes, Report, Runtime, ServerLoad, ServerParts};
use yuke_mcp::{LoginError, PendingLogin, Servers};
use yuke_protocol::{
    AddPluginsParams, AddPluginsResult, ApplyPluginsParams, CheckPluginsParams, CheckPluginsResult,
    ExtensionEventParams, ExtensionRequestParams, FailedPlugin, FindPluginsParams, FindPluginsResult, InteractionId,
    JobId, ListCatalogResult, ListPluginsResult, LoginFinishedParams, LoginId, LoginOutcome, LoginResult,
    McpLoginFinishedParams, McpLoginResult, ModelReference, NoticeLevel, NoticeParams, ProviderCredential,
    ProviderState, ResponseError, SessionEvent, SessionId, SessionSettings, StoredEvent, SyncPluginsResult,
    UpdateCredentialParams,
};
use yuke_store::FileStore;

use self::live::LiveSession;
pub(crate) use self::live::{Audience, View};
use self::models::PluginModels;
pub(crate) use self::models::ServerOnly;
use self::plugin_sessions::PluginSessions;
pub(crate) use self::sessions::{Attachment, GRACE, SessionService};
pub(crate) use self::test_host::{TestPlace, TestSetup};
pub(crate) use self::unsaved::Unsaved;
use crate::auth::{LoginSource, Pushed, StoredKind};
use crate::config::read_json;
use crate::paths::Paths;
use crate::plugins::{self, Outcome};
use crate::prompt::{self, Environment, Prompt};
use crate::providers::Providers;

/// The source of the notices of yuke. A plugin name has no `:`, so no plugin notice has this source.
pub(crate) const SOURCE: &str = "host:yuke";

/// A notice of yuke, about `session` when it has one.
pub(crate) fn host_notice(session: Option<SessionId>, level: NoticeLevel, text: impl Into<String>) -> NoticeParams {
    NoticeParams {
        session_id: session,
        level,
        source: SOURCE.to_owned(),
        text: text.into(),
    }
}

/// A function that reads one environment variable.
pub(crate) type Variable = dyn Fn(&str) -> Option<OsString>;

/// The facts of the machine that the app reads.
pub(crate) struct Machine {
    /// The folders of the profile.
    pub(crate) paths: Paths,
    /// The home folder of the user.
    pub(crate) home: Option<PathBuf>,
    /// Reads one environment variable, for the API key of a provider.
    pub(crate) variable: Box<Variable>,
    /// Sends the requests of the model.
    pub(crate) transport: Arc<dyn Transport>,
    /// Sends the requests of the logins.
    pub(crate) exchange: Arc<dyn Exchange>,
    /// Sends the requests of `fetch` in the plugins and of the remote MCP servers. Neither sets an idle timeout: the
    /// signal stops a fetch, and a tool call can work for long.
    pub(crate) http: Arc<yuke_http::Client>,
    /// Stops the JavaScript of the server parts from another thread. A signal arms it in each mode, and the
    /// terminal interface arms it at a quit too.
    pub(crate) interrupt: yuke_js::Interrupt,
    /// Every module can import the `yuke:internal/` modules, as in the tests of yuke. It is `false` in production.
    pub(crate) internal_imports: bool,
    /// What the app of a test needs beyond production, or `None` outside a test.
    pub(crate) test: Option<TestSetup>,
}

/// How the app runs: as a server that clients come to (`yuke --rpc`), or for one task with no client (`yuke -p`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunMode {
    /// A background job runs until it ends, until a stop, or until the close of its session. A question waits for an
    /// answer, also while no client is connected.
    Server,
    /// A background job start fails, because the run ends with its turn. A job in a call runs. A question gets no answer.
    Print,
}

/// Receives what the app tells outside the updates of a session, which go to the views of [`SessionService`]. It also
/// sends the requests of the plugins to their clients. A call must not block, because a turn can wait for it.
pub(crate) trait Observer {
    /// Receive a notice of yuke or of a plugin.
    fn notice(&self, notice: NoticeParams);

    /// Receive an event of a plugin for the clients.
    fn event(&self, _event: ExtensionEventParams) {}

    /// Receive the end of a login of `auth/login`.
    fn login_finished(&self, _params: LoginFinishedParams) {}

    /// Receive the end of a login of `mcp/login`.
    fn mcp_login_finished(&self, _params: McpLoginFinishedParams) {}

    /// The providers that are ready changed, so the catalog can list other models.
    fn catalog_changed(&self) {}

    /// A reload replaced the providers and the server parts of the plugins.
    fn profile_reloaded(&self) {}

    /// The session `session` is open now, and no update of it went out. `parent` is the session that it works for.
    fn session_opened(&self, _session: SessionId, _parent: Option<SessionId>) {}

    /// Send `params` to the client of its extension as a request, and give its id and the receiver of the answer. Give
    /// `None` when no client serves the extension. The receiver fails when the client disconnects first.
    fn request(&self, _params: ExtensionRequestParams) -> Option<(i64, oneshot::Receiver<Answer>)> {
        None
    }

    /// Forget the request `id`. When the request still waits for its answer, tell the client.
    fn cancel_request(&self, _id: i64) {}
}

/// The answer of a client to a request: its result or its error.
pub(crate) type Answer = Result<serde_json::Value, ResponseError>;

/// The parts of the app that each open session uses.
pub(crate) struct Shared {
    machine: Machine,
    /// The parts of the profile that a reload replaces.
    profile: RefCell<Profile>,
    store: Arc<dyn Store>,
    /// Waits before each retry of a model request.
    timer: Rc<dyn Timer>,
    processes: Rc<Processes>,
    observer: Rc<dyn Observer>,
    mode: RunMode,
    /// The MCP servers of the user, from `mcp.json` in the config folder.
    mcp: yuke_mcp::Config,
    /// The id of the last question of any session.
    last_question: Rc<Cell<u64>>,
    /// The watches of `ctx.addListener`.
    facts: Rc<facts::Facts>,
    /// The credential of each provider with a login. One source serves each session, so one refresh serves all.
    logins: RefCell<HashMap<String, LoginSource>>,
    /// Tells that a refused refresh removed a stored login. A credential source can run on any thread.
    login_removed: mpsc::UnboundedSender<()>,
    /// The login in progress of each provider, from `auth/login`.
    pending_logins: RefCell<HashMap<String, InProgress>>,
    /// Held during the start of a login and during a logout, so each one ends the login before it. A login has its entry
    /// in `pending_logins` only after the provider answered.
    login_start: tokio::sync::Mutex<()>,
    /// The login in progress of each MCP server, from `mcp/login`, by its id.
    mcp_logins: RefCell<HashMap<LoginId, McpLogin>>,
    /// The id of the last login of `auth/login` or `mcp/login`.
    last_login: Cell<u64>,
}

/// A login of an MCP server in progress: its session and server, and the login itself.
struct McpLogin {
    session: SessionId,
    server: String,
    login: PendingLogin,
}

/// A login in progress: its id, the token that stops its polls, and its task.
struct InProgress {
    id: LoginId,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

/// The profile data that a reload replaces. A reader clones it before an await.
struct Profile {
    /// The providers of `providers.json` and of the catalog.
    providers: Rc<Providers>,
    /// The folder of each plugin of the profile, in load order, also of a plugin that failed to load.
    plugin_folders: Rc<[PathBuf]>,
    /// The outcome of each plugin of `config.json` at the last load, with the failures of the runtime.
    outcomes: Vec<Outcome>,
    /// The bundled plugins that did not load at the last load. They have no outcome.
    failed_bundled: FailedPlugins,
    /// The wait of a session with running jobs and no holder before it closes, from `sessionIdleMinutes`.
    session_idle: Duration,
}

impl Profile {
    /// The profile of the config folder of `paths`, and its plugins in load order. It makes the data folder of each
    /// plugin.
    fn load(paths: &Paths) -> Result<(Self, Vec<yuke_js::Plugin>), String> {
        let providers = Providers::load(&paths.config)?;
        let (config, list) = plugins::of_profile(paths)?;
        plugins::create_data_folders(&list.load)?;
        let profile = Self {
            providers: Rc::new(providers),
            plugin_folders: Self::plugin_folders(&list.load),
            outcomes: list.outcomes,
            failed_bundled: Vec::new(),
            session_idle: Duration::from_secs(
                60 * u64::from(config.session_idle_minutes.unwrap_or(SESSION_IDLE_MINUTES)),
            ),
        };
        Ok((profile, list.load))
    }

    /// The root folder of each folder plugin of `plugins`, in their order.
    fn plugin_folders(plugins: &[yuke_js::Plugin]) -> Rc<[PathBuf]> {
        let mut folders: Vec<PathBuf> = Vec::new();
        for plugin in plugins {
            // The two parts of a plugin have one folder.
            if let PluginCode::Folder { root, .. } = &plugin.origin
                && !folders.contains(root)
            {
                folders.push(root.clone());
            }
        }
        folders.into()
    }
}

/// The wait of a reload after the end of a turn. The end can start work of a plugin that starts the next turn, such as the
/// report of a subagent, and the reload stops such work.
const RELOAD_QUIET: Duration = Duration::from_millis(300);

/// The name and the text of the failure of each plugin that does not load.
pub(crate) type FailedPlugins = Vec<(String, String)>;

/// The name and the failure of each plugin of `outcomes` that does not load.
pub(crate) fn failed_plugins(outcomes: &[Outcome]) -> FailedPlugins {
    let failed = |outcome: &Outcome| Some((outcome.label().to_owned(), outcome.failure_text()?));
    outcomes.iter().filter_map(failed).collect()
}

/// The default of `sessionIdleMinutes`.
const SESSION_IDLE_MINUTES: u32 = 30;

impl Shared {
    /// Add the runtime `failures` to the outcomes of the profile, and send one notice for the plugins that did not load.
    fn report_failures(&self, failures: Vec<PluginFailure>) {
        let mut failed: FailedPlugins = Vec::new();
        {
            let mut profile = self.profile.borrow_mut();
            let outcomes = &mut profile.outcomes;
            for failure in failures {
                let text = chain_text(&failure);
                match outcomes
                    .iter_mut()
                    .find(|outcome| outcome.failure.is_none() && outcome.name.as_deref() == Some(failure.name()))
                {
                    Some(outcome) => outcome.failure = Some(plugins::Failure::Invalid(text)),
                    // A bundled plugin has no outcome.
                    None => failed.push((failure.name().to_owned(), text)),
                }
            }
            profile.failed_bundled.clone_from(&failed);
            failed.extend(failed_plugins(&profile.outcomes));
        }
        if let Some(notice) = failures_notice(&failed) {
            self.observer.notice(notice);
        }
    }

    /// Send `text` to the observer as a warning of yuke.
    fn warn(&self, text: &str) {
        self.observer.notice(host_notice(None, NoticeLevel::Warn, text));
    }

    /// The providers now.
    fn providers(&self) -> Rc<Providers> {
        Rc::clone(&self.profile.borrow().providers)
    }

    /// The wait of a session with running jobs and no holder before it closes.
    fn session_idle(&self) -> Duration {
        self.profile.borrow().session_idle
    }

    /// The providers of the profile with their models: every provider with `all`, else only the ready ones. Only a ready
    /// provider has models.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Internal`] when `auth.json` does not read or holds no valid content.
    pub(crate) async fn catalog(&self, all: bool) -> Result<ListCatalogResult, AppError> {
        let stored = crate::auth::stored_kinds(self.machine.paths.data.clone())
            .await
            .map_err(|error| AppError::Internal(error.to_string()))?;
        let providers = self.providers();
        let logins = self.logins.borrow();
        let providers = providers
            .iter()
            .filter_map(|provider| {
                let kind = stored.get(provider.id.as_ref()).copied();
                let state = match &provider.auth {
                    Auth::ApiKey(None) => ProviderState::Ready {
                        credential: ProviderCredential::None,
                    },
                    // The order is the order of `api_key`, so the state names the key that a request uses.
                    Auth::ApiKey(Some(_)) if kind == Some(StoredKind::ApiKey) => ProviderState::Ready {
                        credential: ProviderCredential::StoredApiKey,
                    },
                    Auth::ApiKey(Some(name)) => {
                        if variable_key(self, name).is_some() {
                            ProviderState::Ready {
                                credential: ProviderCredential::Variable { name: name.to_string() },
                            }
                        } else {
                            ProviderState::NeedsApiKey {
                                variable: name.to_string(),
                            }
                        }
                    }
                    Auth::OAuth(_) => {
                        let pushed = logins.get(provider.id.as_ref()).is_some_and(LoginSource::has_pushed);
                        if pushed || kind == Some(StoredKind::Login) {
                            ProviderState::Ready {
                                credential: ProviderCredential::Login,
                            }
                        } else {
                            ProviderState::NeedsLogin
                        }
                    }
                };
                (all || matches!(state, ProviderState::Ready { .. })).then(|| catalog::provider_info(provider, state))
            })
            .collect();
        Ok(ListCatalogResult { providers })
    }

    /// The id for a new login of a provider or of an MCP server.
    fn next_login_id(&self) -> LoginId {
        self.last_login.set(self.last_login.get() + 1);
        LoginId(self.last_login.get())
    }

    /// Use the token of `params` for each model request of its provider from the next attempt on, in place of the
    /// stored login. Each open session of the provider takes it, also during a turn.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Invalid`] for a provider without a login flow and for a bad field. A refused update changes
    /// nothing.
    pub(crate) fn update_credential(self: &Rc<Self>, params: UpdateCredentialParams) -> Result<(), AppError> {
        let providers = self.providers();
        let Ok((provider, flow)) = providers.login(&params.provider) else {
            return Err(AppError::Invalid(format!(
                "provider: {} has no login flow, so it takes no credential/update",
                params.provider
            )));
        };
        let source = login_source(self, &provider.id, flow);
        source.push(Pushed::new(params).map_err(AppError::Invalid)?);
        self.observer.catalog_changed();
        Ok(())
    }

    /// Start a device login of `provider`, and give its code and a receiver of its end. A login in progress of the
    /// provider ends as cancelled first. A task polls the provider, saves the login in `auth.json`, and sends
    /// `auth/loginFinished`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Invalid`] for a provider without a login flow, and [`AppError::Internal`] when the provider
    /// does not start the login.
    pub(crate) async fn login(
        self: &Rc<Self>,
        provider: String,
    ) -> Result<(LoginResult, oneshot::Receiver<LoginOutcome>), AppError> {
        let flow = self.providers().login(&provider).map_err(AppError::Invalid)?.1;
        let _start = self.login_start.lock().await;
        if let Some(earlier) = self.pending_logins.borrow_mut().remove(&provider) {
            earlier.stop.cancel();
        }
        let pending = crate::auth::start_login(flow, &*self.machine.exchange)
            .await
            .map_err(|error| AppError::Internal(error.to_string()))?;
        let login_id = self.next_login_id();
        let stop = CancellationToken::new();
        let result = LoginResult {
            login_id,
            verification_url: pending.verification_url.clone(),
            user_code: pending.user_code.clone(),
        };
        let shared = Rc::clone(self);
        let task_provider = provider.clone();
        let task_stop = stop.clone();
        let (end, ended) = oneshot::channel();
        let task = tokio::task::spawn_local(async move {
            let (provider, stop) = (task_provider, task_stop);
            let exchange = Arc::clone(&shared.machine.exchange);
            // Only the polls stop at a cancel. A save that started ends, so the outcome tells what `auth.json` holds.
            let polled = tokio::select! {
                polled = crate::auth::poll_login(&pending, &*exchange) => Some(polled),
                () = stop.cancelled() => None,
            };
            let outcome = match polled {
                None => LoginOutcome::Cancelled,
                Some(Err(error)) => LoginOutcome::Failed {
                    error: error.to_string(),
                },
                Some(Ok(grant)) => {
                    match crate::auth::save_login(&provider, grant, shared.machine.paths.data.clone()).await {
                        Ok(()) => {
                            shared.observer.catalog_changed();
                            LoginOutcome::Succeeded
                        }
                        Err(error) => LoginOutcome::Failed {
                            error: error.to_string(),
                        },
                    }
                }
            };
            // A client of `auth/login` learns the end from the notification.
            _ = end.send(outcome.clone());
            {
                let mut pending = shared.pending_logins.borrow_mut();
                // A newer login of the provider keeps its entry.
                if pending
                    .get(&provider)
                    .is_some_and(|in_progress| in_progress.id == login_id)
                {
                    pending.remove(&provider);
                }
            }
            shared.observer.login_finished(LoginFinishedParams {
                login_id,
                provider,
                outcome,
            });
        });
        // The first poll waits one interval, so the task cannot end before its entry is there.
        let in_progress = InProgress {
            id: login_id,
            stop,
            task,
        };
        self.pending_logins.borrow_mut().insert(provider, in_progress);
        Ok((result, ended))
    }

    /// Ask the login `id` in progress to stop. Its `auth/loginFinished` tells how it ended.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoLogin`] when no login with this id is in progress.
    pub(crate) fn cancel_login(&self, id: LoginId) -> Result<(), AppError> {
        let pending = self.pending_logins.borrow();
        let in_progress = pending
            .values()
            .find(|in_progress| in_progress.id == id)
            .ok_or(AppError::NoLogin(id))?;
        in_progress.stop.cancel();
        Ok(())
    }

    /// Start the login of the MCP server `server` of session `session`, and give its page and a receiver of its end. A
    /// login in progress of the same server ends as cancelled first. A task waits for the end of the login, and it
    /// sends `mcp/loginFinished`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Invalid`] for a server that the session lacks or that needs no login, and
    /// [`AppError::Internal`] when the OAuth metadata of the server does not allow a login.
    pub(crate) async fn mcp_login(
        self: &Rc<Self>,
        session: SessionId,
        server: &str,
        servers: &Servers,
    ) -> Result<(McpLoginResult, oneshot::Receiver<LoginOutcome>), AppError> {
        // With a fixed `callbackPort`, the earlier listener closes when its task next runs. The awaits of the new login
        // come before it listens, so the port is free.
        self.cancel_mcp_logins(session, Some(server));
        let (pending, outcome) = servers.login(server).await?;
        let login_id = self.next_login_id();
        let result = McpLoginResult {
            login_id,
            url: pending.url().to_owned(),
        };
        let (shared, finished_server) = (Rc::clone(self), server.to_owned());
        let (end, ended) = oneshot::channel();
        tokio::task::spawn_local(async move {
            let outcome = match outcome.await {
                Ok(()) => LoginOutcome::Succeeded,
                Err(LoginError::Cancelled) => LoginOutcome::Cancelled,
                Err(error) => LoginOutcome::Failed {
                    error: error.to_string(),
                },
            };
            // A plugin learns the end from the receiver, and a client from the notification.
            _ = end.send(outcome.clone());
            shared.mcp_logins.borrow_mut().remove(&login_id);
            shared.observer.mcp_login_finished(McpLoginFinishedParams {
                login_id,
                session_id: session,
                server: finished_server,
                outcome,
            });
        });
        // No await lies between the spawn and the insert, so the task cannot end before its entry is there.
        self.mcp_logins.borrow_mut().insert(
            login_id,
            McpLogin {
                session,
                server: server.to_owned(),
                login: pending,
            },
        );
        Ok((result, ended))
    }

    /// Finish the MCP login `id` with the address `redirect_url` of the redirect.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoLogin`] when no MCP login with this id is in progress, and [`AppError::Invalid`] when the
    /// address is not the redirect of the login. The login goes on to wait.
    pub(crate) fn complete_mcp_login(&self, id: LoginId, redirect_url: &str) -> Result<(), AppError> {
        let logins = self.mcp_logins.borrow();
        Ok(logins
            .get(&id)
            .ok_or(AppError::NoLogin(id))?
            .login
            .complete(redirect_url)?)
    }

    /// Ask the MCP login `id` in progress to stop. Its `mcp/loginFinished` tells how it ended: a login whose redirect
    /// came already still finishes.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoLogin`] when no MCP login with this id is in progress.
    pub(crate) fn cancel_mcp_login(&self, id: LoginId) -> Result<(), AppError> {
        self.mcp_logins
            .borrow()
            .get(&id)
            .ok_or(AppError::NoLogin(id))?
            .login
            .cancel();
        Ok(())
    }

    /// Ask each MCP login of session `session` to stop, or only the logins of `server` when it is `Some`. Each login
    /// sends its `mcp/loginFinished`.
    fn cancel_mcp_logins(&self, session: SessionId, server: Option<&str>) {
        for login in self.mcp_logins.borrow().values() {
            if login.session == session && server.is_none_or(|server| login.server == server) {
                login.login.cancel();
            }
        }
    }

    /// Remove what yuke stored for `provider`: its login or its API key in `auth.json`, and the token of
    /// `credential/update`. A login in progress of the provider ends first, and the removal comes after its task.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Invalid`] for an unknown provider, and [`AppError::Internal`] when yuke cannot update
    /// `auth.json`.
    pub(crate) async fn logout(&self, provider: &str) -> Result<(), AppError> {
        self.providers().get(provider).map_err(AppError::Invalid)?;
        let _start = self.login_start.lock().await;
        let earlier = self.pending_logins.borrow_mut().remove(provider);
        if let Some(earlier) = earlier {
            earlier.stop.cancel();
            // A save that started still ends, so the removal waits for the task and comes after the save.
            earlier
                .task
                .await
                .map_err(|error| AppError::Internal(format!("the login task failed: {error}")))?;
        }
        if let Some(source) = self.logins.borrow().get(provider) {
            source.clear_push();
        }
        crate::auth::logout(provider, self.machine.paths.data.clone())
            .await
            .map_err(|error| AppError::Internal(error.to_string()))?;
        self.observer.catalog_changed();
        Ok(())
    }

    /// Store `api_key` in `auth.json` as the API key of `provider`. The new key replaces the stored key and wins over
    /// the variable of the provider.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Invalid`] for an unknown provider, a provider without an API key variable, or a bad key, and
    /// [`AppError::Internal`] when yuke cannot update `auth.json`.
    pub(crate) async fn set_api_key(&self, provider: &str, api_key: String) -> Result<(), AppError> {
        match &self.providers().get(provider).map_err(AppError::Invalid)?.auth {
            Auth::ApiKey(Some(_)) => {}
            Auth::ApiKey(None) => return Err(AppError::Invalid(format!("{provider} takes no API key"))),
            Auth::OAuth(_) => {
                return Err(AppError::Invalid(format!(
                    "{provider} takes a login, not an API key: send auth/login"
                )));
            }
        }
        if api_key.is_empty() {
            return Err(AppError::Invalid("apiKey: send a value that is not empty".to_owned()));
        }
        crate::auth::set_api_key(provider, api_key, self.machine.paths.data.clone())
            .await
            .map_err(|error| AppError::Internal(error.to_string()))?;
        self.observer.catalog_changed();
        Ok(())
    }

    /// The plugins of `config.json` with their state, for `plugin/list`.
    pub(crate) fn list_plugins(&self) -> Result<ListPluginsResult, AppError> {
        let profile = self.profile.borrow();
        let plugins = plugins::manager::list(&self.machine.paths, &profile.outcomes)?;
        let bundled = profile.failed_bundled.iter().cloned();
        let bundled = bundled.map(|(name, error)| FailedPlugin { name, error });
        let failures = bundled.chain(plugins.iter().filter_map(plugins::failure_of)).collect();
        Ok(ListPluginsResult { plugins, failures })
    }

    /// Install the locked commits and lock the new Git plugins, for `plugin/sync`.
    pub(crate) async fn sync_plugins(&self) -> Result<SyncPluginsResult, AppError> {
        plugins::manager::sync(&self.machine.paths, false, &|_| {})
            .await
            .map_err(AppError::from)
    }

    /// The new commits of the Git plugins of the target, for `plugin/check`.
    pub(crate) async fn check_plugins(&self, params: CheckPluginsParams) -> Result<CheckPluginsResult, AppError> {
        plugins::manager::check(&self.machine.paths, &params.target, &|_| {})
            .await
            .map_err(AppError::from)
    }

    /// Write the new commits of changes into `plugins.lock`, for `plugin/apply`.
    pub(crate) async fn apply_plugins(&self, params: ApplyPluginsParams) -> Result<(), AppError> {
        plugins::manager::apply(&self.machine.paths, &params.plugins)
            .await
            .map_err(AppError::from)
    }

    /// The plugins of a Git repository, for `plugin/find`.
    pub(crate) async fn find_plugins(&self, params: FindPluginsParams) -> Result<FindPluginsResult, AppError> {
        let plugins = plugins::manager::find(&self.machine.paths, &params.git)
            .await
            .map_err(AppError::from)?;
        Ok(FindPluginsResult { plugins })
    }

    /// Add plugins of a Git repository to `config.json`, and install and lock them, for `plugin/add`.
    pub(crate) async fn add_plugins(&self, params: AddPluginsParams) -> Result<AddPluginsResult, AppError> {
        let plugins = plugins::manager::add(
            &self.machine.paths,
            &params.git,
            &params.names,
            params.reference.as_deref(),
            &|_| {},
        )
        .await
        .map_err(AppError::from)?;
        Ok(AddPluginsResult { plugins })
    }

    /// Remove a plugin from `config.json` and `plugins.lock`, for `plugin/remove`.
    pub(crate) async fn remove_plugin(&self, params: yuke_protocol::RemovePluginParams) -> Result<(), AppError> {
        plugins::manager::remove(&self.machine.paths, &params.name)
            .await
            .map_err(AppError::from)
    }

    /// The plugin folders now.
    fn plugin_folders(&self) -> Rc<[PathBuf]> {
        Rc::clone(&self.profile.borrow().plugin_folders)
    }
}

/// The core of one mode of yuke: the store, the JavaScript runtime, the jobs, the logins, and the open sessions.
pub(crate) struct App {
    shared: Rc<Shared>,
    /// Runs the server parts of the plugins, or `None` after the shutdown. A load and a reload hold the lock.
    server: tokio::sync::Mutex<Option<Slot>>,
    /// The last load of the server parts, for the terminal parts.
    loaded: watch::Sender<Option<Loaded>>,
    /// The first load ended. It wakes its waiters in their order, and a `watch` does not.
    first_loaded: CancellationToken,
    /// The shutdown starts. It ends the first load and a reload.
    stopping: CancellationToken,
    processes_folder: PathBuf,
    sessions: Rc<SessionService>,
}

/// The plugins of a load, and what their server parts gave. The terminal parts load after them.
#[derive(Debug, Clone)]
pub(crate) struct Loaded {
    pub(crate) plugins: Vec<yuke_js::Plugin>,
    pub(crate) parts: ServerParts,
}

/// The engine of the server parts.
struct Slot {
    engine: Engine,
    /// The engine that a reload starts or replaces. A dropped reload leaves it here, so the shutdown runs its cleanups.
    other: Option<Engine>,
}

impl Slot {
    fn new(engine: Engine) -> Slot {
        Slot { engine, other: None }
    }

    /// Use the engine that the reload started. The one before it waits for [`Slot::stop_other`].
    fn swap(&mut self) {
        if let Some(new) = &mut self.other {
            std::mem::swap(&mut self.engine, new);
        }
    }

    /// Stop the engine that a reload left, and run the cleanups of its plugins.
    async fn stop_other(&mut self, shared: &Shared) {
        if let Some(other) = &self.other {
            // A drop during the cleanups leaves the engine for the shutdown, which waits for the same cleanups.
            close_plugins(shared, &other.runtime).await;
        }
        if let Some(other) = self.other.take() {
            stop_engine(shared, other).await;
        }
    }

    async fn stop(mut self, shared: &Shared) {
        self.stop_other(shared).await;
        stop_engine(shared, self.engine).await;
    }
}

/// A JavaScript runtime with its plugins, and the task that reports its faults and notices.
struct Engine {
    runtime: Runtime,
    reporter: JoinHandle<()>,
}

impl App {
    /// [`App::prepare`], and then the whole plugin load.
    #[cfg(test)]
    pub(crate) async fn start(
        machine: Machine,
        mode: RunMode,
        observer: Rc<dyn Observer>,
        store: Arc<dyn Store>,
        timer: Rc<dyn Timer>,
    ) -> Result<Rc<App>, String> {
        let (app, plugins) = Self::prepare(machine, mode, observer, store, timer).await?;
        app.load_plugins(plugins).await;
        Ok(app)
    }

    /// Start the JavaScript runtime with the built-in tools, and give the app and the plugins of the profile for
    /// [`App::load_plugins`]. The sessions keep their events in `store`. Before each retry of a model request, the app
    /// waits with `timer`. The app sends its notices and the plugin events to `observer`.
    ///
    /// # Errors
    ///
    /// Returns a text for the user when a part does not start.
    pub(crate) async fn prepare(
        machine: Machine,
        mode: RunMode,
        observer: Rc<dyn Observer>,
        store: Arc<dyn Store>,
        timer: Rc<dyn Timer>,
    ) -> Result<(Rc<App>, Vec<yuke_js::Plugin>), String> {
        let mcp: yuke_mcp::Config = read_json(&machine.paths.config.join("mcp.json"))?.unwrap_or_default();
        let facts = Rc::new(facts::Facts::default());
        let observer: Rc<dyn Observer> = Rc::new(facts::Noticed {
            observer,
            facts: Rc::clone(&facts),
        });
        let (profile, plugins) = Profile::load(&machine.paths)?;
        // The full outputs of the commands and the logs of the jobs go to a folder of this process, which the shutdown
        // removes. A test keeps the folder in its own place.
        let processes_folder = match &machine.test {
            Some(test) => test.processes.clone(),
            None => std::env::temp_dir().join(format!(
                "yuke-{}-{:016x}",
                std::process::id(),
                RandomState::new().hash_one(0_u8)
            )),
        };
        let processes = Rc::new(match mode {
            RunMode::Server => Processes::new(processes_folder.clone()),
            RunMode::Print => Processes::without_jobs(processes_folder.clone()),
        });
        let (login_removed, mut removals) = mpsc::unbounded_channel();
        let told = Rc::clone(&observer);
        // It ends with the last credential source.
        tokio::task::spawn_local(async move {
            while removals.recv().await.is_some() {
                told.catalog_changed();
            }
        });
        let shared = Rc::new(Shared {
            machine,
            profile: RefCell::new(profile),
            store,
            timer,
            processes,
            observer,
            mode,
            mcp,
            last_question: Rc::default(),
            facts,
            logins: RefCell::default(),
            login_removed,
            pending_logins: RefCell::default(),
            login_start: tokio::sync::Mutex::default(),
            mcp_logins: RefCell::default(),
            last_login: Cell::new(0),
        });
        let sessions = SessionService::new(Rc::clone(&shared));
        let server = match start_server_engine(&shared, &sessions).await {
            Ok(server) => server,
            Err(error) => {
                if let Err(shutdown) = shared.processes.shutdown().await {
                    shared.warn(&format!("{}: {shutdown}", processes_folder.display()));
                }
                return Err(chain_text(&error));
            }
        };
        sessions.set_runtime(server.runtime.handle());
        let app = App {
            shared,
            server: tokio::sync::Mutex::new(Some(Slot::new(server))),
            loaded: watch::Sender::new(None),
            first_loaded: CancellationToken::new(),
            stopping: CancellationToken::new(),
            processes_folder,
            sessions,
        };
        Ok((Rc::new(app), plugins))
    }

    /// Load the server parts of `plugins`. The plugins that do not load give one notice, and the other plugins load.
    ///
    /// A load has no limit. [`App::end_loading`] or a drop ends it, and the shutdown still runs the cleanups of the
    /// plugins that loaded.
    pub(crate) async fn load_plugins(&self, plugins: Vec<yuke_js::Plugin>) {
        let load = async {
            let server = self.server.lock().await;
            let Some(slot) = server.as_ref() else { return };
            let load = slot.engine.runtime.handle().load_server_parts(&plugins).await;
            self.finish_load(plugins, load);
        };
        tokio::select! {
            () = load => {}
            () = self.stopping.cancelled() => {}
        }
    }

    /// Wait for the end of the first load of the server parts. The waits end in the order of their first polls.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Stopped`] when [`App::end_loading`] came first.
    pub(crate) async fn first_load(&self) -> Result<(), AppError> {
        tokio::select! {
            biased;
            () = self.first_loaded.cancelled() => Ok(()),
            () = self.stopping.cancelled() => Err(AppError::Stopped),
        }
    }

    /// Report the failures of `load`, and give the load to the terminal parts.
    fn finish_load(&self, plugins: Vec<yuke_js::Plugin>, load: ServerLoad) {
        for outcome in &mut self.shared.profile.borrow_mut().outcomes {
            outcome.ignores_options = (outcome.name.as_deref()).is_some_and(|name| load.parts.ignores_options(name));
        }
        self.shared.report_failures(load.failures);
        self.loaded.send_replace(Some(Loaded {
            plugins,
            parts: load.parts,
        }));
        self.first_loaded.cancel();
    }

    /// Gives each load of the server parts, for the terminal parts.
    pub(crate) fn loaded(&self) -> watch::Receiver<Option<Loaded>> {
        self.loaded.subscribe()
    }

    /// Load the server parts of `config.json` and the providers of `providers.json` again. The reload waits until no
    /// turn runs and no session opens or closes. It calls `waits` before its first wait, and `cancel` ends only the wait.
    /// The shutdown ends the reload at any time.
    ///
    /// Each open session stays open. Its process jobs go on, and its plugin jobs stop. Its next turn takes the tools and
    /// hooks of the new plugins. A new session scans the skill folders of the new plugin list.
    ///
    /// # Errors
    ///
    /// - Returns [`AppError::Cancelled`] and [`AppError::Stopped`].
    /// - Returns [`AppError::Invalid`] when yuke cannot read or check `config.json`, `plugins.lock`, or
    ///   `providers.json`.
    /// - Returns [`AppError::Internal`] when the new runtime does not start.
    ///
    /// Each error keeps the old plugins and providers. A plugin that does not load is no error: the other plugins load,
    /// and a notice tells which one failed.
    pub(crate) async fn reload(&self, cancel: &CancellationToken, waits: impl FnOnce()) -> Result<(), AppError> {
        tokio::select! {
            biased;
            () = self.stopping.cancelled() => Err(AppError::Stopped),
            reloaded = self.reload_when_idle(cancel, waits) => reloaded,
        }
    }

    async fn reload_when_idle(&self, cancel: &CancellationToken, waits: impl FnOnce()) -> Result<(), AppError> {
        let mut waits = Some(waits);
        let mut server = if let Ok(server) = self.server.try_lock() {
            server
        } else {
            // Another load or reload runs.
            if let Some(waits) = waits.take() {
                waits();
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(AppError::Cancelled),
                server = self.server.lock() => server,
            }
        };
        let slot = server.as_mut().ok_or(AppError::Stopped)?;
        let mut told = false;
        let (reload, held) = loop {
            let settled = self.sessions.settled();
            // A turn starts only under the session lock, so no turn starts while the reload holds each one. A failed try
            // drops its holds, because a turn can wait for the turn of another session.
            let busy = match self.sessions.start_reload() {
                Ok(reload) => {
                    let mut held = Vec::with_capacity(reload.sessions.len());
                    let busy = reload.sessions.iter().find(|live| {
                        let hold = live.try_hold();
                        let busy = hold.is_none();
                        held.extend(hold);
                        busy
                    });
                    match busy {
                        None => break (reload, held),
                        Some(busy) => Some(Rc::clone(busy)),
                    }
                }
                Err(AppError::Changing(_)) => None,
                Err(error) => return Err(error),
            };
            if let Some(waits) = waits.take() {
                waits();
            }
            if busy.is_some() && !told {
                told = true;
                let text = "The reload waits for the running turns";
                self.shared.observer.notice(host_notice(None, NoticeLevel::Info, text));
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(AppError::Cancelled),
                () = async {
                    match busy {
                        Some(live) => {
                            live.turn_end().await;
                            tokio::time::sleep(RELOAD_QUIET).await;
                        }
                        None => settled.await,
                    }
                } => {}
            }
        };
        let replaced = self.replace_server_parts(slot, &reload.sessions).await;
        drop(held);
        drop(reload);
        let (plugins, load) = replaced?;
        // The new server parts answer from now on, so the clients follow them before the cleanups of the old ones.
        self.finish_load(plugins, load);
        self.shared.observer.profile_reloaded();
        slot.stop_other(&self.shared).await;
        Ok(())
    }

    /// Load the profile and its server parts in a new engine, and move `sessions` to it. The caller holds each session.
    async fn replace_server_parts(
        &self,
        slot: &mut Slot,
        sessions: &[Rc<LiveSession>],
    ) -> Result<(Vec<yuke_js::Plugin>, ServerLoad), AppError> {
        // The new plugins use the new providers, for example in a model request of their `apply`.
        let (profile, plugins) = Profile::load(&self.shared.machine.paths).map_err(AppError::Invalid)?;
        let old_profile = std::mem::replace(&mut *self.shared.profile.borrow_mut(), profile);
        // The new plugins load before the old plugins close. An engine cannot load plugins after it closes its plugins.
        let started = start_server_engine(&self.shared, &self.sessions).await;
        let handle = match started {
            Ok(server) => slot.other.insert(server).runtime.handle(),
            Err(error) => {
                *self.shared.profile.borrow_mut() = old_profile;
                return Err(AppError::Internal(chain_text(&error)));
            }
        };
        let load = handle.load_server_parts(&plugins).await;
        let mut opened = Vec::with_capacity(sessions.len());
        for live in sessions {
            match live.open_plugins(&handle).await {
                Ok(script) => opened.push((live, script)),
                Err(error) => {
                    // Each cleanup ends before the runtime stops.
                    for (_, script) in opened {
                        live::close_plugins(&self.shared, &script).await;
                    }
                    slot.stop_other(&self.shared).await;
                    *self.shared.profile.borrow_mut() = old_profile;
                    return Err(error);
                }
            }
        }
        for (live, script) in opened {
            live.replace_plugins(script).await;
        }
        self.sessions.set_runtime(handle);
        slot.swap();
        Ok((plugins, load))
    }

    /// The open sessions and the calls on them.
    pub(crate) fn sessions(&self) -> &Rc<SessionService> {
        &self.sessions
    }

    /// The facts of the machine.
    pub(crate) fn machine(&self) -> &Machine {
        &self.shared.machine
    }

    /// The store of the sessions.
    pub(crate) fn store(&self) -> &dyn Store {
        self.shared.store.as_ref()
    }

    /// The providers of the profile now.
    pub(crate) fn providers(&self) -> Rc<Providers> {
        self.shared.providers()
    }

    /// The parts that the open sessions share: the logins, the credentials, and the plugin manager calls.
    pub(crate) fn shared(&self) -> &Rc<Shared> {
        &self.shared
    }

    /// End the first load or a reload at any point, and refuse each later one. The caller shuts the app down next, because
    /// the end can leave the profile without its plugins.
    pub(crate) fn end_loading(&self) {
        self.stopping.cancel();
    }

    /// End the first load or a reload, close each session, close the plugins, stop the runtime, and stop the jobs.
    pub(crate) async fn shutdown(&self) {
        self.end_loading();
        let slot = self.server.lock().await.take();
        self.sessions.close_all().await;
        if let Some(slot) = slot {
            slot.stop(&self.shared).await;
        }
        if let Err(error) = self.shared.processes.shutdown().await {
            self.shared
                .warn(&format!("{}: {error}", self.processes_folder.display()));
        }
    }
}

/// Why the app refused or failed a request.
#[derive(Debug)]
pub(crate) enum AppError {
    /// The session is not open.
    NotOpen(SessionId),
    /// The session is open, so the app cannot remove it.
    Open(SessionId),
    /// A value of the request cannot work: a model, a folder, or an input. The text tells why.
    Invalid(String),
    /// A turn runs or input waits, so the settings cannot change.
    Busy,
    /// The session runs no job with this id.
    NoJob(JobId),
    /// The session has no open question with this id.
    NoInteraction(InteractionId),
    /// No login with this id is in progress.
    NoLogin(LoginId),
    /// No plugin of this name runs, or it does not know the request. The text names both.
    NoExtension(String),
    /// Another client answers the requests of the plugin with this name.
    ExtensionOwned(String),
    /// The client cancelled the request.
    Cancelled,
    /// The connection sent no `initialize` yet.
    NotInitialized,
    /// A plugin failed to answer a request of a client. The text tells why.
    Extension(String),
    /// The session has no blob with the requested digest.
    NoBlob,
    /// Another call opens or closes the session now.
    Changing(SessionId),
    /// A reload runs, so no session opens or closes.
    Reloading,
    /// The shutdown started, so no session opens.
    Stopped,
    /// The store failed.
    Store(StoreError),
    /// A part of yuke failed. The text tells why.
    Internal(String),
}

impl From<LoginError> for AppError {
    fn from(error: LoginError) -> AppError {
        match error {
            LoginError::Refused(text) => AppError::Invalid(text),
            LoginError::Failed(_) | LoginError::Cancelled => AppError::Internal(error.to_string()),
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppError::NotOpen(id) => write!(f, "the session {id} is not open: create, fork, or load it first"),
            AppError::Open(id) => write!(f, "the session {id} is open: close it with session/close first"),
            AppError::Invalid(text)
            | AppError::Internal(text)
            | AppError::NoExtension(text)
            | AppError::Extension(text) => f.write_str(text),
            AppError::ExtensionOwned(extension) => {
                write!(f, "another client answers the requests of the plugin {extension}")
            }
            AppError::Cancelled => f.write_str("the client cancelled the request"),
            AppError::NotInitialized => f.write_str("send initialize first"),
            AppError::Busy => f.write_str("a turn runs or waits: change the settings after it ends"),
            AppError::NoJob(id) => write!(f, "the session runs no job {id}"),
            AppError::NoInteraction(id) => write!(f, "the session has no open question {}", id.0),
            AppError::NoLogin(id) => write!(f, "no login {} is in progress", id.0),
            AppError::NoBlob => f.write_str("the session has no blob with this digest"),
            AppError::Changing(id) => write!(
                f,
                "another call opens or closes the session {id}: try again when that call ends"
            ),
            AppError::Reloading => f.write_str("a reload runs: try again when the reload ends"),
            AppError::Stopped => f.write_str("yuke shuts down"),
            AppError::Store(error) => fmt::Display::fmt(error, f),
        }
    }
}

impl From<plugins::manager::Error> for AppError {
    fn from(error: plugins::manager::Error) -> Self {
        match error {
            plugins::manager::Error::Invalid(text) => AppError::Invalid(text),
            plugins::manager::Error::Internal(text) => AppError::Internal(text),
        }
    }
}

impl From<StoreError> for AppError {
    fn from(error: StoreError) -> Self {
        AppError::Store(error)
    }
}

impl Error for AppError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            AppError::Store(error) => error.source(),
            _ => None,
        }
    }
}

/// Start the engine of the server parts for `shared`.
async fn start_server_engine(shared: &Rc<Shared>, sessions: &Rc<SessionService>) -> Result<Engine, yuke_js::Error> {
    let test = shared.machine.test.as_ref();
    let (runtime, reports) = Runtime::start(Options {
        cache: test.map_or_else(|| shared.machine.paths.typescript_cache(), |test| test.cache.clone()),
        processes: Rc::clone(&shared.processes),
        models: Rc::new(PluginModels(Rc::clone(shared))),
        sessions: Rc::new(PluginSessions {
            login_ends: RefCell::default(),
            service: Rc::downgrade(sessions),
            shared: Rc::clone(shared),
        }),
        client: test.map(|test| Rc::clone(&test.client)),
        http: Arc::clone(&shared.machine.http),
        interface: None,
        interrupt: shared.machine.interrupt.clone(),
        internal_imports: shared.machine.internal_imports,
        test_host: test.map(|test| Rc::clone(&test.host) as Rc<dyn yuke_js::TestHost>),
    })
    .await?;
    let copy = test.map(|test| test.reports.clone());
    let reporter = tokio::task::spawn_local(report(reports, Rc::clone(&shared.observer), copy));
    let engine = Engine { runtime, reporter };
    if let Err(error) = engine.runtime.import("yuke:internal/builtins").await {
        stop_engine(shared, engine).await;
        return Err(error);
    }
    Ok(engine)
}

/// Run the cleanups of the plugins of `runtime`.
async fn close_plugins(shared: &Shared, runtime: &Runtime) {
    if let Err(error) = runtime.close_plugins().await {
        shared.warn(&chain_text(&error));
    }
}

/// Close the plugins of `engine`, stop its runtime, and wait for the end of its reports. The process jobs go on, because
/// they belong to the processes.
async fn stop_engine(shared: &Shared, engine: Engine) {
    let Engine { runtime, reporter } = engine;
    close_plugins(shared, &runtime).await;
    if let Err(error) = runtime.shutdown().await {
        shared.warn(&chain_text(&error));
    }
    // The shutdown of the runtime closes the channel of the reports, so the reporter ends.
    if let Err(error) = reporter.await {
        shared.warn(&format!(
            "yuke could not report the faults and notices of the JavaScript: {error}"
        ));
    }
}

/// The model of `reference`, with the credential source of its provider: an API key, or the login of `shared`.
fn model_of(reference: &ModelReference, shared: &Shared) -> Result<ModelAccess, AppError> {
    let selector = format!("{}/{}", reference.provider, reference.model);
    let providers = shared.providers();
    let entry = providers
        .lookup(&selector)
        .map_err(|error| AppError::Invalid(format!("{selector}: {error}")))?;
    let provider = entry.provider;
    let source: Arc<dyn CredentialSource> = match &provider.auth {
        Auth::ApiKey(Some(name)) => {
            let key = api_key(shared, &provider.id, name)?.ok_or_else(|| {
                AppError::Invalid(format!(
                    "no API key for {}: run /login {} or set {name}",
                    provider.name, provider.id
                ))
            })?;
            Arc::new(Credential::ApiKey(key.into()))
        }
        Auth::ApiKey(None) => Arc::new(Credential::None),
        Auth::OAuth(flow) => Arc::new(login_source(shared, &provider.id, *flow)),
    };
    let target = entry
        .bind()
        .map_err(|error| AppError::Invalid(format!("{}/{}: {error}", provider.id, entry.model.id)))?;
    Ok(ModelAccess {
        target,
        source,
        context_window: entry.model.limits.context_window,
    })
}

/// Save `settings` in `session`, and return the saved event. A new folder is saved without links, and the saved folder
/// stays as it is. A model that cannot run saves nothing.
async fn save_settings(
    session: &mut Session,
    mut settings: SessionSettings,
    shared: &Shared,
) -> Result<StoredEvent, AppError> {
    if settings.folder != session.settings().folder {
        settings.folder = canonical(settings.folder).await?;
    }
    model_of(&settings.model, shared)?;
    let event_number = session
        .set_settings(settings.clone())
        .await
        .map_err(|error| match error {
            SessionError::Store(error) => error.into(),
            error => AppError::Internal(chain_text(&error)),
        })?;
    Ok(StoredEvent {
        event_number,
        event: SessionEvent::Settings(settings),
    })
}

/// The API key of the provider `id` with the variable `name`: the key in `auth.json`, else the variable when it holds a
/// key.
///
/// # Errors
///
/// Returns [`AppError::Internal`] when `auth.json` does not read or holds no valid content.
fn api_key(shared: &Shared, id: &str, name: &str) -> Result<Option<String>, AppError> {
    let stored =
        crate::auth::api_key(id, &shared.machine.paths.data).map_err(|error| AppError::Internal(error.to_string()))?;
    Ok(stored.or_else(|| variable_key(shared, name)))
}

/// The API key in the environment variable `name`, when it is set, UTF-8, and not empty.
fn variable_key(shared: &Shared, name: &str) -> Option<String> {
    (shared.machine.variable)(name)
        .and_then(|key| key.into_string().ok())
        .filter(|key| !key.is_empty())
}

/// The credential source of the provider `id` with the login `flow`. Each session of the provider shares it, so one
/// refresh and one push serve them all.
fn login_source(shared: &Shared, id: &str, flow: Flow) -> LoginSource {
    let mut logins = shared.logins.borrow_mut();
    if let Some(source) = logins.get(id) {
        return source.clone();
    }
    let source = LoginSource::new(
        id.to_owned(),
        flow,
        &shared.machine.paths.data,
        Arc::clone(&shared.machine.exchange),
        shared.login_removed.clone(),
    );
    logins.insert(id.to_owned(), source.clone());
    source
}

/// `folder` without links. It must be a folder.
async fn canonical(folder: PathBuf) -> Result<PathBuf, AppError> {
    blocking(move || {
        let canonical = folder
            .canonicalize()
            .map_err(|error| AppError::Invalid(format!("{}: {error}", folder.display())))?;
        if !canonical.is_dir() {
            return Err(AppError::Invalid(format!("{}: not a folder", folder.display())));
        }
        Ok(canonical)
    })
    .await
}

/// The system prompt of a session in `workspace`, with the skills of the plugin folders `plugins`.
async fn system_prompt(workspace: PathBuf, home: Option<PathBuf>, plugins: Vec<PathBuf>) -> Result<Prompt, AppError> {
    blocking(move || {
        prompt::system_prompt(&Environment {
            workspace: &workspace,
            home: home.as_deref(),
            plugins: &plugins,
            shell: yuke_js::shell(),
            now: SystemTime::now(),
        })
        .map_err(AppError::Internal)
    })
    .await
}

/// Run `f` on a thread for blocking work, so a slow file system does not hold the other sessions.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, AppError> + Send + 'static) -> Result<T, AppError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|error| AppError::Internal(error.to_string()))?
}

/// Send each report to `observer`. A script fault becomes a warning of yuke, and an entry of `console` becomes a notice
/// from the source `console`. A notice or an event of a plugin goes as it is. `copy`, the runner of a test, gets each
/// report first as it is.
pub(crate) async fn report(
    mut reports: mpsc::UnboundedReceiver<Report>,
    observer: Rc<dyn Observer>,
    copy: Option<mpsc::UnboundedSender<Report>>,
) {
    while let Some(report) = reports.recv().await {
        if let Some(copy) = &copy
            && copy.send(report.clone()).is_err()
        {
            // The runner of the test has left.
        }
        match report {
            Report::Fault(fault) => {
                observer.notice(host_notice(
                    None,
                    NoticeLevel::Warn,
                    format!("A script failed: {fault}"),
                ));
            }
            Report::Notice(notice) => observer.notice(notice),
            Report::Event(event) => observer.event(event),
            Report::Console { level, text } => observer.notice(NoticeParams {
                session_id: None,
                level,
                source: "console".to_owned(),
                text,
            }),
        }
    }
}

/// The notice of the plugins that did not load, from their names and failures. One failure gives its own text, and more
/// give their names.
pub(crate) fn failures_notice(failed: &[(String, String)]) -> Option<NoticeParams> {
    let text = match failed {
        [] => return None,
        [(_, text)] => text.clone(),
        _ => {
            let names: Vec<&str> = failed.iter().map(|(name, _)| name.as_str()).collect();
            format!(
                "{} plugins did not load: {} · /plugins or `yuke plugin list` shows why",
                names.len(),
                names.join(", ")
            )
        }
    };
    Some(host_notice(None, NoticeLevel::Error, text))
}

/// Write `text` to stderr as a notice of yuke.
pub(crate) fn warn(text: &str) {
    // No one reads stderr, so the notice has nowhere to go.
    _ = writeln!(io::stderr(), "yuke: {text}");
}

/// Write `text`, the result of a command, as one line of stdout.
pub(crate) fn say(text: &str) -> Result<(), String> {
    writeln!(io::stdout(), "{text}").map_err(|error| format!("yuke could not write the output: {error}"))
}

/// Write `text`, a step of the work of a command, as one line of stderr, so stdout keeps only the result.
pub(crate) fn progress(text: &str) {
    // A step that does not show changes nothing of the work.
    _ = writeln!(io::stderr(), "{text}…");
}

/// The store of the sessions in the data folder `data`.
///
/// # Errors
///
/// Returns a text for the user when the store does not open.
pub(crate) async fn open_store(data: &Path) -> Result<Arc<dyn Store>, String> {
    Ok(Arc::new(
        FileStore::open(data).await.map_err(|error| chain_text(&error))?,
    ))
}

/// Waits with the tokio timer.
pub(crate) struct TokioTimer;

#[async_trait(?Send)]
impl Timer for TokioTimer {
    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keeps each notice that it receives.
    #[derive(Default)]
    struct Recorder(RefCell<Vec<NoticeParams>>);

    impl Observer for Recorder {
        fn notice(&self, notice: NoticeParams) {
            self.0.borrow_mut().push(notice);
        }
    }

    #[tokio::test(flavor = "local")]
    async fn a_console_entry_and_a_fault_become_notices() {
        let (reports, receiver) = mpsc::unbounded_channel();
        let recorder = Rc::new(Recorder::default());
        reports
            .send(Report::Console {
                level: NoticeLevel::Error,
                text: "for the operator".to_owned(),
            })
            .unwrap();
        reports
            .send(Report::Fault(yuke_js::ScriptError {
                name: None,
                message: "lost".to_owned(),
                stack: None,
            }))
            .unwrap();
        drop(reports);

        report(receiver, Rc::clone(&recorder) as Rc<dyn Observer>, None).await;

        let notices: Vec<(NoticeLevel, String, String)> = recorder
            .0
            .borrow_mut()
            .iter()
            .map(|notice| (notice.level, notice.source.clone(), notice.text.clone()))
            .collect();
        assert_eq!(
            notices,
            [
                (NoticeLevel::Error, "console".to_owned(), "for the operator".to_owned()),
                (
                    NoticeLevel::Warn,
                    "host:yuke".to_owned(),
                    "A script failed: lost".to_owned()
                ),
            ]
        );
    }
}
