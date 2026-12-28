//! These types open, use, and close one session of the plugins.
//! Its tools reflect plugin definitions and name removals. Its hooks come from the `session` exports.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::error::Error as StdError;
use std::fmt::Display;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use rquickjs::{Ctx, FromJs, Function, IntoJs, Module, Object, Promise, Value};
use serde::Deserialize;
use tokio::sync::{oneshot, watch};
use yuke_agent::{InputDecision, InputHook, PromptSection};
use yuke_ai::{Block, Failure, FinishReason, ProviderKind, ToolCall, ToolResult};
use yuke_engine::{
    CancellationToken, DisplayBlock, Hooks, Replaced, RoundDecision, RoundError, RoundPlan, RoundStart, ToolDecision,
    ToolOutcome, answer_text, chain_text,
};
use yuke_protocol::{
    Input, InputKind, InputSource, InteractionRequest, InteractionResponse, ModelReference, PendingInput,
};

use crate::error::{Error, ErrorClass, caught, throw};
use crate::models::{Models, merge_settings};
use crate::native::ai::{Round, context_tokens, side_request, tokens};
use crate::native::delivery::Queue;
use crate::native::{Operation, cancelled, reject};
use crate::plugins::hooks;
use crate::runtime::{EngineAccess, Handle};
use crate::tools::{
    ExtensionAnswer, Json, JsonText, MediaFile, Registry, RequestFailure, ScriptTool, SessionHost, error_text,
    store_media,
};

/// An open session of the plugins. Call [`ScriptSession::close`] to await the cleanups. A drop asks the engine to close
/// the session and does not wait. That close runs only while the engine runs, so close each session before a shutdown.
pub struct ScriptSession {
    access: EngineAccess,
    /// True while the server parts of the plugins load.
    loading: watch::Receiver<bool>,
    pub(crate) host: Rc<dyn SessionHost>,
    /// The open number of the registry. A new open of the same session gets a new number, so a late close of this
    /// handle never reaches it.
    open: u64,
    models: Rc<dyn Models>,
}

impl std::fmt::Debug for ScriptSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptSession")
            .field("session", &self.host.session_id())
            .field("open", &self.open)
            .finish_non_exhaustive()
    }
}

/// The number of the next open of the plugins. Every runtime counts here, so an open after a reload has a greater number.
static NEXT_OWNER: AtomicU64 = AtomicU64::new(0);

impl Handle {
    /// Give the request `request` with `data` to the part of the plugin `extension` for the whole process, after the
    /// server parts loaded. When the caller cancels `token`, the call aborts the signal of the handler and returns at once.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] when the engine task has ended or ends during the call.
    pub async fn request_extension(
        &self,
        extension: &str,
        request: &str,
        data: serde_json::Value,
        token: CancellationToken,
    ) -> Result<ExtensionAnswer, Error> {
        request_extension(
            &self.access,
            self.loading.subscribe(),
            None,
            extension,
            request,
            data,
            token,
        )
        .await
    }

    /// Open the session of `host`: start `session(s)` of each loaded plugin. The open does not wait for them;
    /// [`ScriptSession::tools`] does. Keep `host` for the whole session: its jobs report to it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Folder`] when the folder of `host` is not UTF-8, and [`Error::Stopped`] when the engine task
    /// has ended.
    pub async fn open_session(&self, host: Rc<dyn SessionHost>) -> Result<ScriptSession, Error> {
        let folder = host.folder();
        let folder = folder.to_str().ok_or_else(|| Error::Folder(folder.clone()))?.to_owned();
        let session_id = host.session_id().to_string();
        let parent = host.parent().map(|parent| parent.to_string());
        let job_host = Rc::clone(&host);
        let ask_host = Rc::clone(&host);
        let request_host = Rc::clone(&host);
        let settings_host = Rc::clone(&host);
        let state_host = Rc::clone(&host);
        let owner = NEXT_OWNER.fetch_add(1, Ordering::Relaxed);
        let open = self
            .access
            .run(async move |ctx: Ctx<'_>, registry: Rc<Registry>| {
                let open_session: Function<'_> = caught(&ctx, hooks(&ctx).await?.get("openSession"))?;
                let open = registry.open();
                let request = OpenRequest {
                    open,
                    session_id,
                    parent,
                    folder,
                    start_job: caught(&ctx, start_job_function(&ctx, &registry, job_host))?,
                    ask: caught(&ctx, ask_function(&ctx, ask_host))?,
                    request: caught(&ctx, request_function(&ctx, request_host))?,
                    settings: caught(&ctx, Function::new(ctx.clone(), move || Json(settings_host.settings())))?,
                    set_client_state: caught(
                        &ctx,
                        Function::new(
                            ctx.clone(),
                            move |plugin: String, Json(state): Json<Option<serde_json::Value>>| {
                                state_host.set_client_state(owner, &plugin, state);
                            },
                        ),
                    )?,
                };
                if let Err(error) = caught(&ctx, open_session.call::<_, ()>((request,))) {
                    registry.close(open);
                    return Err(error);
                }
                Ok(open)
            })
            .await?;
        Ok(ScriptSession {
            access: self.access.clone(),
            loading: self.loading.subscribe(),
            host,
            open,
            models: Rc::clone(&self.models),
        })
    }
}

