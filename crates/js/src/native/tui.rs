//! `tuiStartup` of the native module: how the terminal interface of yuke started.

use std::rc::Rc;

use rquickjs::{Ctx, Function, Object};

use kvik::error::{ErrorClass, throw};
use kvik::json::Json;

/// The value of `tui.startup`, or `None` for a runtime without a terminal interface.
#[derive(Clone)]
pub(crate) struct Startup(pub(crate) Option<Rc<serde_json::Map<String, serde_json::Value>>>);

/// Add `tuiStartup` to `object`, the export object of the native module.
pub(crate) fn add<'js>(ctx: &Ctx<'js>, object: &Object<'js>) -> rquickjs::Result<()> {
    object.set(
        "tuiStartup",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>| -> rquickjs::Result<Json<serde_json::Value>> {
                match kvik::native::state::<Startup>(&ctx)?.0 {
                    Some(startup) => Ok(Json(serde_json::Value::Object((*startup).clone()))),
                    None => Err(throw(&ctx, ErrorClass::Error, "the runtime has no terminal interface")),
                }
            },
        )?,
    )
}
