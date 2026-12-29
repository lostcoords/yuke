//! The client of the terminal interface on the server of another process: the connection of `yuke --connect`.

use yuke_js::{Sessions, ViewEvent};
use yuke_protocol::{
    ClientNotification, ClientRequest, EmptyParams, InputParams, LiveUpdate, ModelUpdate, PluginLoad,
    ServerNotification, SessionParams, SessionUpdate,
};

use super::*;
use crate::rpc::client::Client as LocalClient;
use crate::rpc::remote::{Connection, Remote};

/// Keeps what the connection gives its host.
#[derive(Default)]
struct Host {
    notices: RefCell<Vec<String>>,
    reloads: Cell<usize>,
}

impl Observer for Host {
    fn notify(&self, notification: ServerNotification) {
        match notification {
            ServerNotification::Notice(notice) => self.notices.borrow_mut().push(notice.text),
            ServerNotification::ProfileReloaded(_) => self.reloads.set(self.reloads.get() + 1),
            _ => {}
        }
    }
}

/// A client on `listening`, as a second yuke has it.
async fn joined(listening: &Listening) -> (Rc<LocalClient>, Remote, Rc<Host>) {
    let host = Rc::new(Host::default());
    let connection = Connection::open(&listening.path).await.unwrap();
    let (end, remote) = connection.start(Rc::clone(&host) as Rc<dyn Observer>);
    (LocalClient::start(end), remote, host)
}

/// The events of a view of `session`.
async fn view(client: &LocalClient, session: SessionId) -> (Box<dyn std::any::Any>, Rc<RefCell<Vec<ViewEvent>>>) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&events);
    let handle = client
        .open(session, 100, Rc::new(move |event| kept.borrow_mut().push(event)))
        .await
        .unwrap();
    (handle, events)
}

/// The answer text of `updates`.
fn text_of(updates: &[SessionUpdate]) -> String {
    let texts = updates.iter().filter_map(|update| match update {
        SessionUpdate::Live(LiveUpdate::Model(update)) => match &update.event {
            ModelUpdate::TextDelta(delta) => Some(delta.text.as_str()),
            _ => None,
        },
        _ => None,
    });
    texts.collect()
}

