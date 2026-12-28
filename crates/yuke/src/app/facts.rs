//! The facts of the app for `ctx.addListener` of the plugins: each update of each open session, its open and its close, and
//! each notice. A watch holds no session.

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use yuke_protocol::{
    ExtensionEventParams, ExtensionRequestParams, InteractionId, Job, LoginFinishedParams, McpLoginFinishedParams,
    NoticeParams, SessionId, SessionState,
};

use tokio::sync::oneshot;
use yuke_js::{Fact, FactSink};

use super::{Answer, Observer};

/// The watches of the facts. A watch gets [`Fact::Update`] and [`Fact::Closed`] of a session only after
/// [`Fact::Opened`] of that session.
#[derive(Default)]
pub(super) struct Facts {
    watchers: RefCell<Vec<Watcher>>,
    last: Cell<u64>,
}

struct Watcher {
    id: u64,
    sink: FactSink,
    /// The sessions that the watch got as open and not yet as closed.
    known: HashSet<SessionId>,
}

impl Facts {
    /// Send `fact()` to each watch for which `to` returns true. The sinks run after the borrow, so a sink can watch.
    fn send(&self, mut to: impl FnMut(&mut Watcher) -> bool, fact: impl Fn() -> Fact) {
        let sinks: Vec<_> = self
            .watchers
            .borrow_mut()
            .iter_mut()
            .filter_map(|watcher| to(watcher).then(|| Rc::clone(&watcher.sink)))
            .collect();
        for sink in sinks {
            sink(fact());
        }
    }

    /// Give `update` of `session` to each watch that knows the session.
    pub(super) fn update(&self, session: SessionId, update: &yuke_protocol::SessionUpdate) {
        self.send(
            |watcher| watcher.known.contains(&session),
            || Fact::Update {
                session_id: session,
                update: Box::new(update.clone()),
            },
        );
    }

    /// Tell each watch, or only the watch `only`, that `session` is open with `parent`, `state`, `jobs`, and
    /// `interactions`. A watch that knows the session already gets nothing.
    pub(super) fn opened(
        &self,
        session: SessionId,
        parent: Option<SessionId>,
        state: SessionState,
        jobs: &[Job],
        interactions: &[InteractionId],
        only: Option<u64>,
    ) {
        self.send(
            |watcher| only.is_none_or(|id| id == watcher.id) && watcher.known.insert(session),
            || Fact::Opened {
                session_id: session,
                parent,
                state,
                jobs: jobs.to_vec(),
                interactions: interactions.to_vec(),
            },
        );
    }

    /// Tell each watch that knows `session` that it closed.
    pub(super) fn closed(&self, session: SessionId) {
        self.send(
            |watcher| watcher.known.remove(&session),
            || Fact::Closed { session_id: session },
        );
    }

    /// Give `notice` to each watch.
    fn notice(&self, notice: &NoticeParams) {
        self.send(|_| true, || Fact::Notice(notice.clone()));
    }

    /// Tell each watch that the catalog can list other models.
    fn catalog_changed(&self) {
        self.send(|_| true, || Fact::CatalogChanged);
    }

    /// Start a watch with `sink`. It knows no session yet; the caller gives it the open ones.
    pub(super) fn watch(self: &Rc<Self>, sink: FactSink) -> Watch {
        let id = self.last.get() + 1;
        self.last.set(id);
        self.watchers.borrow_mut().push(Watcher {
            id,
            sink,
            known: HashSet::new(),
        });
        Watch {
            facts: Rc::downgrade(self),
            id,
        }
    }
}

/// A watch of the facts. Its drop ends it.
pub(super) struct Watch {
    facts: Weak<Facts>,
    pub(super) id: u64,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(facts) = self.facts.upgrade() {
            facts.watchers.borrow_mut().retain(|watcher| watcher.id != self.id);
        }
    }
}

/// The observer of the app with each notice also as a fact. Every notice of the app goes through it.
pub(super) struct Noticed {
    pub(super) observer: Rc<dyn Observer>,
    pub(super) facts: Rc<Facts>,
}

impl Observer for Noticed {
    fn notice(&self, notice: NoticeParams) {
        self.facts.notice(&notice);
        self.observer.notice(notice);
    }

    fn event(&self, event: ExtensionEventParams) {
        self.observer.event(event);
    }

    fn login_finished(&self, params: LoginFinishedParams) {
        self.observer.login_finished(params);
    }

    fn mcp_login_finished(&self, params: McpLoginFinishedParams) {
        self.observer.mcp_login_finished(params);
    }

    fn catalog_changed(&self) {
        self.facts.catalog_changed();
        self.observer.catalog_changed();
    }

    fn profile_reloaded(&self) {
        self.observer.profile_reloaded();
    }

    fn session_opened(&self, session: SessionId, parent: Option<SessionId>) {
        self.observer.session_opened(session, parent);
    }

    fn request(&self, params: ExtensionRequestParams) -> Option<(i64, oneshot::Receiver<Answer>)> {
        self.observer.request(params)
    }

    fn cancel_request(&self, id: i64) {
        self.observer.cancel_request(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yuke_protocol::{LiveUpdate, NoticeLevel, SessionUpdate, StateUpdate};

    #[test]
    fn a_fact_callback_can_change_watches_and_only_known_sessions_get_updates() {
        let facts = Rc::new(Facts::default());
        let events = Rc::new(RefCell::new(Vec::new()));
        let kept = Rc::clone(&events);
        let weak = Rc::downgrade(&facts);
        let watch = facts.watch(Rc::new(move |fact| {
            let facts = weak.upgrade().unwrap();
            drop(facts.watch(Rc::new(|_| {})));
            kept.borrow_mut().push(fact);
        }));
        let session = SessionId::generate();
        let update = SessionUpdate::Live(LiveUpdate::State(StateUpdate {
            state: SessionState::Running,
            started_at: None,
        }));
        let notice = NoticeParams {
            session_id: None,
            level: NoticeLevel::Info,
            source: "test".to_owned(),
            text: "ready".to_owned(),
        };
        facts.update(session, &update);
        facts.opened(session, None, SessionState::Idle, &[], &[], Some(watch.id));
        facts.opened(session, None, SessionState::Idle, &[], &[], None);
        facts.update(session, &update);
        facts.closed(session);
        facts.update(session, &update);
        facts.notice(&notice);
        drop(watch);
        facts.notice(&notice);

        assert_eq!(
            *events.borrow(),
            [
                Fact::Opened {
                    session_id: session,
                    parent: None,
                    state: SessionState::Idle,
                    jobs: Vec::new(),
                    interactions: Vec::new()
                },
                Fact::Update {
                    session_id: session,
                    update: Box::new(update)
                },
                Fact::Closed { session_id: session },
                Fact::Notice(notice),
            ]
        );
    }
}
