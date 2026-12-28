//! The session functions of the native module: the requests of `ctx.get("sessions")`, `ctx.get("catalog")`, and the
//! credentials and the plugin manager of `yuke:internal/sessions`. The queue delivers host view events and host facts
//! and resolves the asynchronous request promises. Synchronous natives read the current host state directly. Facts that
//! start in JavaScript go to listeners at once.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::rc::Rc;

use rquickjs::{Ctx, Function, Object, Promise, TypedArray};
use serde::de::DeserializeOwned;
use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};
use yuke_ai::Block;
use yuke_engine::chain_text;
use yuke_protocol::{
    ApplyPluginsParams, CheckPluginsParams, EventNumber, Input, InputId, InputKind, InputSource, InteractionId,
    InteractionResponse, ListSessionsParams, LoginId, RequestExtensionParams, SessionId, SessionSettings, SessionTitle,
    SetApiKeyParams,
};

use super::delivery::{Delivery, Queue};
use super::{Operation, cancelled};
use crate::error::{ErrorClass, throw};
use crate::native::fs::Bytes;
use crate::sessions::{FactSink, Sessions, SessionsError, ViewEvent};

use crate::tools::Json;

/// The JSON of an event for JavaScript: `{ kind: "snapshot", snapshot }`, `{ kind: "update", update }`, or `"closed"`.
impl Serialize for ViewEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let event = match self {
            Self::Snapshot(snapshot) => {
                let mut event = serializer.serialize_struct("ViewEvent", 2)?;
                event.serialize_field("kind", "snapshot")?;
                event.serialize_field("snapshot", snapshot)?;
                event
            }
            Self::Update(update) => {
                let mut event = serializer.serialize_struct("ViewEvent", 2)?;
                event.serialize_field("kind", "update")?;
                event.serialize_field("update", update)?;
                event
            }
            Self::Closed => return serializer.serialize_unit_variant("ViewEvent", 2, "closed"),
        };
        event.end()
    }
}

/// Add the session functions to `object`, the export object of the native module. Each request runs as a local task,
/// so a request that JavaScript stops awaiting still ends.
pub(super) fn add<'js>(ctx: &Ctx<'js>, object: &Object<'js>, sessions: &Rc<dyn Sessions>) -> rquickjs::Result<()> {
    // The hold and the view of each open handle, by its key. The drop of an entry ends both.
    let held: Rc<RefCell<HashMap<u32, Box<dyn Any>>>> = Rc::default();

    add_facts(ctx, object, sessions)?;

    let (open_sessions, open_held) = (Rc::clone(sessions), Rc::clone(&held));
    object.set(
        "sessionsOpen",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, arguments: Json<(u32, SessionId, usize)>| -> rquickjs::Result<Promise<'js>> {
                let (key, id, tail) = arguments.0;
                let (sessions, held) = (Rc::clone(&open_sessions), Rc::clone(&open_held));
                let queue = Queue::of(&ctx);
                let sender = queue.sender.clone();
                let sink = Rc::new(move |event| {
                    // The engine stopped, so it takes no more events.
                    _ = sender.send(Delivery::View(key, Box::new(event)));
                });
                let (promise, _abort) = queue.request(
                    &ctx,
                    async move { sessions.open(id, tail, sink).await },
                    move |ctx, result| {
                        let guard = joined(ctx, result)?;
                        held.borrow_mut().insert(key, guard);
                        Ok(())
                    },
                )?;
                Ok(promise)
            },
        )?,
    )?;
    object.set(
        "sessionsRelease",
        Function::new(ctx.clone(), move |key: u32| {
            // The drop ends the hold and the view.
            drop(held.borrow_mut().remove(&key));
        })?,
    )?;

    add_requests(object, sessions)?;
    add_calls(ctx, object, sessions)
}

/// Add `factsWatch(key, event)` and `factsRelease(key)` for the facts of `ctx.addListener`. Each key is one watch that
/// sends the facts of `event` only. The key of each fact names the watch that sent it.
fn add_facts<'js>(ctx: &Ctx<'js>, object: &Object<'js>, sessions: &Rc<dyn Sessions>) -> rquickjs::Result<()> {
    let watches: Rc<RefCell<HashMap<u32, Box<dyn Any>>>> = Rc::default();
    let (sessions, started) = (Rc::clone(sessions), Rc::clone(&watches));
    object.set(
        "factsWatch",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, key: u32, event: String| {
            let sender = Queue::of(&ctx).sender;
            let sink: FactSink = Rc::new(move |fact| {
                if fact.event() == event {
                    // The engine stopped, so it takes no more facts.
                    _ = sender.send(Delivery::Fact(key, fact));
                }
            });
            let watch = sessions.watch_facts(sink);
            started.borrow_mut().insert(key, watch);
        })?,
    )?;
    object.set(
        "factsRelease",
        Function::new(ctx.clone(), move |key: u32| drop(watches.borrow_mut().remove(&key)))?,
    )
}