impl ScriptSession {
    /// Wait for the load of the server parts and for each plugin's session setup, then return the effective tool
    /// definitions and their handles.
    /// The last definition or name removal wins. Each handle retains its original registration.
    /// A closed session has no tools. A drop of the wait leaves the plugins active.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] when the engine task has ended.
    pub async fn tools(&self) -> Result<Vec<(yuke_ai::ToolDefinition, ScriptTool)>, Error> {
        // The sender drops only with the runtime.
        self.loading
            .clone()
            .wait_for(|loading| !loading)
            .await
            .map_err(|_| Error::Stopped)?;
        let open = self.open;
        let entries = self
            .access
            .run(async move |ctx: Ctx<'_>, registry: Rc<Registry>| {
                let wait: Function<'_> = caught(&ctx, hooks(&ctx).await?.get("waitForPlugins"))?;
                let promise: Promise<'_> = caught(&ctx, wait.call((open,)))?;
                caught(&ctx, promise.into_future::<()>().await)?;
                Ok(registry.entries(open))
            })
            .await?;
        Ok(entries
            .into_iter()
            .map(|entry| {
                let tool = ScriptTool {
                    access: self.access.clone(),
                    id: entry.id,
                    open,
                    concurrency: entry.concurrency,
                    hints: entry.hints,
                    host: Rc::clone(&self.host),
                };
                (entry.definition, tool)
            })
            .collect())
    }

    /// Run the `prompt.build` handlers of the plugins on `sections`, after `session(s)` of each plugin settles. Each
    /// handler gets the sections of the answer before it. When `token` is cancelled, the call aborts the signal of the
    /// build and returns `sections` at once. A closed session also returns `sections`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Script`] when a handler throws or gives an answer that is not valid. Returns
    /// [`Error::Stopped`] when the engine task has ended.
    pub async fn build_prompt(
        &self,
        sections: &[PromptSection],
        token: &CancellationToken,
    ) -> Result<Vec<PromptSection>, Error> {
        let request = PromptBuildRequest {
            open: self.open,
            sections: Json(sections.to_vec()),
        };
        let built: Option<Json<Vec<PromptSection>>> =
            run_hook(&self.access, "startPromptBuild", request, token.clone()).await?;
        Ok(built.map_or_else(|| sections.to_vec(), |Json(built)| built))
    }

    /// Give the request `request` with `data` to the part of the plugin `extension` for this session, after `session(s)`
    /// of each plugin settles. When the caller cancels `token`, the call aborts the signal of the handler and returns at
    /// once. A closed session knows no request.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] when the engine task has ended or ends during the call.
    pub async fn request_extension(
        &self,
        extension: &str,
        request: &str,
        data: serde_json::Value,
        token: CancellationToken,
    ) -> Result<ExtensionAnswer, Error> {
        let loading = self.loading.clone();
        request_extension(&self.access, loading, Some(self.open), extension, request, data, token).await
    }

    /// The engine hooks of one turn of the session. The plugins answer them. When `token` is cancelled, each hook
    /// aborts its signal.
    pub fn hooks(&self, token: CancellationToken) -> ScriptHooks {
        ScriptHooks {
            access: self.access.clone(),
            host: Rc::clone(&self.host),
            open: self.open,
            token,
            continues: Cell::new(0),
            retries: Cell::new(0),
            models: Rc::clone(&self.models),
        }
    }

    /// Close the session: its tools stop at once, each signal of its plugins aborts, and the close waits for each
    /// cleanup for at most 5 seconds. A second close waits for the first, and the drop after a close does nothing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] when the engine task has ended, which also ends the plugins.
    pub async fn close(&self) -> Result<(), Error> {
        let open = self.open;
        self.access
            .run_close(async move |ctx: Ctx<'_>, registry: Rc<Registry>| {
                let promise = start_close(&ctx, &registry, open)?;
                caught(&ctx, promise.into_future::<()>().await)
            })
            .await
    }
}

impl Drop for ScriptSession {
    fn drop(&mut self) {
        self.access.close_session(self.open);
    }
}

/// The engine hooks of one turn of a session. The `s.addHook` handlers of the plugins answer them. While the engine
/// task runs, each hook that they do not handle keeps its default.
pub struct ScriptHooks {
    access: EngineAccess,
    host: Rc<dyn SessionHost>,
    open: u64,
    token: CancellationToken,
    /// The `continue` answers of the `round.after` hooks in this turn.
    pub(crate) continues: Cell<u64>,
    /// The `round.retry` answers that sent the current round again.
    pub(crate) retries: Cell<u64>,
    models: Rc<dyn Models>,
}

