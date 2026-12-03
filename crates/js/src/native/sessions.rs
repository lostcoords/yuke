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
    InteractionResponse, ListSessionsParams, LoginId, SessionId, SessionSettings, SessionTitle, SetApiKeyParams,
};

use super::delivery::{Delivery, Queue};
use crate::sessions::{FactSink, Sessions, SessionsError, ViewEvent};
use kvik::error::{ErrorClass, throw};
use kvik::native::fs::Bytes;
use kvik::native::{Operation, cancelled};

use kvik::json::Json;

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
pub(crate) fn add<'js>(ctx: &Ctx<'js>, object: &Object<'js>) -> rquickjs::Result<()> {
    // The hold and the view of each open handle, by its key. The drop of an entry ends both.
    let held: Rc<RefCell<HashMap<u32, Box<dyn Any>>>> = Rc::default();

    add_facts(ctx, object)?;

    let open_held = Rc::clone(&held);
    object.set(
        "sessionsOpen",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, arguments: Json<(u32, SessionId, usize)>| -> rquickjs::Result<Promise<'js>> {
                let (key, id, tail) = arguments.0;
                let (sessions, held) = (sessions_of(&ctx)?, Rc::clone(&open_held));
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

    add_requests(object)?;
    add_calls(ctx, object)
}

/// Add `factsWatch(key, event)` and `factsRelease(key)` for the facts of `ctx.addListener`. Each key is one watch that
/// sends the facts of `event` only. The key of each fact names the watch that sent it.
fn add_facts<'js>(ctx: &Ctx<'js>, object: &Object<'js>) -> rquickjs::Result<()> {
    let watches: Rc<RefCell<HashMap<u32, Box<dyn Any>>>> = Rc::default();
    let started = Rc::clone(&watches);
    object.set(
        "factsWatch",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, key: u32, event: String| -> rquickjs::Result<()> {
                let sessions = sessions_of(&ctx)?;
                let sender = Queue::of(&ctx).sender;
                let sink: FactSink = Rc::new(move |fact| {
                    if fact.event() == event {
                        // The engine stopped, so it takes no more facts.
                        _ = sender.send(Delivery::Fact(key, fact));
                    }
                });
                let watch = sessions.watch_facts(sink);
                started.borrow_mut().insert(key, watch);
                Ok(())
            },
        )?,
    )?;
    object.set(
        "factsRelease",
        Function::new(ctx.clone(), move |key: u32| drop(watches.borrow_mut().remove(&key)))?,
    )
}