/// Add the asynchronous requests, which run as local tasks.
fn add_requests(object: &Object<'_>, sessions: &Rc<dyn Sessions>) -> rquickjs::Result<()> {
    add_put_blob(object, sessions)?;
    add_get_blob(object, sessions)?;
    let request = Requests {
        sessions: Rc::clone(sessions),
    };
    request.add(
        object,
        "sessionsCreate",
        |sessions, (settings, parent): (SessionSettings, Option<SessionId>)| async move {
            sessions.create(settings, parent).await
        },
    )?;
    request.add(
        object,
        "sessionsFork",
        |sessions, (id, through): (SessionId, Option<EventNumber>)| async move { sessions.fork(id, through).await },
    )?;
    request.add(
        object,
        "sessionsList",
        |sessions, params: ListSessionsParams| async move { sessions.list(params).await },
    )?;
    request.add(object, "sessionsGet", |sessions, id: SessionId| async move {
        sessions.get(id).await
    })?;
    request.add(object, "sessionsRemove", |sessions, id: SessionId| async move {
        sessions.remove(id).await
    })?;
    request.add(
        object,
        "sessionsEvents",
        |sessions, (id, before, limit): (SessionId, Option<EventNumber>, usize)| async move {
            sessions.events_before(id, before, limit).await
        },
    )?;
    request.add(
        object,
        "sessionInput",
        |sessions, (id, content, model_content): (SessionId, Vec<Block>, Option<Vec<Block>>)| async move {
            let input = Input::new(InputSource::User, InputKind::Message, content)?;
            let input = match model_content {
                Some(model_content) => input.with_model_content(model_content)?,
                None => input,
            };
            sessions.input(id, input).await
        },
    )?;
    request.add(
        object,
        "sessionNotify",
        |sessions, (id, plugin, display, text): (SessionId, String, String, String)| async move {
            sessions
                .input(id, Input::notification(&plugin, Some(&display), &text))
                .await
        },
    )?;
    request.add(object, "sessionIdle", |sessions, id: SessionId| async move {
        sessions.idle(id).await
    })?;
    request.add(
        object,
        "sessionSetSettings",
        |sessions, (id, settings): (SessionId, SessionSettings)| async move { sessions.set_settings(id, settings).await },
    )?;
    request.add(
        object,
        "sessionsRename",
        |sessions, (id, title): (SessionId, SessionTitle)| async move { sessions.rename(id, title).await },
    )?;
    request.add(
        object,
        "sessionRemoveInput",
        |sessions, (id, input_id): (SessionId, InputId)| async move { sessions.remove_input(id, input_id).await },
    )?;
    request.add(
        object,
        "sessionStopJob",
        |sessions, (id, job_id): (SessionId, String)| async move { sessions.stop_job(id, &job_id).await },
    )?;
    request.add(object, "sessionClose", |sessions, id: SessionId| async move {
        sessions.close(id).await
    })?;
    request.add(object, "catalogList", |sessions, all: bool| async move {
        sessions.catalog(all).await
    })?;
    request.add_operation(
        object,
        "extensionRequest",
        |sessions, params: RequestExtensionParams| async move { sessions.request_extension(params).await },
    )?;
    add_credential_requests(&request, object)?;
    add_plugin_requests(&request, object)
}

/// Add the requests of the credentials and of the MCP logins of `yuke:internal/sessions`.
fn add_credential_requests(request: &Requests, object: &Object<'_>) -> rquickjs::Result<()> {
    request.add(object, "authLogin", |sessions, provider: String| async move {
        sessions.login(provider).await
    })?;
    request.add(object, "authWaitForLogin", |sessions, id: LoginId| async move {
        sessions.wait_for_login(id).await
    })?;
    request.add(
        object,
        "authSetApiKey",
        |sessions, params: SetApiKeyParams| async move { sessions.set_api_key(params).await },
    )?;
    request.add(object, "authLogout", |sessions, provider: String| async move {
        sessions.logout(provider).await
    })?;
    request.add(
        object,
        "mcpLogin",
        |sessions, (id, server): (SessionId, String)| async move { sessions.mcp_login(id, server).await },
    )?;
    request.add(
        object,
        "mcpLogout",
        |sessions, (id, server): (SessionId, String)| async move { sessions.mcp_logout(id, server).await },
    )?;
    Ok(())
}