impl std::fmt::Debug for ScriptHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptHooks")
            .field("open", &self.open)
            .finish_non_exhaustive()
    }
}

impl ScriptHooks {
    /// The natives of a round event for `round`: one copy of the round serves `context` and `sideRequest`.
    fn natives(&self, round: &RoundStart<'_>) -> RoundNatives {
        let round = Round {
            model: round.model.clone(),
            system: round.system.to_owned(),
            tools: round.tools.to_vec(),
            settings: round.settings.clone(),
            session_id: self.host.session_id(),
            context: round.context.to_vec(),
        };
        RoundNatives {
            round: Rc::new(round),
            models: Rc::clone(&self.models),
        }
    }
}

#[async_trait(?Send)]
impl Hooks for ScriptHooks {
    async fn before_round(&self, round: &RoundStart<'_>) -> Result<RoundPlan, Box<dyn StdError + Send + Sync>> {
        // Each round starts here, so its count of retries starts at zero.
        self.retries.set(0);
        let request = RoundBeforeRequest {
            open: self.open,
            context_window: round.model.context_window,
            input_tokens: round.input_tokens,
            context_tokens: context_tokens(round.context, round.input_tokens),
            blocks: round.context.len(),
            round: self.natives(round),
        };
        let answer: Option<PlannedRound> = run_hook(&self.access, "startRoundBefore", request, self.token.clone())
            .await
            .map_err(|error| failure_text("round.before", &error))?;
        // A cancel ends the turn, so the driver does not read this plan.
        let Some(planned) = answer else {
            return Ok(RoundPlan::default());
        };
        Ok(planned.plan(round, &*self.host, "round.before")?)
    }

    async fn retry_round(
        &self,
        round: &RoundStart<'_>,
        failure: &RoundError,
    ) -> Result<Option<RoundPlan>, Box<dyn StdError + Send + Sync>> {
        // A failure of yuke itself has no kind for a plugin, so it ends the turn as without a handler.
        let Some(kind) = failure_kind(failure) else {
            return Ok(None);
        };
        let request = RoundRetryRequest {
            open: self.open,
            failure: RoundFailure {
                kind,
                text: chain_text(failure),
            },
            retries: self.retries.get(),
            context_window: round.model.context_window,
            input_tokens: round.input_tokens,
            context_tokens: context_tokens(round.context, round.input_tokens),
            blocks: round.context.len(),
            round: self.natives(round),
        };
        let answer: Option<PlannedRound> = run_hook(&self.access, "startRoundRetry", request, self.token.clone())
            .await
            .map_err(|error| failure_text("round.retry", &error))?;
        // No answer ends the turn with the failure. A cancel ends the turn, so the driver does not read the plan.
        let Some(planned) = answer else {
            return Ok(None);
        };
        let plan = planned.plan(round, &*self.host, "round.retry")?;
        self.retries.set(self.retries.get() + 1);
        Ok(Some(plan))
    }

    async fn after_round(
        &self,
        context: &[Block],
        finish_reason: Option<FinishReason>,
    ) -> Result<RoundDecision, Box<dyn StdError + Send + Sync>> {
        let request = RoundAfterRequest {
            open: self.open,
            text: answer_text(context),
            finish_reason: finish_reason.map(FinishReason::as_str),
            continues: self.continues.get(),
        };
        let answer: Option<RoundAnswer> = run_hook(&self.access, "startRoundAfter", request, self.token.clone())
            .await
            .map_err(|error| failure_text("round.after", &error))?;
        Ok(match answer {
            Some(RoundAnswer::Stop) => RoundDecision::Stop,
            Some(RoundAnswer::Continue { plugin, text }) => {
                self.continues.set(self.continues.get() + 1);
                // The request is a notification of the plugin, so the user sees who sent it. The turn takes the
                // input of the session after this round, together with an input of the user.
                self.host
                    .accept_input(Input::notification(&plugin, Some(&text), &text))
                    .await;
                RoundDecision::Proceed
            }
            // A cancel ends the turn, so the driver does not read this answer.
            None => RoundDecision::Proceed,
        })
    }

    async fn before_tool(&self, call: &ToolCall) -> ToolDecision {
        let request = ToolBeforeRequest {
            open: self.open,
            call: HookCall::of(call),
        };
        let answer: Result<Option<String>, Error> =
            run_hook(&self.access, "startToolBefore", request, self.token.clone()).await;
        match answer {
            Ok(Some(reason)) => ToolDecision::Deny(reason),
            // A cancel stops the turn, so the driver does not start the call.
            Ok(None) => ToolDecision::Run,
            // A failed check never lets a call run.
            Err(error) => ToolDecision::Deny(failure_text("tool.before", &error)),
        }
    }

