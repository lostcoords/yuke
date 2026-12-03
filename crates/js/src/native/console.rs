//! The console function of the native module: `writeConsole` sends an entry of `console` as a report.

use rquickjs::{Ctx, Function, Object};

use crate::error::{ConsoleLevel, ErrorClass, Reporter, throw};

/// Add `writeConsole(level, text)` to `object`, the export object of the native module.
pub(super) fn add<'js>(ctx: &Ctx<'js>, object: &Object<'js>) -> rquickjs::Result<()> {
    let reporter: Reporter = super::state(ctx)?;
    object.set(
        "writeConsole",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, level: String, text: String| {
            let Some(level) = ConsoleLevel::parse(&level) else {
                return Err(throw(
                    &ctx,
                    ErrorClass::TypeError,
                    &format!("'{level}' is not a console level"),
                ));
            };
            reporter.console(level, text);
            Ok(())
        })?,
    )
}