/// Add the requests of the plugin manager of `yuke:internal/sessions`. A sync, a check, and an add fetch, so each one
/// answers an operation.
fn add_plugin_requests(request: &Requests, object: &Object<'_>) -> rquickjs::Result<()> {
    request.add(object, "pluginsList", |sessions, (): ()| async move {
        sessions.list_plugins().await
    })?;
    request.add_operation(object, "pluginsSync", |sessions, (): ()| async move {
        sessions.sync_plugins().await
    })?;
    request.add_operation(
        object,
        "pluginsCheck",
        |sessions, params: CheckPluginsParams| async move { sessions.check_plugins(params).await },
    )?;
    request.add(
        object,
        "pluginsApply",
        |sessions, params: ApplyPluginsParams| async move { sessions.apply_plugins(params).await },
    )?;
    request.add_operation(
        object,
        "pluginsFind",
        |sessions, params: yuke_protocol::FindPluginsParams| async move { sessions.find_plugins(params).await },
    )?;
    request.add_operation(
        object,
        "pluginsAdd",
        |sessions, params: yuke_protocol::AddPluginsParams| async move { sessions.add_plugins(params).await },
    )?;
    request.add(
        object,
        "pluginsRemove",
        |sessions, params: yuke_protocol::RemovePluginParams| async move { sessions.remove_plugin(params).await },
    )?;

    Ok(())
}

/// Add the requests that answer at once.
fn add_calls<'js>(ctx: &Ctx<'js>, object: &Object<'js>, sessions: &Rc<dyn Sessions>) -> rquickjs::Result<()> {
    let calls = Rc::clone(sessions);
    object.set(
        "sessionCancel",
        Function::new(ctx.clone(), move |id: Json<SessionId>| calls.cancel(id.0))?,
    )?;
    let calls = Rc::clone(sessions);
    object.set(
        "authCancelLogin",
        Function::new(ctx.clone(), move |id: Json<LoginId>| calls.cancel_login(id.0))?,
    )?;
    let calls = Rc::clone(sessions);
    object.set(
        "mcpCancelLogin",
        Function::new(ctx.clone(), move |id: Json<LoginId>| calls.cancel_mcp_login(id.0))?,
    )?;
    let calls = Rc::clone(sessions);
    object.set(
        "mcpCompleteLogin",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, arguments: Json<(LoginId, String)>| -> rquickjs::Result<()> {
                let (id, redirect_url) = arguments.0;
                calls
                    .complete_mcp_login(id, &redirect_url)
                    .map_err(|error| failure(&ctx, &error))
            },
        )?,
    )?;
    let calls = Rc::clone(sessions);
    object.set(
        "sessionBackground",
        Function::new(ctx.clone(), move |id: Json<SessionId>| calls.background(id.0))?,
    )?;
    let calls = Rc::clone(sessions);
    object.set(
        "sessionHasMovable",
        Function::new(ctx.clone(), move |id: Json<SessionId>| calls.has_movable(id.0))?,
    )?;
    let calls = Rc::clone(sessions);
    object.set(
        "sessionRespond",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  arguments: Json<(SessionId, InteractionId, InteractionResponse)>|
                  -> rquickjs::Result<()> {
                let (id, interaction_id, response) = arguments.0;
                calls
                    .respond(id, interaction_id, response)
                    .map_err(|error| failure(&ctx, &error))
            },
        )?,
    )?;
    let calls = Rc::clone(sessions);
    object.set(
        "sessionJobs",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: Json<SessionId>| {
            calls.jobs(id.0).map(Json).map_err(|error| failure(&ctx, &error))
        })?,
    )?;
    let calls = Rc::clone(sessions);
    object.set(
        "sessionMcpServers",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: Json<SessionId>| {
            calls.mcp_servers(id.0).map(Json).map_err(|error| failure(&ctx, &error))
        })?,
    )?;
    Ok(())
}