    async fn after_tool(&self, call: &ToolCall, outcome: &ToolOutcome) -> Option<ToolOutcome> {
        let result = &outcome.result;
        let request = ToolAfterRequest {
            open: self.open,
            call: HookCall::of(call),
            result: HookResult {
                display: Json(outcome.display.clone()),
                text: result.content.clone(),
                is_error: result.is_error,
                media: result
                    .media
                    .iter()
                    .map(|item| HookMedia {
                        mime_type: item.mime_type.clone(),
                        size: item.blob.len,
                    })
                    .collect(),
            },
        };
        let answer: Result<Option<ChangedResult>, Error> =
            run_hook(&self.access, "startToolAfter", request, self.token.clone()).await;
        let changed = match answer {
            Ok(Some(changed)) => self.changed(result, changed).await,
            Ok(None) => return None,
            Err(error) => Err(failure_text("tool.after", &error)),
        };
        // A failed hook never shows the original result or its display.
        Some(changed.unwrap_or_else(|text| {
            ToolResult {
                call_id: result.call_id.clone(),
                content: text,
                is_error: true,
                media: Vec::new(),
                loaded: result.loaded.clone(),
            }
            .into()
        }))
    }
}

/// One item of a list that hooks answer: an item that stays, or a new media item that the host stores.
enum Answered<T> {
    Kept(T),
    New(MediaFile),
}

impl ScriptHooks {
    /// The items of `answered` in order. The host stores each new media item, and `item` makes it an item. A failed read
    /// or store fails with a text that names `point`.
    async fn stored<T>(
        &self,
        point: &str,
        answered: Vec<Answered<T>>,
        item: impl Fn(yuke_ai::Media) -> T,
    ) -> Result<Vec<T>, String> {
        // Each entry is a kept item, or `None` for the next new item.
        let mut order = Vec::with_capacity(answered.len());
        let mut files = Vec::new();
        for answer in answered {
            match answer {
                Answered::Kept(kept) => order.push(Some(kept)),
                Answered::New(file) => {
                    files.push(file);
                    order.push(None);
                }
            }
        }
        let mut stored = store_media(&*self.host, files, &self.host.folder())
            .await
            .map_err(|error| format!("the {point} hooks failed: {}", chain_text(error.as_ref())))?
            .into_iter();
        Ok(order
            .into_iter()
            .filter_map(|kept| kept.or_else(|| stored.next().map(&item)))
            .collect())
    }

    /// `result` after the `tool.after` handlers. The text, `is_error`, and the display come from `changed`. Each media
    /// item is an item of `result`, or a new item that the host stores. The `loaded` tools of `result` stay.
    async fn changed(&self, result: &ToolResult, changed: ChangedResult) -> Result<ToolOutcome, String> {
        let mut answered = Vec::with_capacity(changed.media.len());
        for item in changed.media {
            answered.push(match item {
                ChangedMedia::Kept(index) => Answered::Kept(result.media[index].clone()),
                ChangedMedia::New(file) => Answered::New(file),
            });
        }
        Ok(ToolOutcome {
            result: ToolResult {
                call_id: result.call_id.clone(),
                content: changed.text,
                is_error: changed.is_error,
                media: self.stored("tool.after", answered, |media| media).await?,
                loaded: result.loaded.clone(),
            },
            display: changed.display.0,
        })
    }
}

#[async_trait(?Send)]
impl InputHook for ScriptHooks {
    async fn before_input(&self, input: &PendingInput) -> Result<InputDecision, Box<dyn StdError + Send + Sync>> {
        let request = InputBeforeRequest {
            open: self.open,
            session_id: self.host.session_id().to_string(),
            source: Json(input.input.source().clone()),
            kind: Json(input.input.kind()),
            blocks: Json(input.input.model_content().to_vec()),
        };
        let answer: Option<PlannedInput> = run_hook(&self.access, "startInputBefore", request, self.token.clone())
            .await
            .map_err(|error| failure_text("input.before", &error))?;
        // A cancel ends the turn, so the input stays pending as it is.
        let Some(planned) = answer else {
            return Ok(InputDecision::Keep);
        };
        let Some(items) = planned.blocks else {
            return Ok(InputDecision::Remove);
        };
        let answered = items
            .into_iter()
            .map(|item| match item {
                InputItem::Block(block) => Answered::Kept(block),
                InputItem::Media(file) => Answered::New(file),
            })
            .collect();
        Ok(InputDecision::Replace(
            self.stored("input.before", answered, Block::Media).await?,
        ))
    }
}

/// What `openSession` gets.
#[derive(IntoJs)]
#[qjs(rename_all = "camelCase")]
struct OpenRequest<'js> {
    open: u64,
    session_id: String,
    parent: Option<String>,
    folder: String,
    /// The native `startJob(plugin, id, label, inCall)` of the session.
    start_job: Function<'js>,
    /// The native `ask(source, question)` of the session.
    ask: Function<'js>,
    /// The native `request(source, request, data)` of the session.
    request: Function<'js>,
    /// The native `settings()` of the session, which gives the settings of the session now.
    settings: Function<'js>,
    /// The native `setClientState(plugin, state)` of the session. `null` removes the state.
    set_client_state: Function<'js>,
}

