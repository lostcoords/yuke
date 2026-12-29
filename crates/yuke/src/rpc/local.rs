//! The server for a client in this process, such as the terminal interface. It is the server of `yuke --rpc` with a queue
//! in place of the stream.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use yuke_protocol::InstanceId;

use super::hub::{ClientId, Hub};
use super::wire::Writer;
use super::{ClientEnd, Connection, InFlight, Lanes, Running, Server, Source, read};
use crate::app::{App, Observer};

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

impl LocalTasks {
    /// Wait for the last requests of the client, which has gone.
    pub(crate) async fn finish(mut self) {
        // A reader that panicked has no request that runs.
        _ = (&mut self.reader).await;
    }
}

impl Drop for LocalTasks {
    fn drop(&mut self) {
        // The reader owns the requests that run.
        self.reader.abort();
        // A client in this process has no task that writes.
        _ = self.hub.remove(self.client);
    }
}

/// The end of a client, and its server. `host` gets each notification of the server too.
pub(crate) fn local(host: Rc<dyn Observer>) -> (ClientEnd, LocalServer) {
    let (to_server, requests) = mpsc::unbounded_channel();
    let (to_client, messages) = mpsc::unbounded_channel();
    let hub = Hub::new(Some(host));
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
    /// The observer of the app.
    pub(crate) fn observer(&self) -> Rc<dyn Observer> {
        Rc::clone(&self.hub) as Rc<dyn Observer>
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
                let client = read(self.connection, server, tasks, Some(Duration::ZERO)).await;
                // The client dropped, and nothing reads its last messages.
                _ = hub.remove(client);
            }),
        }
    }
}
