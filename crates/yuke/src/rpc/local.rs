//! The server for a client in this process, such as the terminal interface. It is the server of `yuke --rpc` with a queue
//! in place of the stream.

use std::cell::Cell;
use std::rc::Rc;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use yuke_protocol::{
    ExtensionEventParams, ExtensionRequestParams, InstanceId, LoginFinishedParams, McpLoginFinishedParams,
    NoticeParams, SessionId,
};

pub(crate) use super::client::{Client, ClientEnd};
use super::hub::{ClientId, Hub};
use super::wire::Writer;
use super::{Connection, InFlight, Lanes, Running, Server, Source, read};
use crate::app::{Answer, App, Observer};

/// The server before its app starts. The requests of the client wait for [`LocalServer::start`].
pub(crate) struct LocalServer {
    hub: Rc<Hub>,
    connection: Connection,
}

/// The running server. Its drop disconnects the client, and ends its requests.
pub(crate) struct LocalTasks {
    hub: Rc<Hub>,
    client: ClientId,
    reader: JoinHandle<()>,
}

impl Drop for LocalTasks {
    fn drop(&mut self) {
        // The reader owns the requests that run.
        self.reader.abort();
        // A client in this process has no task that writes.
        _ = self.hub.remove(self.client);
    }
}

/// The end of a client, and its server.
pub(crate) fn local() -> (ClientEnd, LocalServer) {
    let (to_server, requests) = mpsc::unbounded_channel();
    let (to_client, messages) = mpsc::unbounded_channel();
    let hub = Hub::new();
    let writer = Writer::Local(to_client);
    let connection = Connection {
        client: hub.connect(writer.clone(), None, true),
        source: Source::Local(requests),
        writer,
        lanes: Lanes::default(),
        in_flight: InFlight::default(),
        calls: Rc::default(),
        initialized: true,
    };
    let client = ClientEnd {
        server: to_server,
        messages,
    };
    (client, LocalServer { hub, connection })
}

impl LocalServer {
    /// The observer of the app. The client gets what each client gets, and `host` gets the notices and the events too.
    pub(crate) fn observer(&self, host: Rc<dyn Observer>) -> Rc<dyn Observer> {
        Rc::new(Shared {
            hub: Rc::clone(&self.hub),
            host,
        })
    }

    /// Answer the requests of the client with `app`.
    pub(crate) fn start(self, app: &Rc<App>) -> LocalTasks {
        self.hub.set_sessions(app.sessions());
        let server = Rc::new(Server {
            sessions: Rc::clone(app.sessions()),
            shared: Rc::clone(app.shared()),
            app: Rc::clone(app),
            hub: Rc::clone(&self.hub),
            instance_id: InstanceId::generate(),
            stopping: Cell::new(false),
            // The interface shows its sessions during the load, and a turn waits for the plugins itself.
            waits_for_load: false,
        });
        let (hub, tasks) = (Rc::clone(&self.hub), Rc::new(Running::default()));
        LocalTasks {
            hub: self.hub,
            client: self.connection.client,
            reader: tokio::task::spawn_local(async move {
                let client = read(self.connection, server, tasks, None).await;
                // The client dropped, and nothing reads its last messages.
                _ = hub.remove(client);
            }),
        }
    }
}

/// Tells the client and the host of the client what the app tells.
struct Shared {
    hub: Rc<Hub>,
    host: Rc<dyn Observer>,
}

impl Observer for Shared {
    fn notice(&self, notice: NoticeParams) {
        // The host shows each notice, so one that the client does not get is not lost.
        self.hub.tell(notice.clone());
        self.host.notice(notice);
    }

    fn event(&self, event: ExtensionEventParams) {
        self.hub.event(event.clone());
        self.host.event(event);
    }

    fn login_finished(&self, params: LoginFinishedParams) {
        self.hub.login_finished(params);
    }

    fn mcp_login_finished(&self, params: McpLoginFinishedParams) {
        self.hub.mcp_login_finished(params);
    }

    fn catalog_changed(&self) {
        self.hub.catalog_changed();
    }

    fn profile_reloaded(&self) {
        self.hub.profile_reloaded();
    }

    fn session_opened(&self, session: SessionId, parent: Option<SessionId>) {
        self.hub.session_opened(session, parent);
    }

    fn request(&self, params: ExtensionRequestParams) -> Option<(i64, oneshot::Receiver<Answer>)> {
        self.hub.request(params)
    }

    fn cancel_request(&self, id: i64) {
        self.hub.cancel_request(id);
    }
}
