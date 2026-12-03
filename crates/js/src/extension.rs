//! The parts of yuke in a runtime: the models and the sessions of the plugins, the tool jobs, the test host, and their
//! natives.

use std::rc::Rc;

use tokio::sync::mpsc;

use crate::error::Report;
use crate::models::Models;
use crate::native;
use crate::processes::Processes;
use crate::runtime::{Builder, Extension};
use crate::sessions::Sessions;
use crate::test_host::TestHost;
use crate::tools::Registry;

/// The extension of yuke.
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

impl Extension for Yuke {
    fn build(self, builder: &mut Builder) {
        let registry = Rc::new(Registry::new(self.processes));
        let cleared = Rc::clone(&registry);
        let (console, fault) = (self.reports.clone(), self.reports.clone());
        builder
            .set_console_function(move |level, text| {
                // A dropped receiver ignores the console.
                _ = console.send(Report::Console { level, text });
            })
            .set_fault_function(move |error| {
                // A dropped receiver ignores the faults.
                _ = fault.send(Report::Fault(error));
            })
            .state(self.reports)
            .state(self.models)
            .state(self.sessions)
            .state(registry)
            .state(self.test_host)
            .on_drop(move || cleared.clear())
            .native(native::delivery::add)
            .native(native::sessions::add)
            .native(native::ai::add)
            .native(native::clipboard::add)
            .native(native::images::add)
            .native(native::tools::add)
            .native(crate::test_host::add);
    }
}
