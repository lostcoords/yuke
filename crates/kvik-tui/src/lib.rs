//! The terminal interface of kvik: the display, the terminal natives of `kvik:internal/tui/native`, and the modules
//! `kvik:tui`, `kvik:internal/term`, and `kvik:internal/tui/*`. A host adds them to a runtime with [`install`].
//!
//! The terminal interface draws on a [`Display`] that the host owns, so a display outlives a reload: each new runtime
//! draws on the same display. A runtime draws nothing and takes no input until [`Tui::show`]. The display and the
//! host talk through [`DisplayInput::Host`] and [`DisplayRequest::Host`], whose values the host and its own
//! JavaScript define.

// `MODULES` and `modules()`: the built-in modules that `build.rs` baked from `modules/`.
mod baked {
    include!(concat!(env!("OUT_DIR"), "/baked.rs"));
}
mod display;
mod term;

use std::rc::Rc;
use std::sync::Arc;

use kvik::error::Reporter;
use kvik::{Error, NativeGroup, Runtime};
use rquickjs::Ctx;
use tokio::sync::oneshot;

pub use display::{Display, DisplayInput, DisplayRequest};

/// The name of the native module of the terminal interface.
const NATIVE: &str = "kvik:internal/tui/native";

/// The native groups of [`NATIVE`].
const GROUPS: [NativeGroup; 1] = [term::add];

/// Starts the frame loop of one runtime. [`install`] gives it.
#[derive(Debug)]
pub struct Tui {
    show: Option<oneshot::Sender<Option<String>>>,
}

impl Tui {
    /// Start the frame loop on the display. Its start event has `snapshot` when the argument is `Some`. The inputs and
    /// the frames follow. Until this call, the runtime draws nothing and takes no input, so a reload can load a new
    /// runtime while the old one draws. A second call, or a call without a display, does nothing.
    pub fn show(&mut self, snapshot: Option<String>) {
        if let Some(show) = self.show.take() {
            // The frame loop has ended: the runtime has no display, or it stopped.
            _ = show.send(snapshot);
        }
    }
}

/// Add the terminal interface to `runtime`, before the first import of one of its modules. Without `display`, the text
/// functions and the stateless helpers of `kvik:tui` work, and the drawing functions throw.
///
/// # Errors
///
/// Returns [`Error::Stopped`] when the engine has ended, and [`Error::Script`] when the natives do not start.
pub async fn install(runtime: &Runtime, display: Option<Arc<Display>>) -> Result<Tui, Error> {
    let frames = Rc::new(term::Frames::new(display));
    runtime.set_app_data(Rc::clone(&frames));
    runtime.set_app_data(term::Handler::default());
    runtime.register_modules(baked::modules())?;
    runtime.register_native_module(NATIVE, &GROUPS).await?;
    let (show, shown) = oneshot::channel();
    runtime
        .with(async move |ctx: Ctx<'_>| {
            let reporter: Reporter = kvik::error::caught(&ctx, kvik::native::state(&ctx))?;
            ctx.spawn(term::drive(ctx.clone(), frames, shown, reporter));
            Ok(())
        })
        .await?;
    Ok(Tui { show: Some(show) })
}