/// The native `startJob(plugin, id, label, inCall)` of the session of `host`. It answers `stopped` and `moved`, promises that
/// settle at a stop or a move and at the end of the job, `stop()`, `inCall()`, `announce()`, and `end(status, text)`, which
/// answers whether a call still waits. A garbage collection of `end` ends the job with no update.
fn start_job_function<'js>(
    ctx: &Ctx<'js>,
    registry: &Registry,
    host: Rc<dyn SessionHost>,
) -> rquickjs::Result<Function<'js>> {
    let processes = Rc::clone(&registry.processes);
    Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>,
              plugin: String,
              id: String,
              label: String,
              in_call: bool|
              -> rquickjs::Result<Object<'js>> {
            let job = processes
                .jobs()
                .start_plugin(Rc::clone(&host), plugin, id, &label, in_call)
                .map_err(|message| throw(&ctx, ErrorClass::Error, &message))?;
            let stopped = job.stop();
            let (moved, in_call_now) = (job.moved(), job.moved());
            let job = Rc::new(RefCell::new(Some(job)));
            let object = Object::new(ctx.clone())?;
            object.set(
                "stopped",
                Promise::wrap_future(&ctx, async move {
                    stopped.cancelled().await;
                    Ok::<_, rquickjs::Error>(())
                })?,
            )?;
            object.set(
                "moved",
                Promise::wrap_future(&ctx, async move {
                    moved.cancelled().await;
                    Ok::<_, rquickjs::Error>(())
                })?,
            )?;
            let cancelled = Rc::clone(&job);
            object.set(
                "stop",
                Function::new(ctx.clone(), move || {
                    // A job that ended has nothing to stop.
                    if let Some(job) = cancelled.borrow().as_ref() {
                        job.cancel();
                    }
                })?,
            )?;
            object.set(
                "inCall",
                Function::new(ctx.clone(), move || !in_call_now.is_cancelled())?,
            )?;
            let shown = Rc::clone(&job);
            object.set(
                "announce",
                Function::new(ctx.clone(), move || {
                    if let Some(job) = shown.borrow().as_ref() {
                        job.announce();
                    }
                })?,
            )?;
            object.set(
                "end",
                Function::new(ctx.clone(), move |status: Option<String>, text: Option<String>| {
                    job.borrow_mut().take().is_some_and(|job| job.end(status.zip(text)))
                })?,
            )?;
            Ok(object)
        },
    )
}

/// The native `ask(source, question)` of the session of `host`. It answers an operation whose promise gives the answers,
/// or `undefined` without an answer. Its cancel ends the request.
fn ask_function<'js>(ctx: &Ctx<'js>, host: Rc<dyn SessionHost>) -> rquickjs::Result<Function<'js>> {
    Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>,
              source: String,
              Json(request): Json<InteractionRequest>|
              -> rquickjs::Result<Operation<'js>> {
            let host = Rc::clone(&host);
            Operation::start(&ctx, move |ctx, stop| async move {
                let _guard = stop.clone().drop_guard();
                let (promise, _abort) = Queue::of(&ctx).request(
                    &ctx,
                    async move { host.ask(&source, request, stop).await },
                    |ctx, result| match result.map_err(|error| throw(ctx, ErrorClass::Error, &error.to_string()))? {
                        InteractionResponse::Questions { answers } => Json(answers).into_js(ctx),
                        InteractionResponse::Cancelled => Ok(Value::new_undefined(ctx.clone())),
                    },
                )?;
                promise.into_future::<Value>().await
            })
        },
    )
}

/// The native `request(source, request, data)` of the session of `host`. It answers an
/// operation whose promise gives the result of the client. A failure rejects with a [`RequestError`], and a cancel with
/// `{ cancelled: true }`. A cancel drops the wait, and the drop cancels the request.
fn request_function<'js>(ctx: &Ctx<'js>, host: Rc<dyn SessionHost>) -> rquickjs::Result<Function<'js>> {
    Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>,
              source: String,
              request: String,
              Json(data): Json<serde_json::Value>|
              -> rquickjs::Result<Operation<'js>> {
            let host = Rc::clone(&host);
            Operation::start(&ctx, move |ctx, stop| async move {
                let _guard = stop.clone().drop_guard();
                let (promise, _abort) = Queue::of(&ctx).request(
                    &ctx,
                    async move {
                        tokio::select! {
                            answer = host.request(&source, request, data) => Some(answer),
                            () = stop.cancelled() => None,
                        }
                    },
                    |ctx, result| {
                        let answer = result.map_err(|error| throw(ctx, ErrorClass::Error, &error.to_string()))?;
                        let Some(answer) = answer else {
                            return Err(cancelled(ctx));
                        };
                        let failure = match answer {
                            Ok(value) => return Json(value).into_js(ctx),
                            Err(RequestFailure::Refused(error)) => RequestError {
                                code: Some(error.code),
                                message: error.message,
                                data: error.data.map(Json),
                            },
                            Err(failure) => RequestError {
                                code: None,
                                message: failure.to_string(),
                                data: None,
                            },
                        };
                        Err(reject(ctx, failure))
                    },
                )?;
                promise.into_future::<Value>().await
            })
        },
    )
}

