//! The parts of yuke in a runtime: the models and the sessions of the plugins, the tool jobs, the test host, the
//! reports, and the native module `yuke:internal/native`.

use std::rc::Rc;

use rquickjs::Ctx;
use tokio::sync::mpsc;

use crate::error::{Error, Report, caught};
use crate::models::Models;
use crate::native;
use crate::processes::Processes;
use crate::runtime::Runtime;
use crate::sessions::Sessions;
use crate::test_host::TestHost;
use crate::tools::Registry;

/// What yuke gives a runtime.
pub struct Yuke {
    /// The models that the plugins call.
    pub models: Rc<dyn Models>,
    /// The sessions and the catalog that the plugins use.
    pub sessions: Rc<dyn Sessions>,
    /// The child processes of the tools. Give every runtime of the process the same value, so a job outlives a reload.
    pub processes: Rc<Processes>,
    /// The host of `createHost` in `yuke:test`, or `None` outside a test.
    pub test_host: Option<Rc<dyn TestHost>>,
    /// Gets each report: the faults and the `console` entries of the runtime, and the notices and the events of the
    /// plugins. A dropped receiver ignores them.
    pub reports: mpsc::UnboundedSender<Report>,
}

impl std::fmt::Debug for Yuke {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Yuke")
            .field("processes", &self.processes)
            .field("test_host", &self.test_host.is_some())
            .finish_non_exhaustive()
    }
}

/// Add the parts of yuke to `runtime`, before the first import of a module of yuke.
///
/// # Errors
///
/// Returns [`Error::Stopped`] when the engine has ended, and [`Error::Script`] when a native group does not start.
pub async fn install(runtime: &Runtime, yuke: Yuke) -> Result<(), Error> {
    let (console, fault) = (yuke.reports.clone(), yuke.reports.clone());
    runtime.set_console_function(move |level, text| {
        // A dropped receiver ignores the console.
        _ = console.send(Report::Console { level, text });
    });
    runtime.set_fault_function(move |error| {
        // A dropped receiver ignores the faults.
        _ = fault.send(Report::Fault(error));
    });
    let registry = Rc::new(Registry::new(yuke.processes));
    let cleared = Rc::clone(&registry);
    runtime.add_cleanup(move || cleared.clear());
    runtime
        .with(async move |ctx: Ctx<'_>| {
            caught(
                &ctx,
                store(&ctx, yuke.models, yuke.sessions, registry, yuke.test_host, yuke.reports),
            )?;
            caught(
                &ctx,
                native::install(
                    &ctx,
                    native::YUKE,
                    &[
                        native::delivery::add,
                        native::sessions::add,
                        native::ai::add,
                        native::clipboard::add,
                        native::images::add,
                        native::tools::add,
                        crate::test_host::add,
                    ],
                ),
            )
        })
        .await
}

/// Store the state that the natives of yuke read.
fn store(
    ctx: &Ctx<'_>,
    models: Rc<dyn Models>,
    sessions: Rc<dyn Sessions>,
    registry: Rc<Registry>,
    test_host: Option<Rc<dyn TestHost>>,
    reports: mpsc::UnboundedSender<Report>,
) -> rquickjs::Result<()> {
    native::store_state(ctx, models)?;
    native::store_state(ctx, sessions)?;
    native::store_state(ctx, registry)?;
    native::store_state(ctx, test_host)?;
    native::store_state(ctx, reports)
}