/// Add the asynchronous requests, which run as local tasks.
fn add_requests(object: &Object<'_>) -> rquickjs::Result<()> {
    add_put_blob(object)?;
    add_get_blob(object)?;
    add_request(
        object,
        "sessionsCreate",
        |sessions, (settings, parent): (SessionSettings, Option<SessionId>)| async move {
            sessions.create(settings, parent).await
        },
    )?;
    add_request(
        object,
        "sessionsFork",
        |sessions, (id, through): (SessionId, Option<EventNumber>)| async move { sessions.fork(id, through).await },
    )?;
    add_request(
        object,
        "sessionsList",
        |sessions, params: ListSessionsParams| async move { sessions.list(params).await },
    )?;
    add_request(object, "sessionsGet", |sessions, id: SessionId| async move {
        sessions.get(id).await
    })?;
    add_request(object, "sessionsRemove", |sessions, id: SessionId| async move {
        sessions.remove(id).await
    })?;
    add_request(
        object,
        "sessionsEvents",
        |sessions, (id, before, limit): (SessionId, Option<EventNumber>, usize)| async move {
            sessions.events_before(id, before, limit).await
        },
    )?;
    add_request(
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
    add_request(
        object,
        "sessionNotify",
        |sessions, (id, plugin, display, text): (SessionId, String, String, String)| async move {
            sessions
                .input(id, Input::notification(&plugin, Some(&display), &text))
                .await
        },
    )?;
    add_request(object, "sessionIdle", |sessions, id: SessionId| async move {
        sessions.idle(id).await
    })?;
    add_request(
        object,
        "sessionSetSettings",
        |sessions, (id, settings): (SessionId, SessionSettings)| async move { sessions.set_settings(id, settings).await },
    )?;
    add_request(
        object,
        "sessionsRename",
        |sessions, (id, title): (SessionId, SessionTitle)| async move { sessions.rename(id, title).await },
    )?;
    add_request(
        object,
        "sessionRemoveInput",
        |sessions, (id, input_id): (SessionId, InputId)| async move { sessions.remove_input(id, input_id).await },
    )?;
    add_request(
        object,
        "sessionStopJob",
        |sessions, (id, job_id): (SessionId, String)| async move { sessions.stop_job(id, &job_id).await },
    )?;
    add_request(object, "sessionClose", |sessions, id: SessionId| async move {
        sessions.close(id).await
    })?;
    add_request(object, "catalogList", |sessions, all: bool| async move {
        sessions.catalog(all).await
    })?;
    add_credential_requests(object)?;
    add_plugin_requests(object)
}

/// Add the requests of the credentials and of the MCP logins of `yuke:internal/sessions`.
fn add_credential_requests(object: &Object<'_>) -> rquickjs::Result<()> {
    add_request(object, "authLogin", |sessions, provider: String| async move {
        sessions.login(provider).await
    })?;
    add_request(object, "authWaitForLogin", |sessions, id: LoginId| async move {
        sessions.wait_for_login(id).await
    })?;
    add_request(
        object,
        "authSetApiKey",
        |sessions, params: SetApiKeyParams| async move { sessions.set_api_key(params).await },
    )?;
    add_request(object, "authLogout", |sessions, provider: String| async move {
        sessions.logout(provider).await
    })?;
    add_request(
        object,
        "mcpLogin",
        |sessions, (id, server): (SessionId, String)| async move { sessions.mcp_login(id, server).await },
    )?;
    add_request(
        object,
        "mcpLogout",
        |sessions, (id, server): (SessionId, String)| async move { sessions.mcp_logout(id, server).await },
    )?;
    Ok(())
}

/// Add the requests of the plugin manager of `yuke:internal/sessions`. A sync, a check, and an add fetch, so each one
/// answers an operation.
fn add_plugin_requests(object: &Object<'_>) -> rquickjs::Result<()> {
    add_request(object, "pluginsList", |sessions, (): ()| async move {
        sessions.list_plugins().await
    })?;
    add_request_operation(object, "pluginsSync", |sessions, (): ()| async move {
        sessions.sync_plugins().await
    })?;
    add_request_operation(
        object,
        "pluginsCheck",
        |sessions, params: CheckPluginsParams| async move { sessions.check_plugins(params).await },
    )?;
    add_request(
        object,
        "pluginsApply",
        |sessions, params: ApplyPluginsParams| async move { sessions.apply_plugins(params).await },
    )?;
    add_request_operation(
        object,
        "pluginsFind",
        |sessions, params: yuke_protocol::FindPluginsParams| async move { sessions.find_plugins(params).await },
    )?;
    add_request_operation(
        object,
        "pluginsAdd",
        |sessions, params: yuke_protocol::AddPluginsParams| async move { sessions.add_plugins(params).await },
    )?;
    add_request(
        object,
        "pluginsRemove",
        |sessions, params: yuke_protocol::RemovePluginParams| async move { sessions.remove_plugin(params).await },
    )?;

    Ok(())
}

/// Add the requests that answer at once.
fn add_calls<'js>(ctx: &Ctx<'js>, object: &Object<'js>) -> rquickjs::Result<()> {
    object.set(
        "sessionCancel",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, id: Json<SessionId>| {
            sessions_of(&ctx).map(|sessions| sessions.cancel(id.0))
        })?,
    )?;
    object.set(
        "authCancelLogin",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, id: Json<LoginId>| {
            sessions_of(&ctx).map(|sessions| sessions.cancel_login(id.0))
        })?,
    )?;
    object.set(
        "mcpCancelLogin",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, id: Json<LoginId>| {
            sessions_of(&ctx).map(|sessions| sessions.cancel_mcp_login(id.0))
        })?,
    )?;
    object.set(
        "mcpCompleteLogin",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, arguments: Json<(LoginId, String)>| -> rquickjs::Result<()> {
                let (id, redirect_url) = arguments.0;
                sessions_of(&ctx)?
                    .complete_mcp_login(id, &redirect_url)
                    .map_err(|error| failure(&ctx, &error))
            },
        )?,
    )?;
    object.set(
        "sessionBackground",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, id: Json<SessionId>| {
            sessions_of(&ctx).map(|sessions| sessions.background(id.0))
        })?,
    )?;
    object.set(
        "sessionHasMovable",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, id: Json<SessionId>| {
            sessions_of(&ctx).map(|sessions| sessions.has_movable(id.0))
        })?,
    )?;
    object.set(
        "sessionRespond",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, arguments: Json<(SessionId, InteractionId, InteractionResponse)>| -> rquickjs::Result<()> {
                let (id, interaction_id, response) = arguments.0;
                sessions_of(&ctx)?
                    .respond(id, interaction_id, response)
                    .map_err(|error| failure(&ctx, &error))
            },
        )?,
    )?;
    object.set(
        "sessionJobs",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, id: Json<SessionId>| {
            sessions_of(&ctx)?
                .jobs(id.0)
                .map(Json)
                .map_err(|error| failure(&ctx, &error))
        })?,
    )?;
    object.set(
        "sessionMcpServers",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, id: Json<SessionId>| {
            sessions_of(&ctx)?
                .mcp_servers(id.0)
                .map(Json)
                .map_err(|error| failure(&ctx, &error))
        })?,
    )?;
    Ok(())
}

