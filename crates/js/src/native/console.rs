//! The console function of the native module: `writeConsole` sends an entry of `console` as a report.

use rquickjs::{Ctx, Function, Object};
use tokio::sync::mpsc;
use yuke_protocol::NoticeLevel;

use crate::error::Report;
use crate::tools::Json;

/// Add `writeConsole(level, text)` to `object`, the export object of the native module.
pub(super) fn add<'js>(
    ctx: &Ctx<'js>,
    object: &Object<'js>,
    reports: mpsc::UnboundedSender<Report>,
) -> rquickjs::Result<()> {
    object.set(
        "writeConsole",
        Function::new(ctx.clone(), move |Json(level): Json<NoticeLevel>, text: String| {
            // The owner dropped the receiver, so it ignores the console.
            _ = reports.send(Report::Console { level, text });
        })?,
    )
}