/// The record of a failed request: the error of the client with its code, or a failure of yuke without one.
#[derive(IntoJs)]
struct RequestError {
    code: Option<i32>,
    message: String,
    data: Option<Json<serde_json::Value>>,
}

/// What `startPromptBuild` gets.
#[derive(IntoJs)]
struct PromptBuildRequest {
    open: u64,
    sections: Json<Vec<PromptSection>>,
}

/// What `startToolBefore` gets.
#[derive(IntoJs)]
struct ToolBeforeRequest {
    open: u64,
    call: HookCall,
}

/// What `startToolAfter` gets.
#[derive(IntoJs)]
struct ToolAfterRequest {
    open: u64,
    call: HookCall,
    result: HookResult,
}

/// One tool call of the model. The arguments cross as their parsed JSON.
#[derive(IntoJs)]
#[qjs(rename_all = "camelCase")]
struct HookCall {
    call_id: String,
    name: String,
    arguments: JsonText,
}

impl HookCall {
    fn of(call: &ToolCall) -> Self {
        Self {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            arguments: JsonText(call.arguments.clone()),
        }
    }
}

/// The result of one tool call before the `tool.after` handlers.
#[derive(IntoJs)]
#[qjs(rename_all = "camelCase")]
struct HookResult {
    text: String,
    is_error: bool,
    media: Vec<HookMedia>,
    display: Json<Vec<DisplayBlock>>,
}

/// A media item of a result: its media type and the size of its bytes.
#[derive(IntoJs)]
#[qjs(rename_all = "camelCase")]
struct HookMedia {
    mime_type: String,
    size: usize,
}

/// What `startRoundRetry` gets: the facts of `startRoundBefore`, and why the round failed.
#[derive(IntoJs)]
#[qjs(rename_all = "camelCase")]
struct RoundRetryRequest {
    open: u64,
    failure: RoundFailure,
    retries: u64,
    context_window: Option<u64>,
    input_tokens: Option<u64>,
    /// The estimate of [`context_tokens`] for the context before the round.
    context_tokens: u64,
    blocks: usize,
    round: RoundNatives,
}

/// Why a round failed, for `round.retry`.
#[derive(IntoJs)]
struct RoundFailure {
    kind: &'static str,
    text: String,
}

/// The `kind` of `failure` for `round.retry`. `None` for a failure of yuke itself, so that no plugin retries a failure
/// that it cannot tell apart.
fn failure_kind(failure: &RoundError) -> Option<&'static str> {
    Some(match failure {
        RoundError::Credential(_) => "credential",
        RoundError::Model(yuke_ai::Error::Encode(_)) => "encode",
        RoundError::Model(yuke_ai::Error::Attempt(attempt)) => match attempt.cause {
            Failure::Provider(kind) => match kind {
                ProviderKind::ContextOverflow => "contextOverflow",
                ProviderKind::RateLimited => "rateLimited",
                ProviderKind::RateLimitUnknown => "rateLimitUnknown",
                ProviderKind::QuotaExhausted => "quotaExhausted",
                ProviderKind::ServerError => "serverError",
                ProviderKind::Timeout => "timeout",
                ProviderKind::Conflict => "conflict",
                ProviderKind::AuthFailed => "authFailed",
                ProviderKind::PermissionDenied => "permissionDenied",
                ProviderKind::BadStatus => "badStatus",
                ProviderKind::ProviderFailed => "providerFailed",
            },
            Failure::Transport(_) => "transport",
            Failure::Protocol => "protocol",
            Failure::ResponseTooLarge => "responseTooLarge",
            Failure::IncompleteStream => "incompleteStream",
        },
        RoundError::Hook { .. } | RoundError::Inbox(_) => return None,
    })
}

/// What `startRoundBefore` gets.
#[derive(IntoJs)]
#[qjs(rename_all = "camelCase")]
struct RoundBeforeRequest {
    open: u64,
    context_window: Option<u64>,
    input_tokens: Option<u64>,
    /// The estimate of [`context_tokens`] for the context before the round.
    context_tokens: u64,
    blocks: usize,
    round: RoundNatives,
}

/// A copy of the round. `round.before` and `round.retry` make it, also without a handler. It crosses to JavaScript as
/// the functions `context`, `tokens`, and `sideRequest`. `context` converts the blocks at each call, so a round without
/// a call converts nothing.
struct RoundNatives {
    round: Rc<Round>,
    models: Rc<dyn Models>,
}