/// Add `sessionPutBlob(id, bytes)`. The bytes come as a `Uint8Array`, not as JSON, so the call copies them before the
/// task runs.
fn add_put_blob<'js>(object: &Object<'js>) -> rquickjs::Result<()> {
    object.set(
        "sessionPutBlob",
        Function::new(
            object.ctx().clone(),
            |ctx: Ctx<'js>, id: Json<SessionId>, bytes: TypedArray<'js, u8>| -> rquickjs::Result<Promise<'js>> {
                let bytes = kvik::bytes::copy(&bytes)?;
                let sessions = sessions_of(&ctx)?;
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

fn add_get_blob<'js>(object: &Object<'js>) -> rquickjs::Result<()> {
    object.set(
        "sessionGetBlob",
        Function::new(
            object.ctx().clone(),
            |ctx: Ctx<'js>, id: Json<SessionId>, blob: Json<yuke_ai::Blob>| -> rquickjs::Result<Promise<'js>> {
                let sessions = sessions_of(&ctx)?;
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

/// The sessions of the runtime of `ctx`.
fn sessions_of(ctx: &Ctx<'_>) -> rquickjs::Result<Rc<dyn Sessions>> {
    kvik::native::state(ctx)
}

/// Add the asynchronous request `name`: it takes its arguments as one JSON value, runs as a local task, and answers a
/// promise of its JSON.
fn add_request<'js, A, T, F>(
    object: &Object<'js>,
    name: &str,
    run: impl Fn(Rc<dyn Sessions>, A) -> F + 'js,
) -> rquickjs::Result<()>
where
    A: DeserializeOwned + 'js,
    T: Serialize + 'static,
    F: Future<Output = Result<T, SessionsError>> + 'static,
{
    object.set(
        name,
        Function::new(
            object.ctx().clone(),
            move |ctx: Ctx<'js>, arguments: Json<A>| -> rquickjs::Result<Promise<'js>> {
                let (promise, _abort) =
                    Queue::of(&ctx).request(&ctx, run(sessions_of(&ctx)?, arguments.0), |ctx, result| {
                        joined(ctx, result).map(Json)
                    })?;
                Ok(promise)
            },
        )?,
    )
}

/// Add a request as [`add_request`] does, which answers an operation. Its `cancel` drops the task, so a child process
/// of the task stops, and the promise rejects with `{ cancelled: true }`.
fn add_request_operation<'js, A, T, F>(
    object: &Object<'js>,
    name: &str,
    run: impl Fn(Rc<dyn Sessions>, A) -> F + 'js,
) -> rquickjs::Result<()>
where
    A: DeserializeOwned + 'js,
    T: Serialize + 'static,
    F: Future<Output = Result<T, SessionsError>> + 'static,
{
    object.set(
        name,
        Function::new(
            object.ctx().clone(),
            move |ctx: Ctx<'js>, arguments: Json<A>| -> rquickjs::Result<Operation<'js>> {
                let (promise, abort) = Queue::of(&ctx).request(
                    &ctx,
                    run(sessions_of(&ctx)?, arguments.0),
                    |ctx, result| match result {
                        Err(error) if error.is_cancelled() => Err(cancelled(ctx)),
                        result => joined(ctx, result).map(Json),
                    },
                )?;
                let cancel = Function::new(ctx, move || abort.abort())?;
                Ok(Operation { promise, cancel })
            },
        )?,
    )
}
