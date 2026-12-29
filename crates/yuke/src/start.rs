//! The session that a run of `yuke -p` or the terminal interface starts with.

use std::path::Path;

use yuke_agent::Store;
use yuke_engine::chain_text;
use yuke_protocol::SessionId;

/// The session that a run or the terminal interface opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionChoice {
    /// A new session in the current folder.
    New,
    /// The session with this id.
    Id(SessionId),
    /// The session without a parent of the current folder with the newest event.
    Newest,
}

/// Find the session without a parent of `cwd` with the newest event.
///
/// # Errors
///
/// Returns a text for the user when `cwd` has no session, or when the store fails.
pub(crate) async fn newest_session(store: &dyn Store, cwd: &Path) -> Result<SessionId, String> {
    let page = store
        .list_sessions(Some(cwd), None, None, 1)
        .await
        .map_err(|error| chain_text(&error))?;
    page.sessions
        .first()
        .map(|session| session.session_id)
        .ok_or_else(|| no_session_in(cwd))
}

/// The error of [`SessionChoice::Newest`] in the folder `cwd` without a session.
pub(crate) fn no_session_in(cwd: &Path) -> String {
    format!("no session works in {}", cwd.display())
}

/// The error of [`SessionChoice::Id`] when the store does not have the session `id`.
pub(crate) fn no_session_with(id: SessionId) -> String {
    format!("no session has the id {id}")
}