impl<'js> IntoJs<'js> for RoundNatives {
    fn into_js(self, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
        let object = Object::new(ctx.clone())?;
        object.set("sideRequest", side_request(ctx, Rc::clone(&self.round), self.models)?)?;
        object.set("tokens", tokens(ctx, Rc::clone(&self.round))?)?;
        let round = self.round;
        object.set(
            "context",
            Function::new(ctx.clone(), move || Json(round.context.clone()))?,
        )?;
        object.into_js(ctx)
    }
}

/// The plan of the `round.before` handlers. Each part names the plugin of its last change.
#[derive(FromJs)]
struct PlannedRound {
    replace: Option<PlannedReplace>,
    model: Option<PlannedModel>,
    settings: Option<PlannedSettings>,
}

#[derive(FromJs)]
struct PlannedReplace {
    plugin: String,
    head: Json<serde_json::Value>,
    keep: usize,
}

#[derive(FromJs)]
struct PlannedModel {
    plugin: String,
    provider: String,
    model: String,
}

#[derive(FromJs)]
struct PlannedSettings {
    plugin: String,
    changes: Json<serde_json::Map<String, serde_json::Value>>,
}

impl PlannedRound {
    /// The plan of the engine for `round`, from the handlers of `point`.
    /// Each failure names its plugin: a head that is not a list of blocks, a model that `host` does not know, or
    /// settings of another shape.
    fn plan(self, round: &RoundStart<'_>, host: &dyn SessionHost, point: &str) -> Result<RoundPlan, String> {
        let failed = |plugin: &str, error: &dyn Display| format!("{point} of plugin {plugin} failed: {error}");
        let replace = match self.replace {
            Some(PlannedReplace { plugin, head, keep }) => {
                let head: Vec<Block> = serde_json::from_value(head.0)
                    .map_err(|error| failed(&plugin, &format!("the head is not a list of blocks: {error}")))?;
                Some(Replaced {
                    head: Cow::Owned(head),
                    keep,
                })
            }
            None => None,
        };
        let model = match self.model {
            Some(PlannedModel {
                plugin,
                provider,
                model,
            }) => {
                let reference = ModelReference { provider, model };
                Some(
                    host.model(&reference)
                        .map_err(|error| failed(&plugin, &chain_text(error.as_ref())))?,
                )
            }
            None => None,
        };
        let settings = match self.settings {
            Some(PlannedSettings { plugin, changes }) => {
                Some(merge_settings(round.settings, changes.0).map_err(|error| failed(&plugin, &error))?)
            }
            None => None,
        };
        Ok(RoundPlan {
            replace,
            model,
            settings,
        })
    }
}

/// What `startRoundAfter` gets.
#[derive(IntoJs)]
#[qjs(rename_all = "camelCase")]
struct RoundAfterRequest {
    open: u64,
    text: String,
    finish_reason: Option<&'static str>,
    continues: u64,
}

/// The answer of the `round.after` handlers: `{ stop: true }`, or `{ continue, plugin }`.
#[derive(Debug)]
enum RoundAnswer {
    Stop,
    /// The text of the request, and the plugin that sent it.
    Continue {
        plugin: String,
        text: String,
    },
}

