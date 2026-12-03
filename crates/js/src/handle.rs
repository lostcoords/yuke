//! The handle of yuke on a runtime: it opens the sessions of the plugins and loads the plugins.

use std::fmt;

use kvik::Runtime;
use tokio::sync::watch;

/// Whether [`Handle::load_plugins`] runs, so a turn waits for its end. [`crate::install`] stores it as app data.
pub(crate) type Loading = watch::Sender<bool>;

/// A weak handle that opens sessions on a runtime.
#[derive(Clone)]
pub struct Handle {
    pub(crate) access: kvik::Handle,
    pub(crate) loading: watch::Sender<bool>,
}

impl fmt::Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handle")
            .field("access", &self.access)
            .finish_non_exhaustive()
    }
}

impl Handle {
    /// The handle of `runtime`, which yuke installed.
    pub fn of(runtime: &Runtime) -> Self {
        Self {
            access: runtime.handle(),
            // A runtime without yuke loads no plugin, so its turns wait for nothing.
            loading: runtime
                .app_data::<Loading>()
                .unwrap_or_else(|| watch::Sender::new(false)),
        }
    }
}
