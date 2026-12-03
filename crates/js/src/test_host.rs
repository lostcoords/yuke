//! The host of `createHost` in `yuke:test`: a capability that the consumer gives to the runtime of a test, and the
//! natives that reach it. Without it, each `testHost` native fails with a clear text. `testSocketPath` needs no host.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use rquickjs::{Ctx, FromJs, Function, IntoJs, Object};
use yuke_ai::Blob;
use yuke_engine::CancellationToken;
use yuke_protocol::SessionId;

use crate::ScriptSession;
use crate::native::delivery::Queue;
use crate::test_drive::{CallRequest, RunRequest, call_tool, run_point};
use crate::test_runner::TestError;
use kvik::error::{ErrorClass, throw};
use kvik::json::Json;
use kvik::native::Operation;

/// The count of the socket paths that `testSocketPath` gave, so each one is new.
static SOCKETS: AtomicU64 = AtomicU64::new(0);

/// The text of a native call in a runtime without a test host.
const NO_HOST: &str = "no test host: run this file with yuke test";

/// The host of the tests of a runtime: the app around the runtime of one test. The runtime calls each method from a
/// native of `yuke:test`. Each async method runs as a local task.
#[async_trait(?Send)]
pub trait TestHost {
    /// Load the plugins and the model script of a new host. `request` is the JSON of `createHost`: the plugins under
    /// test in their order, and the scripted replies. The JavaScript gave the exports of each given plugin already.
    ///
    /// # Errors
    ///
    /// Returns why the host did not start: a request of the wrong shape, a plugin list that breaks a rule, or a plugin
    /// that did not load.
    async fn create(&self, request: serde_json::Value) -> Result<(), TestError>;

    /// What the host recorded so far, as the JSON of `yuke:test`: the notices, the events, and the model requests. The
    /// call runs on the engine task, so it must not block.
    fn record(&self) -> serde_json::Value;

    /// Close the sessions and the plugins of the host, then check the model script.
    ///
    /// # Errors
    ///
    /// Returns why the check failed: a request after the last scripted reply, or a reply without a request.
    async fn close(&self) -> Result<(), TestError>;

    /// The script session of the open session `id`, for the hook and the tool drivers.
    ///
    /// # Errors
    ///
    /// Returns why the session has none: it is not open.
    fn script_session(&self, id: SessionId) -> Result<Rc<ScriptSession>, TestError>;

    /// The bytes of the media `blob` of the session `id`, for the media that a driver gives back.
    ///
    /// # Errors
    ///
    /// Returns why the host could not read the bytes: the store failed, or it has no such blob.
    fn read_media(&self, id: SessionId, blob: &Blob) -> Result<Vec<u8>, TestError>;
}

/// Add the natives of the test host to `object`, the export object of the native module.
pub(crate) fn add<'js>(ctx: &Ctx<'js>, object: &Object<'js>) -> rquickjs::Result<()> {
    object.set(
        "testSocketPath",
        Function::new(ctx.clone(), || {
            // The scratch folder of a test can be too long for a socket path, so the server takes a short one.
            // The time keeps the name new when a later process gets the pid of a killed one that left its file.
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |time| time.as_micros());
            let id = SOCKETS.fetch_add(1, Ordering::Relaxed);
            std::env::temp_dir()
                .join(format!("yuke-{}-{time}-{id}.sock", std::process::id()))
                .to_string_lossy()
                .into_owned()
        })?,
    )?;
    object.set(
        "testHostRecord",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>| -> rquickjs::Result<Json<serde_json::Value>> { Ok(Json(host_of(&ctx)?.record())) },
        )?,
    )?;
    add_operation(
        object,
        "testHostCreate",
        |host, request: Json<serde_json::Value>, _token| async move { host.create(request.0).await.map(Json) },
    )?;
    add_operation(object, "testHostClose", |host, _request: Json<()>, _token| async move {
        host.close().await.map(Json)
    })?;
    add_operation(object, "testHostRun", |host, request: RunRequest, token| async move {
        run_point(&*host, request, token).await
    })?;
    add_operation(object, "testHostCall", |host, request: CallRequest, token| async move {
        call_tool(&*host, request, token).await
    })
}

/// Add the native `name`. The engine task reads its argument, and `run` runs as a local task. It
/// answers an operation that gives the result. A cancel of the operation cancels the token of `run`.
fn add_operation<'js, A, T, F>(
    object: &Object<'js>,
    name: &str,
    run: impl Fn(Rc<dyn TestHost>, A, CancellationToken) -> F + 'js,
) -> rquickjs::Result<()>
where
    A: FromJs<'js> + 'static,
    T: IntoJs<'js> + 'static,
    F: Future<Output = Result<T, TestError>> + 'static,
{
    object.set(
        name,
        Function::new(
            object.ctx().clone(),
            move |ctx: Ctx<'js>, argument: A| -> rquickjs::Result<Operation<'js>> {
                let host = host_of(&ctx)?;
                let token = CancellationToken::new();
                let (promise, _abort) = Queue::of(&ctx).request(&ctx, run(host, argument, token.clone()), joined)?;
                let cancel = Function::new(ctx, move || token.cancel())?;
                Ok(Operation { promise, cancel })
            },
        )?,
    )
}

/// The test host of the runtime of `ctx`. A runtime without one throws [`NO_HOST`].
fn host_of(ctx: &Ctx<'_>) -> rquickjs::Result<Rc<dyn TestHost>> {
    kvik::native::state::<Option<Rc<dyn TestHost>>>(ctx)?.ok_or_else(|| throw(ctx, ErrorClass::Error, NO_HOST))
}

/// The answer of a host task for JavaScript: its value, or a throw with the text of its failure.
fn joined<T>(ctx: &Ctx<'_>, joined: Result<Result<T, TestError>, tokio::task::JoinError>) -> rquickjs::Result<T> {
    match joined {
        Ok(Ok(value)) => Ok(value),
        // A throw of a plugin keeps its name, its message, and its stack, as in the plugin.
        Ok(Err(error)) => Err(match error.downcast_ref::<kvik::Error>() {
            Some(kvik::Error::Script(script)) => script.rethrow(ctx),
            _ => throw(ctx, ErrorClass::Error, &yuke_engine::chain_text(error.as_ref())),
        }),
        Err(error) => Err(throw(ctx, ErrorClass::Error, &error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::joined;

    /// A host error with an I/O cause.
    #[derive(Debug)]
    struct HostFailed(std::io::Error);

    impl std::fmt::Display for HostFailed {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("the host failed")
        }
    }

    impl std::error::Error for HostFailed {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    #[test]
    fn a_host_task_error_reaches_javascript_with_each_cause() {
        let runtime = rquickjs::Runtime::new().unwrap();
        let context = rquickjs::Context::full(&runtime).unwrap();
        context.with(|ctx| {
            let failure = HostFailed(std::io::Error::other("the cause"));
            let result = joined::<()>(&ctx, Ok(Err(failure.into())));
            let error = kvik::error::caught(&ctx, result).unwrap_err();

            assert_eq!(error.to_string(), "Error: the host failed: the cause");
        });
    }
}