#[tokio::test(flavor = "local")]
async fn a_client_that_joins_during_an_answer_sees_its_text_and_its_cancel_reaches_the_turn() {
    let place = Place::new("rpc", "a_client_that_joins_during_an_answer");
    // The start of an answer without its end.
    let whole = text_reply("Hello from the turn");
    let start = whole
        .find("content_block_stop")
        .map(|at| whole[..at].rfind("\n\n").unwrap() + 2);
    let transport = ScriptedTransport::new([]).then_stall(whole[..start.unwrap()].to_owned());
    let listening = Listening::start(&place, Box::new(transport));
    let mut first = connected(&listening).await;
    let session = first.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    first.request("session/input", input_params(&session, "go")).await;
    first
        .until(|message| message["params"]["update"]["event"]["kind"] == "textDelta")
        .await;

    let (second, remote, _host) = joined(&listening).await;
    let id: SessionId = serde_json::from_value(session.clone()).unwrap();
    let (_handle, events) = view(&second, id).await;
    let shown = match events.borrow().first() {
        Some(ViewEvent::Snapshot(snapshot)) => text_of(&snapshot.updates),
        other => panic!("{other:?}"),
    };
    second.notify(ClientNotification::Cancel(SessionParams { session_id: id }));
    first.until(is_idle).await;

    assert_eq!(shown, "Hello from the turn");
    drop(remote);
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn the_host_of_a_connection_hears_a_reload_and_reads_the_plugins_of_the_server() {
    let place = Place::new("rpc", "the_host_of_a_connection");
    place.plugin("good", "export function apply() {}");
    place.plugin("bad", "export function apply() { throw new Error('no'); }");
    std::fs::write(
        place.paths.config.join("config.json"),
        r#"{ "plugins": ["good", "bad"] }"#,
    )
    .unwrap();
    let listening = Listening::start(&place, Box::new(ScriptedTransport::default()));
    let (client, remote, host) = joined(&listening).await;

    client.reload_profile().await.unwrap();
    let listed = remote.list_plugins().await.unwrap();

    let loads: Vec<bool> = listed
        .plugins
        .iter()
        .map(|plugin| matches!(plugin.load, PluginLoad::Loaded { .. }))
        .collect();
    assert_eq!((loads, host.reloads.get()), (vec![true, false], 1));
    assert!(
        host.notices
            .borrow()
            .iter()
            .any(|text| text.contains("Plugin bad did not load")),
        "{:?}",
        host.notices
    );
    drop((client, remote));
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn the_end_of_the_server_ends_the_connection_and_fails_each_request() {
    let place = Place::new("rpc", "the_end_of_the_server");
    let listening = Listening::start(&place, Box::new(ScriptedTransport::default()));
    let path = listening.path.clone();
    let (client, remote, _host) = joined(&listening).await;

    listening.stop().await;
    let ended = tokio::time::timeout(Duration::from_secs(5), remote.ended())
        .await
        .unwrap();

    assert!(
        ended.starts_with(&format!("the server at {} ended", path.display())),
        "{ended}"
    );
    let listed = client.request(ClientRequest::ListPlugins(EmptyParams {}));
    assert!(listed.await.is_err() && remote.list_plugins().await.is_err());
    tokio::time::timeout(Duration::from_secs(5), async {
        drop(client);
        remote.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "local")]
async fn the_last_message_of_a_client_reaches_the_server_before_the_end_of_the_connection() {
    let place = Place::new("rpc", "the_last_message_of_a_client");
    let transport = ScriptedTransport::new([text_reply("done")]);
    let listening = Listening::start(&place, Box::new(transport.clone()));
    let mut first = connected(&listening).await;
    let session = first.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    let (second, remote, _host) = joined(&listening).await;

    let input = Input::new(
        InputSource::User,
        InputKind::Message,
        vec![yuke_ai::Block::user_text("the last words")],
    )
    .unwrap();
    let id: SessionId = serde_json::from_value(session).unwrap();
    let call = ClientRequest::Input(InputParams {
        session_id: id,
        content: input.content().to_vec(),
        model_content: (input.model_content() != input.content()).then(|| input.model_content().to_vec()),
    });
    // The quit comes before the answer of the request.
    tokio::select! {
        biased;
        _ = second.request(call) => panic!("the answer came"),
        () = std::future::ready(()) => {}
    }
    drop(second);
    remote.finish().await;

    first.until(is_idle).await;
    assert!(transport.requests()[0].contains("the last words"));
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_server_of_another_version_and_a_missing_server_are_errors_with_the_next_step() {
    let path = socket_path();
    let missing = Connection::open(&path).await.err().unwrap();
    assert!(missing.contains("yuke --rpc --listen unix://"), "{missing}");
    let spaced = Connection::open(Path::new("/no such folder/y's.sock"))
        .await
        .err()
        .unwrap();
    assert!(
        spaced.ends_with(r"yuke --rpc --listen 'unix:///no such folder/y'\''s.sock'"),
        "{spaced}"
    );

    let listener = UnixListener::bind(&path).unwrap();
    let server = tokio::task::spawn_local(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (input, mut output) = stream.into_split();
        let line = BufReader::new(input).lines().next_line().await.unwrap().unwrap();
        let id = serde_json::from_str::<Value>(&line).unwrap()["id"].clone();
        let answer = json!({ "jsonrpc": "2.0", "id": id, "result": {
            "protocolVersion": 1, "agentInfo": { "name": "yuke", "version": "0.0.1" }, "instanceId": InstanceId::generate()
        } });
        output.write_all(format!("{answer}\n").as_bytes()).await.unwrap();
    });
    let other = Connection::open(&path).await.err().unwrap();
    server.await.unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(other.contains("it runs yuke 0.0.1"), "{other}");
}

#[tokio::test(flavor = "local")]
async fn a_resume_of_an_unknown_session_tells_its_id_and_not_the_error_of_the_server() {
    let place = Place::new("rpc", "resume_unknown");
    let listening = Listening::start(&place, Box::new(ScriptedTransport::default()));
    let unknown = SessionId::generate();
    let mut connection = Connection::open(&listening.path).await.unwrap();

    let checked = connection.check_session(unknown).await;

    assert_eq!(checked, Err(format!("no session has the id {unknown}")));
    drop(connection);
    listening.stop().await;
}
