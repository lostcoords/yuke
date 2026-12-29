//! The answers to the requests of the protocol, for the clients and for the server parts of the plugins.

use yuke_engine::chain_text;
use yuke_protocol::{
    AddPluginsResult, ClientNotification, ClientRequest, EmptyParams, EmptyResult, FindPluginsResult, GetBlobResult,
    Input, InputKind, InputResult, InputSource, ListEventsResult, RemoveInputResult, ServerResult, SessionResult,
};

use super::AppError;
use super::plugin_sessions::PluginSessions;
use super::sessions::SessionService;
use crate::plugins::manager;

/// The caller determines who holds a session and who gets the login result.
pub(crate) enum Caller<'a> {
    Client,
    Plugin(&'a PluginSessions),
}

impl SessionService {
    /// Do what `call` asks, and give its result. Only server plugins open sessions without a client subscription.
    ///
    /// # Errors
    ///
    /// Returns why the request failed, and [`AppError::Invalid`] for a request about the connection of a client.
    #[expect(clippy::too_many_lines, reason = "one short arm per request of the protocol")]
    pub(crate) async fn answer(&self, call: ClientRequest, caller: Caller<'_>) -> Result<ServerResult, AppError> {
        let shared = &self.shared;
        let paths = &shared.machine.paths;
        let done = |()| EmptyResult {};
        Ok(match call {
            ClientRequest::UpdateCredential(params) if matches!(caller, Caller::Client) => {
                ServerResult::UpdateCredential(done(shared.update_credential(params)?))
            }
            ClientRequest::Initialize(_)
            | ClientRequest::UpdateCredential(_)
            | ClientRequest::LoadSession(_)
            | ClientRequest::UnsubscribeSession(_)
            | ClientRequest::ServeExtensions(_)
            | ClientRequest::RequestExtension(_)
            | ClientRequest::ReloadProfile(_) => {
                return Err(AppError::Invalid(
                    "only a client of the server makes this request".to_owned(),
                ));
            }
            ClientRequest::NewSession(params) => ServerResult::NewSession(SessionResult {
                session_id: self.create(params.settings, params.parent).await?,
            }),
            ClientRequest::ForkSession(params) => ServerResult::ForkSession(SessionResult {
                session_id: self.fork(params.session_id, params.through).await?,
            }),
            ClientRequest::ListEvents(params) => ServerResult::ListEvents(ListEventsResult {
                events: self
                    .events_before(params.session_id, params.before, params.limit as usize)
                    .await?,
            }),
            ClientRequest::CloseSession(params) => {
                ServerResult::CloseSession(done(self.close(params.session_id).await?))
            }
            ClientRequest::ListSessions(params) => ServerResult::ListSessions(self.list(params).await?),
            ClientRequest::GetSession(params) => ServerResult::GetSession(self.get(params.session_id).await?),
            ClientRequest::RemoveSession(params) => {
                ServerResult::RemoveSession(done(self.remove(params.session_id).await?))
            }
            ClientRequest::RenameSession(params) => {
                ServerResult::RenameSession(done(self.rename(params.session_id, params.title).await?))
            }
            ClientRequest::Input(params) => {
                let input = Input::new(InputSource::User, InputKind::Message, params.content);
                let input = match params.model_content {
                    Some(model_content) => input.and_then(|input| input.with_model_content(model_content)),
                    None => input,
                }
                .map_err(|error| AppError::Invalid(chain_text(&error)))?;
                ServerResult::Input(InputResult {
                    input_id: self.input(params.session_id, input).await?,
                })
            }
            ClientRequest::RemoveInput(params) => ServerResult::RemoveInput(RemoveInputResult {
                removed: self.live(params.session_id)?.remove_input(params.input_id).await?,
            }),
            ClientRequest::WaitForIdle(params) => ServerResult::WaitForIdle(done(self.idle(params.session_id).await?)),
            ClientRequest::SetSettings(params) => {
                ServerResult::SetSettings(done(self.set_settings(params.session_id, params.settings).await?))
            }
            ClientRequest::InteractionRespond(params) => ServerResult::InteractionRespond(done(
                self.live(params.session_id)?
                    .answer(params.interaction_id, params.response)?,
            )),
            // The `job` update with the end comes before the answer.
            ClientRequest::StopJob(params) => {
                self.live(params.session_id)?;
                let jobs = shared.processes.jobs();
                if !jobs.stop(params.session_id, &params.job_id.0).await {
                    return Err(AppError::NoJob(params.job_id));
                }
                ServerResult::StopJob(EmptyResult {})
            }
            ClientRequest::PutBlob(params) => {
                ServerResult::PutBlob(self.put_blob(params.session_id, params.data).await?)
            }
            ClientRequest::GetBlob(params) => ServerResult::GetBlob(GetBlobResult {
                data: self.read_blob(params.session_id, params.blob).await?,
            }),
            ClientRequest::ListCatalog(params) => ServerResult::ListCatalog(shared.catalog(params.all).await?),
            ClientRequest::Login(params) => {
                let (result, end) = shared.login(params.provider).await?;
                if let Caller::Plugin(plugin) = caller {
                    plugin.login_ends.borrow_mut().insert(result.login_id, end);
                }
                ServerResult::Login(result)
            }
            ClientRequest::CancelLogin(params) => {
                ServerResult::CancelLogin(done(shared.cancel_login(params.login_id)?))
            }
            ClientRequest::Logout(params) => ServerResult::Logout(done(shared.logout(&params.provider).await?)),
            ClientRequest::SetApiKey(params) => {
                ServerResult::SetApiKey(done(shared.set_api_key(&params.provider, params.api_key).await?))
            }
            ClientRequest::McpLogin(params) => {
                let live = self.live(params.session_id)?;
                let login = shared.mcp_login(params.session_id, &params.server, live.servers());
                // The discovery of the OAuth metadata makes this future large.
                let (result, end) = Box::pin(login).await?;
                if let Caller::Plugin(plugin) = caller {
                    plugin.login_ends.borrow_mut().insert(result.login_id, end);
                }
                ServerResult::McpLogin(result)
            }
            ClientRequest::McpCompleteLogin(params) => {
                ServerResult::McpCompleteLogin(done(shared.complete_mcp_login(params.login_id, &params.redirect_url)?))
            }
            ClientRequest::McpLogout(params) => {
                let live = self.live(params.session_id)?;
                // A login that goes on would store its tokens after the logout.
                shared.cancel_mcp_logins(params.session_id, Some(&params.server));
                ServerResult::McpLogout(done(live.servers().logout(&params.server).await?))
            }
            ClientRequest::ListPlugins(EmptyParams {}) => ServerResult::ListPlugins(shared.list_plugins()?),
            ClientRequest::SyncPlugins(EmptyParams {}) => {
                ServerResult::SyncPlugins(manager::sync(paths, false, &|_| {}).await?)
            }
            ClientRequest::CheckPlugins(params) => {
                ServerResult::CheckPlugins(manager::check(paths, &params.target, &|_| {}).await?)
            }
            ClientRequest::ApplyPlugins(params) => {
                ServerResult::ApplyPlugins(done(manager::apply(paths, &params.plugins).await?))
            }
            ClientRequest::FindPlugins(params) => ServerResult::FindPlugins(FindPluginsResult {
                plugins: manager::find(paths, &params.git).await?,
            }),
            ClientRequest::AddPlugins(params) => ServerResult::AddPlugins(AddPluginsResult {
                plugins: manager::add(paths, &params.git, &params.names, params.reference.as_deref(), &|_| {}).await?,
            }),
            ClientRequest::RemovePlugin(params) => {
                ServerResult::RemovePlugin(done(manager::remove(paths, &params.name).await?))
            }
        })
    }

    /// Do what `notification` asks. A session that is not open has nothing to stop or to move.
    pub(crate) fn notified(&self, notification: &ClientNotification) {
        match notification {
            ClientNotification::Cancel(params) => self.cancel(params.session_id),
            // Each job that a call waits for moves out of its call.
            ClientNotification::Background(params) => {
                self.shared.processes.jobs().move_to_background(params.session_id);
            }
            // The connection of the client knows its requests.
            ClientNotification::CancelRequest(_) => {}
        }
    }
}
