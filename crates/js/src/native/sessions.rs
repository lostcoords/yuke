//! The session functions of the native module: the requests of the protocol, the views, and the facts. The queue delivers
//! the events of the host and resolves the promises. Facts that start in JavaScript go to listeners at once.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rquickjs::{Ctx, Function, IntoJs, Object, TypedArray};
use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};
use yuke_engine::chain_text;
use yuke_protocol::{
    ClientNotification, ClientRequest, GetBlobParams, Input, LoginId, PutBlobParams, ResponseError, ServerResult,
    SessionId,
};

use super::Operation;
use super::delivery::{Delivery, Queue};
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

/// Add `delivered()`, and the session functions of each part of the plugins to `object`, the export object of the native
/// module: `serverSessions` with `server`, and `clientSessions` with `client`. A part that the engine does not run has
/// `undefined`.
pub(super) fn add<'js>(
    ctx: &Ctx<'js>,
    object: &Object<'js>,
    server: Option<&Rc<dyn Sessions>>,
    client: Option<&Rc<dyn Sessions>>,
) -> rquickjs::Result<()> {
    object.set(
        "delivered",
        Function::new(ctx.clone(), |ctx: Ctx<'js>| {
            Ok::<_, rquickjs::Error>(start(&ctx, async { Ok(()) })?.promise)
        })?,
    )?;
    object.set(
        "serverSessions",
        server.map(|sessions| functions(ctx, sessions)).transpose()?,
    )?;
    object.set(
        "clientSessions",
        client.map(|sessions| functions(ctx, sessions)).transpose()?,
    )
}

/// Run `request` as a local task, so a request that JavaScript stops awaiting still ends. The `cancel` of the operation
/// drops the task.
fn start<'js, T: IntoJs<'js> + 'static>(
    ctx: &Ctx<'js>,
    request: impl Future<Output = Result<T, SessionsError>> + 'static,
) -> rquickjs::Result<Operation<'js>> {
    Queue::of(ctx).request(ctx, request, |ctx, result| result.map_err(|error| failure(ctx, &error)))
}

/// The session functions for `sessions`.
fn functions<'js>(ctx: &Ctx<'js>, sessions: &Rc<dyn Sessions>) -> rquickjs::Result<Object<'js>> {
    let object = Object::new(ctx.clone())?;
    add_facts(ctx, &object, sessions)?;
    add_views(ctx, &object, sessions)?;

    let calls = Rc::clone(sessions);
    object.set(
        "request",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, call: Json<ClientRequest>| {
            let sessions = Rc::clone(&calls);
            start(&ctx, async move { sessions.request(call.0).await.map(Json) })
        })?,
    )?;
    let calls = Rc::clone(sessions);
    object.set(
        "notify",
        Function::new(ctx.clone(), move |notification: Json<ClientNotification>| {
            calls.notify(notification.0);
        })?,
    )?;
    let calls = Rc::clone(sessions);
    object.set(
        "notifyModel",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: Json<SessionId>, plugin: String, display: String, text: String| {
                let sessions = Rc::clone(&calls);
                let input = Input::notification(&plugin, Some(&display), &text);
                start(&ctx, async move { sessions.notify_model(id.0, input).await.map(Json) })
            },
        )?,
    )?;
    let calls = Rc::clone(sessions);
    object.set(
        "waitForLogin",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: Json<LoginId>| {
            let sessions = Rc::clone(&calls);
            start(&ctx, async move { sessions.wait_for_login(id.0).await.map(Json) })
        })?,
    )?;
    // The bytes of a blob cross as a `Uint8Array`, not as the base64 of the JSON.
    let calls = Rc::clone(sessions);
    object.set(
        "putBlob",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: Json<SessionId>, bytes: TypedArray<'js, u8>| {
                let params = PutBlobParams {
                    session_id: id.0,
                    data: crate::bytes::copy(&bytes)?,
                };
                let sessions = Rc::clone(&calls);
                start(&ctx, async move {
                    sessions.request(ClientRequest::PutBlob(params)).await.map(Json)
                })
            },
        )?,
    )?;
    let calls = Rc::clone(sessions);
    object.set(
        "getBlob",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, params: Json<GetBlobParams>| {
            let sessions = Rc::clone(&calls);
            start(&ctx, async move {
                match sessions.request(ClientRequest::GetBlob(params.0)).await? {
                    ServerResult::GetBlob(blob) => Ok(Bytes(blob.data)),
                    _ => Err("the answer has no bytes".into()),
                }
            })
        })?,
    )?;
    Ok(object)
}

/// Add `sessionsOpen(key, id, tail)` and `sessionsRelease(key)` for the hold and the view of each handle.
fn add_views<'js>(ctx: &Ctx<'js>, object: &Object<'js>, sessions: &Rc<dyn Sessions>) -> rquickjs::Result<()> {
    // The drop of an entry ends the hold and the view.
    let held: Rc<RefCell<HashMap<u32, Box<dyn Any>>>> = Rc::default();
    let (sessions, opened) = (Rc::clone(sessions), Rc::clone(&held));
    object.set(
        "sessionsOpen",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, key: u32, id: Json<SessionId>, tail: usize| {
                let (sessions, held) = (Rc::clone(&sessions), Rc::clone(&opened));
                let sender = Queue::of(&ctx).sender;
                let sink = Rc::new(move |event| {
                    // The engine stopped, so it takes no more events.
                    _ = sender.send(Delivery::View(key, Box::new(event)));
                });
                start(&ctx, async move {
                    let guard = sessions.open(id.0, tail, sink).await?;
                    held.borrow_mut().insert(key, guard);
                    Ok(())
                })
            },
        )?,
    )?;
    object.set(
        "sessionsRelease",
        Function::new(ctx.clone(), move |key: u32| drop(held.borrow_mut().remove(&key)))?,
    )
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

/// The throw of a failed request. The error has the `code` of a refusal of the server.
fn failure(ctx: &Ctx<'_>, error: &SessionsError) -> rquickjs::Error {
    let thrown = throw(ctx, ErrorClass::Error, &chain_text(&**error));
    let Some(refusal) = error.downcast_ref::<ResponseError>() else {
        return thrown;
    };
    let value = ctx.catch();
    if let Some(object) = value.as_object()
        && let Err(error) = object.set("code", refusal.code)
    {
        return error;
    }
    ctx.throw(value)
}
