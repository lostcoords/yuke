//! The app for the server parts of the plugins.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use tokio::sync::oneshot;
use yuke_agent::EventPage;
use yuke_js::{FactSink, Sessions, SessionsError, ViewSink};
use yuke_protocol::{
    ClientNotification, ClientRequest, Input, InputId, LoginId, LoginOutcome, ResponseError, ServerResult, SessionId,
};

use super::live::Audience;
use super::sessions::SessionService;
use super::{AppError, Caller};

/// The sessions of the app for one runtime. The service can end before the runtime, so each call upgrades it.
pub(crate) struct PluginSessions {
    pub(super) service: Weak<SessionService>,
    /// The end of each login that a plugin started and no call waits for yet. It keeps the end of an ended login.
    pub(super) login_ends: RefCell<HashMap<LoginId, oneshot::Receiver<LoginOutcome>>>,
}

impl PluginSessions {
    fn service(&self) -> Result<Rc<SessionService>, ResponseError> {
        self.service.upgrade().ok_or_else(|| AppError::Stopped.into())
    }
}

#[async_trait(?Send)]
impl Sessions for PluginSessions {
    async fn request(&self, call: ClientRequest) -> Result<ServerResult, SessionsError> {
        Ok(self
            .service()?
            .answer(call, Caller::Plugin(self))
            .await
            .map_err(ResponseError::from)?)
    }

    fn notify(&self, notification: ClientNotification) {
        if let Ok(service) = self.service() {
            service.notified(&notification);
        }
    }

    async fn open(&self, id: SessionId, tail: usize, sink: ViewSink) -> Result<Box<dyn Any>, SessionsError> {
        let service = self.service()?;
        // The hold comes before the view, so the session does not count down while the view reads.
        let attachment = service.hold(id).await.map_err(ResponseError::from)?;
        let page = EventPage::Before {
            before: None,
            limit: tail,
        };
        let view = service.view(id, page, Audience::Plugin, sink).await;
        Ok(Box::new((attachment, view.map_err(ResponseError::from)?)))
    }

    fn watch_facts(&self, sink: FactSink) -> Box<dyn Any> {
        match self.service() {
            Ok(service) => Box::new(service.watch_facts(sink)),
            // After the shutdown, no session opens, so the watch gets nothing.
            Err(_) => Box::new(()),
        }
    }

    async fn notify_model(&self, id: SessionId, input: Input) -> Result<InputId, SessionsError> {
        Ok(self.service()?.input(id, input).await.map_err(ResponseError::from)?)
    }

    async fn wait_for_login(&self, id: LoginId) -> Result<LoginOutcome, SessionsError> {
        let end = self
            .login_ends
            .borrow_mut()
            .remove(&id)
            .ok_or_else(|| ResponseError::from(AppError::NoLogin(id)))?;
        Ok(end
            .await
            .map_err(|error| ResponseError::from(AppError::Internal(format!("the login task failed: {error}"))))?)
    }
}