impl<'js> FromJs<'js> for RoundAnswer {
    fn from_js(_ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<Self> {
        let object = Object::from_value(value)?;
        Ok(match object.get::<_, Option<String>>("continue")? {
            Some(text) => Self::Continue {
                plugin: object.get("plugin")?,
                text,
            },
            None => Self::Stop,
        })
    }
}

/// The result after the `tool.after` handlers.
#[derive(Debug, FromJs)]
#[qjs(rename_all = "camelCase")]
struct ChangedResult {
    text: String,
    is_error: bool,
    media: Vec<ChangedMedia>,
    display: Json<Vec<DisplayBlock>>,
}

/// What `startInputBefore` gets.
#[derive(IntoJs)]
#[qjs(rename_all = "camelCase")]
struct InputBeforeRequest {
    open: u64,
    session_id: String,
    source: Json<InputSource>,
    kind: Json<InputKind>,
    /// The blocks that the model reads.
    blocks: Json<Vec<Block>>,
}

/// The plan of the `input.before` handlers: the new blocks of the input, or no blocks for a removal.
#[derive(FromJs)]
struct PlannedInput {
    blocks: Option<Vec<InputItem>>,
}

/// A protocol block or a new media item of an input.
pub(crate) enum InputItem {
    /// A block, also a media block that the session holds. It crosses as its JSON.
    Block(Block),
    /// A new media item: a `ToolMedia`, which has no `kind`.
    Media(MediaFile),
}

impl<'js> FromJs<'js> for InputItem {
    fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<Self> {
        let object = Object::from_value(value.clone())?;
        if object.contains_key("kind")? {
            Ok(Self::Block(Json::from_js(ctx, value)?.0))
        } else {
            MediaFile::from_js(ctx, value).map(Self::Media)
        }
    }
}

/// A media item of a changed result.
#[derive(Debug)]
enum ChangedMedia {
    /// The item of the original result at this index. It crosses as a number.
    Kept(usize),
    /// A new item of an answer.
    New(MediaFile),
}

impl<'js> FromJs<'js> for ChangedMedia {
    fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<Self> {
        if value.is_number() {
            usize::from_js(ctx, value).map(Self::Kept)
        } else {
            MediaFile::from_js(ctx, value).map(Self::New)
        }
    }
}

/// The text of a failed run of the `point` hooks. The message of a failed handler names the point and its plugin.
fn failure_text(point: &str, error: &Error) -> String {
    match error {
        Error::Script(error) => error_text(error),
        other => format!("the {point} hooks failed: {}", chain_text(other)),
    }
}

/// Call the loader function `start` with `request` on the engine task, and return the answer of the run that it
/// starts. A run without an answer gives `None`. When the caller cancels `token`, the run aborts its signal, and the call
/// returns `None` too, because a cancelled turn reads no answer.
async fn run_hook<R, T>(
    access: &EngineAccess,
    start: &'static str,
    request: R,
    token: CancellationToken,
) -> Result<Option<T>, Error>
where
    R: for<'js> IntoJs<'js> + 'static,
    T: for<'js> FromJs<'js> + 'static,
{
    // A driver drops a hook future at a cancel. A posted run goes on after that drop, so the cancel still reaches it.
    let (reply, answer) = oneshot::channel();
    access
        .post(async move |ctx: Ctx<'_>, _: Rc<Registry>| {
            let answer = async {
                let function: Function<'_> = caught(&ctx, hooks(&ctx).await?.get(start))?;
                let Operation { promise, cancel } = caught(&ctx, function.call((request,)))?;
                tokio::select! {
                    answer = promise.into_future::<Option<T>>() => caught(&ctx, answer),
                    () = token.cancelled() => {
                        caught(&ctx, cancel.call::<_, ()>(()))?;
                        Ok(None)
                    }
                }
            };
            // The caller has left, and the run has ended.
            _ = reply.send(answer.await);
        })
        .await?;
    answer.await.map_err(|_| Error::Stopped)?
}

/// What `startExtensionRequest` gets.
#[derive(IntoJs)]
struct ExtensionCall {
    /// The open number of the session, or `None` for the whole process.
    open: Option<u64>,
    extension: String,
    request: String,
    data: Json<serde_json::Value>,
}

/// The answer of `startExtensionRequest`.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum ExtensionReply {
    Result { value: serde_json::Value },
    Unknown,
    Failed { text: String },
}

/// Run the handler of the plugin `extension` for `request`, in the open session `open` or for the whole process.
async fn request_extension(
    access: &EngineAccess,
    mut loading: watch::Receiver<bool>,
    open: Option<u64>,
    extension: &str,
    request: &str,
    data: serde_json::Value,
    token: CancellationToken,
) -> Result<ExtensionAnswer, Error> {
    tokio::select! {
        // The sender drops only with the runtime.
        loaded = loading.wait_for(|loading| !loading) => drop(loaded.map_err(|_| Error::Stopped)?),
        () = token.cancelled() => return Ok(ExtensionAnswer::Cancelled),
    }
    let call = ExtensionCall {
        open,
        extension: extension.to_owned(),
        request: request.to_owned(),
        data: Json(data),
    };
    let reply: Option<Json<ExtensionReply>> = run_hook(access, "startExtensionRequest", call, token).await?;
    Ok(match reply {
        Some(Json(ExtensionReply::Result { value })) => ExtensionAnswer::Result(value),
        Some(Json(ExtensionReply::Unknown)) => ExtensionAnswer::Unknown,
        Some(Json(ExtensionReply::Failed { text })) => ExtensionAnswer::Failed(text),
        None => ExtensionAnswer::Cancelled,
    })
}

/// Start the close of the open session `open` and return its cleanup promise.
fn start_close<'js>(ctx: &Ctx<'js>, registry: &Registry, open: u64) -> Result<Promise<'js>, Error> {
    // An open session has loaded this module. Finish its import before later work enters the queue.
    let imported = caught(ctx, Module::import(ctx, crate::plugins::HOOKS))?;
    let module: Object<'_> = caught(ctx, imported.finish())?;
    let close_session: Function<'_> = caught(ctx, module.get("closeSession"))?;
    // No await comes between the two steps, so a dropped close cannot remove the tools without the close of the plugins.
    registry.close(open);
    caught(ctx, close_session.call((open,)))
}

/// Start the close of a dropped session before the next call starts.
pub(crate) fn close_dropped(ctx: &Ctx<'_>, registry: &Registry, open: u64) -> Result<(), Error> {
    let promise = start_close(ctx, registry, open)?;
    let ctx = ctx.clone();
    ctx.clone().spawn(async move {
        // Only the end of the engine fails the close, and that end drops the plugins too.
        _ = caught(&ctx, promise.into_future::<()>().await);
    });
    Ok(())
}