/// Add `sessionPutBlob(id, bytes)`. The bytes come as a `Uint8Array`, not as JSON, so the call copies them before the
/// task runs.
fn add_put_blob<'js>(object: &Object<'js>, sessions: &Rc<dyn Sessions>) -> rquickjs::Result<()> {
    let sessions = Rc::clone(sessions);
    object.set(
        "sessionPutBlob",
        Function::new(
            object.ctx().clone(),
            move |ctx: Ctx<'js>, id: Json<SessionId>, bytes: TypedArray<'js, u8>| -> rquickjs::Result<Promise<'js>> {
                let bytes = crate::bytes::copy(&bytes)?;
                let sessions = Rc::clone(&sessions);
                let (promise, _abort) = Queue::of(&ctx).request(
                    &ctx,
                    async move { sessions.put_blob(id.0, bytes).await },
                    |ctx, result| joined(ctx, result).map(Json),
                )?;
                Ok(promise)
            },
        )?,
    )
}

fn add_get_blob<'js>(object: &Object<'js>, sessions: &Rc<dyn Sessions>) -> rquickjs::Result<()> {
    let sessions = Rc::clone(sessions);
    object.set(
        "sessionGetBlob",
        Function::new(
            object.ctx().clone(),
            move |ctx: Ctx<'js>, id: Json<SessionId>, blob: Json<yuke_ai::Blob>| -> rquickjs::Result<Promise<'js>> {
                let sessions = Rc::clone(&sessions);
                let (promise, _abort) = Queue::of(&ctx).request(
                    &ctx,
                    async move { sessions.get_blob(id.0, blob.0).await },
                    |ctx, result| joined(ctx, result).map(Bytes),
                )?;
                Ok(promise)
            },
        )?,
    )
}

/// The answer of a request task for JavaScript: its value, or a throw with the text of its failure.
fn joined<T>(ctx: &Ctx<'_>, joined: Result<Result<T, SessionsError>, tokio::task::JoinError>) -> rquickjs::Result<T> {
    match joined {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(failure(ctx, &error)),
        Err(error) => Err(throw(ctx, ErrorClass::Error, &error.to_string())),
    }
}

/// The throw of a failed request.
fn failure(ctx: &Ctx<'_>, error: &SessionsError) -> rquickjs::Error {
    throw(ctx, ErrorClass::Error, &chain_text(&**error))
}

/// Adds the asynchronous requests: each one takes its arguments as one JSON value, runs as a local task, and answers a
/// promise of its JSON.
struct Requests {
    sessions: Rc<dyn Sessions>,
}

impl Requests {
    fn add<'js, A, T, F>(
        &self,
        object: &Object<'js>,
        name: &str,
        run: impl Fn(Rc<dyn Sessions>, A) -> F + 'js,
    ) -> rquickjs::Result<()>
    where
        A: DeserializeOwned + 'js,
        T: Serialize + 'static,
        F: Future<Output = Result<T, SessionsError>> + 'static,
    {
        let sessions = Rc::clone(&self.sessions);
        object.set(
            name,
            Function::new(
                object.ctx().clone(),
                move |ctx: Ctx<'js>, arguments: Json<A>| -> rquickjs::Result<Promise<'js>> {
                    let (promise, _abort) =
                        Queue::of(&ctx).request(&ctx, run(Rc::clone(&sessions), arguments.0), |ctx, result| {
                            joined(ctx, result).map(Json)
                        })?;
                    Ok(promise)
                },
            )?,
        )
    }

    /// Add a request as [`Requests::add`] does, which answers an operation. Its `cancel` drops the task, so a child
    /// process of the task stops, and the promise rejects with `{ cancelled: true }`.
    fn add_operation<'js, A, T, F>(
        &self,
        object: &Object<'js>,
        name: &str,
        run: impl Fn(Rc<dyn Sessions>, A) -> F + 'js,
    ) -> rquickjs::Result<()>
    where
        A: DeserializeOwned + 'js,
        T: Serialize + 'static,
        F: Future<Output = Result<T, SessionsError>> + 'static,
    {
        let sessions = Rc::clone(&self.sessions);
        object.set(
            name,
            Function::new(
                object.ctx().clone(),
                move |ctx: Ctx<'js>, arguments: Json<A>| -> rquickjs::Result<Operation<'js>> {
                    let (promise, abort) =
                        Queue::of(&ctx).request(&ctx, run(Rc::clone(&sessions), arguments.0), |ctx, result| {
                            match result {
                                Err(error) if error.is_cancelled() => Err(cancelled(ctx)),
                                result => joined(ctx, result).map(Json),
                            }
                        })?;
                    let cancel = Function::new(ctx, move || abort.abort())?;
                    Ok(Operation { promise, cancel })
                },
            )?,
        )
    }
}
