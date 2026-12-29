//! The transports: stdio, the socket and its clients, and the writer of the output.

use super::*;
use crate::rpc::wire::ServerMessage;
use tokio::io::AsyncReadExt;
use yuke_protocol::{
    LiveUpdate, NoticeLevel, NoticeParams, ServerNotification, SessionState, SessionUpdate, StateUpdate,
};

#[tokio::test(flavor = "local")]
async fn a_client_that_stops_reading_cannot_hold_the_server_after_its_input_ends() {
    let place = Place::new(
        "rpc",
        "a_client_that_stops_reading_cannot_hold_the_server_after_its_input_ends",
    );
    let (mut input, server_input) = tokio::io::duplex(1 << 16);
    // The client keeps its end of the output and never reads it, so the small pipe fills.
    let (server_output, _unread) = tokio::io::duplex(1 << 10);
    let machine = place.machine(Box::new(with_key), Box::new(ScriptedTransport::default()));
    let server = tokio::task::spawn_local(serve(
        machine,
        Duration::from_millis(100),
        Clients::One(Stream::new(server_input, server_output)),
        std::future::pending(),
    ));
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "clientInfo": { "name": "test", "version": "1" }
    } });
    for _ in 0..200 {
        input.write_all(format!("{request}\n").as_bytes()).await.unwrap();
    }

    drop(input);
    let ended = tokio::time::timeout(Duration::from_secs(5), server).await;

    ended.expect("the server still waits for the client").unwrap().unwrap();
}

#[tokio::test(flavor = "local")]
async fn a_server_that_ends_without_its_shutdown_still_stops_its_turns() {
    let place = Place::new("rpc", "a_server_that_ends_without_its_shutdown_still_stops_its_turns");
    let mut client = Client::initialized(&place, Box::new(Stalled)).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    client.request("session/input", input_params(&session, "hi")).await;
    client
        .until(|message| message["params"]["update"]["state"] == "running")
        .await;

    client.server.as_ref().unwrap().abort();
    // Each running task holds the output open, so its end shows that the stalled turn stopped.
    let drained = tokio::time::timeout(Duration::from_secs(5), async {
        while client.output.next_line().await.is_ok_and(|line| line.is_some()) {}
    })
    .await;

    assert!(drained.is_ok(), "a turn still runs after the server ended");
}

#[tokio::test(flavor = "local")]
async fn a_turn_outlives_its_socket_client_and_the_next_client_takes_it_over() {
    let place = Place::new("rpc", "turn_outlives_client");
    let listening = Listening::start(&place, Box::new(Stalled));
    let mut first = listening.client().await;
    let first_instance = first.initialize().await["instanceId"].clone();
    let session = first.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    first.request("session/input", input_params(&session, "hi")).await;
    first
        .until(|message| message["params"]["update"]["state"] == "running")
        .await;

    drop(first);
    let mut second = listening.client().await;
    let second_instance = second.initialize().await["instanceId"].clone();
    let loaded = second.load(&session, all_events()).await;
    second.notify("session/cancel", json!({ "sessionId": session })).await;
    let ended = second.until(is_idle).await;

    // A missing id would pass the equality as null.
    assert!(first_instance.is_string(), "{first_instance}");
    assert_eq!(second_instance, first_instance);
    assert_eq!(loaded.state, "running");
    assert!(
        ended
            .iter()
            .any(|message| message["params"]["update"]["kind"] == "commit"),
        "{ended:?}"
    );
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_socket_server_outlives_its_clients_and_its_shutdown_ends_the_turns_then_the_connection() {
    let place = Place::new("rpc", "socket_shutdown");
    let listening = Listening::start(&place, Box::new(Stalled));
    let mut first = listening.client().await;
    first.initialize().await;
    first.end().await;
    let mut second = listening.client().await;
    second.initialize().await;
    let session = second.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    second.request("session/input", input_params(&session, "hi")).await;
    second
        .until(|message| message["params"]["update"]["state"] == "running")
        .await;
    let path = listening.path.clone();

    listening.stop().await;
    let ended = second.until(is_idle).await;

    assert!(
        ended
            .iter()
            .any(|message| message["params"]["update"]["kind"] == "commit"),
        "{ended:?}"
    );
    second.expect_closed().await;
    assert!(!path.exists());
}

#[tokio::test(flavor = "local")]
async fn a_bind_replaces_a_stale_socket_and_refuses_a_held_lock_and_a_file_that_is_no_socket() {
    let stale = socket_path();
    // The standard listener leaves its socket file when it drops, as a server that ends without its shutdown does.
    drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
    let regular = socket_path();
    std::fs::write(&regular, "kept").unwrap();

    let replaced = Socket::bind(&stale);
    let held = Socket::bind(&stale);
    let not_socket = Socket::bind(&regular);

    assert!(replaced.is_ok(), "{:?}", replaced.as_ref().err());
    let mode = std::fs::metadata(&stale).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert!(held.err().unwrap().ends_with("another server listens on the socket"));
    assert!(not_socket.err().unwrap().ends_with("the file is no socket"));
    assert_eq!(std::fs::read_to_string(&regular).unwrap(), "kept");
    drop(replaced);
    assert!(!stale.exists());
    // The drop frees the lock, so the next server binds. A process that another test starts holds a copy of the lock
    // file until its `exec`, so the lock can outlive the drop for a moment.
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while let Err(error) = Socket::bind(&stale) {
        assert!(std::time::Instant::now() < end, "{error}");
        std::thread::sleep(Duration::from_millis(5));
    }
    for file in [
        stale.with_added_extension("lock"),
        regular.with_added_extension("lock"),
        regular,
    ] {
        std::fs::remove_file(file).unwrap();
    }
}

#[tokio::test(flavor = "local")]
async fn a_refused_bind_opens_no_connection_to_the_running_server() {
    let path = socket_path();
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let lock = File::create(path.with_added_extension("lock")).unwrap();
    lock.try_lock().unwrap();

    let refused = Socket::bind(&path);

    assert!(refused.is_err());
    // A connection would be a client of the server.
    assert_eq!(listener.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    for file in [path.with_added_extension("lock"), path] {
        std::fs::remove_file(file).unwrap();
    }
}

#[tokio::test(flavor = "local")]
async fn connect_bridges_the_socket_until_the_end_of_its_input() {
    let place = Place::new("rpc", "connect_bridges");
    let listening = Listening::start(&place, Box::new(ScriptedTransport::default()));
    let (input, bridge_input) = tokio::io::duplex(1 << 16);
    let (bridge_output, output) = tokio::io::duplex(1 << 16);
    let path = listening.path.clone();
    let bridge = tokio::spawn(async move { connect(&path, bridge_input, bridge_output).await });
    let mut client = Client::new(input, output);

    let initialized = client.initialize().await;
    // The end of the input ends the connection, and so the bridge.
    client.end().await;
    let bridged = tokio::time::timeout(Duration::from_secs(10), bridge).await;

    assert_eq!(initialized["agentInfo"]["name"], "yuke");
    bridged.expect("the bridge did not end").unwrap().unwrap();
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_shutdown_ends_a_stdio_server_while_its_input_stays_open() {
    let place = Place::new("rpc", "stdio_shutdown");
    let (_input, server_input) = tokio::io::duplex(1 << 16);
    let (server_output, _output) = tokio::io::duplex(1 << 16);
    let shutdown = CancellationToken::new();
    let server = tokio::task::spawn_local(serve(
        place.machine(Box::new(with_key), Box::new(ScriptedTransport::default())),
        Duration::from_secs(10),
        Clients::One(Stream::new(server_input, server_output)),
        shutdown.clone().cancelled_owned(),
    ));

    shutdown.cancel();
    let served = tokio::time::timeout(Duration::from_secs(10), server).await;

    served.expect("the server did not end").unwrap().unwrap();
}

/// The JSON of each line that a writer sends for `messages`, which all wait before the first write.
async fn written(messages: impl IntoIterator<Item = ServerMessage>) -> Vec<Value> {
    let (output, mut client) = tokio::io::duplex(1 << 10);
    let (writer, task) = Writer::start(output);
    for message in messages {
        writer.send(message);
    }
    drop(writer);
    let mut text = String::new();
    client.read_to_string(&mut text).await.unwrap();
    task.await.unwrap();
    text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

fn running() -> SessionUpdate {
    SessionUpdate::Live(LiveUpdate::State(StateUpdate {
        state: SessionState::Running,
        started_at: None,
    }))
}

#[tokio::test(flavor = "local")]
async fn a_snapshot_far_above_the_queue_limit_reaches_the_client_whole_and_in_order() {
    let session = SessionId::generate();
    let notice = |text: &str| {
        ServerMessage::Notification(ServerNotification::Notice(NoticeParams {
            session_id: None,
            level: NoticeLevel::Info,
            source: "test".to_owned(),
            text: text.to_owned(),
        }))
    };

    let lines = written([
        notice("before"),
        ServerMessage::Snapshot(session, vec![running(); 20_000]),
        notice("after"),
    ])
    .await;

    assert_eq!(lines.len(), 20_002);
    assert_eq!(lines[0]["params"]["text"], "before");
    let update = json!({ "sessionId": session, "update": { "kind": "state", "state": "running" } });
    assert!(lines[1..=20_000].iter().all(|line| line["params"] == update));
    assert_eq!(lines[20_001]["params"]["text"], "after");
}

#[tokio::test(flavor = "local")]
async fn a_request_that_ends_without_an_answer_answers_an_error() {
    let (output, mut client) = tokio::io::duplex(1 << 10);
    let (writer, task) = Writer::start(output);
    let reply = Reply::new(&writer, RequestId::Number(7));
    drop(writer);

    let request = tokio::task::spawn_local(async move {
        let _reply = reply;
        panic!("a bug of a request");
    });
    let panicked = request.await.unwrap_err().is_panic();
    let mut text = String::new();
    client.read_to_string(&mut text).await.unwrap();
    task.await.unwrap();

    let answer: Value = serde_json::from_str(&text).unwrap();
    assert!(panicked);
    assert_eq!(answer["id"], 7);
    assert_eq!(answer["error"]["code"], json!(ResponseError::INTERNAL_ERROR));
}

#[tokio::test(flavor = "local")]
async fn a_client_that_ends_its_input_still_gets_its_answers() {
    let place = Place::new("rpc", "a_client_that_ends_its_input_still_gets_its_answers");
    let session = saved_session(&place, "minimax", "MiniMax-M3").await;
    let listening = Listening::start(&place, Box::new(ScriptedTransport::default()));
    let stream = UnixStream::connect(&listening.path).await.unwrap();
    let (mut output, mut input) = stream.into_split();

    let initialize = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "clientInfo": { "name": "test", "version": "1" }
    } });
    let load = json!({ "jsonrpc": "2.0", "id": 2, "method": "session/load", "params": {
        "sessionId": session, "history": all_events()
    } });
    input
        .write_all(format!("{initialize}\n{load}\n").as_bytes())
        .await
        .unwrap();
    input.shutdown().await.unwrap();
    let mut text = String::new();
    tokio::time::timeout(Duration::from_secs(10), output.read_to_string(&mut text))
        .await
        .expect("the server kept the connection")
        .unwrap();

    let messages: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let labels: Vec<String> = messages.iter().skip(1).filter_map(label).collect();
    assert_eq!(
        labels,
        [
            "opened",
            "live settings",
            "settings",
            "state idle",
            "inputAccepted",
            "loaded",
            "response"
        ]
    );
    assert_eq!(messages.last().unwrap()["result"], json!({}));
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_shutdown_starts_no_request_that_still_waits_for_its_turn() {
    let place = Place::new("rpc", "a_shutdown_starts_no_request_that_still_waits");
    // The first close waits for the file `go` in the cleanup of the plugin.
    place.plugin(
        "slow",
        "import { stat } from 'yuke:fs';
         export function session(s) {
           return async () => {
             s.notify('info', 'closing');
             while (!(await stat(`${s.folder}/go`).then(() => true, () => false))) {
               await new Promise((done) => setTimeout(done, 5));
             }
           };
         }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["slow"] }"#).unwrap();
    let listening = Listening::start(&place, Box::new(ScriptedTransport::default()));
    let mut client = listening.client().await;
    client.initialize().await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    let close = client.request("session/close", json!({ "sessionId": session })).await;
    let rename = client
        .request("session/rename", json!({ "sessionId": session, "title": "late" }))
        .await;
    client.until(|message| message["params"]["text"] == "closing").await;

    listening.shutdown.cancel();
    // A request that the server refuses shows that the shutdown started.
    while client.call("session/list", json!({})).await.is_ok() {}
    std::fs::write(place.work.join("go"), "").unwrap();
    let mut messages = client.until(|message| is_response(message, close)).await;
    if !messages.iter().any(|message| is_response(message, rename)) {
        messages.extend(client.until(|message| is_response(message, rename)).await);
    }

    let answer = |id| messages.iter().find(|message| is_response(message, id)).unwrap();
    assert_eq!(answer(close)["result"], json!({}));
    assert_eq!(answer(rename)["error"]["code"], json!(ResponseError::STOPPING));
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_shutdown_ends_a_plugin_load_that_hangs_and_the_cleanups_run() {
    let place = Place::new("rpc", "shutdown_during_load");
    place.hanging_plugins();
    place.use_plugins(&["older", "stuck"]);
    let listening = Listening::start(&place, Box::new(ScriptedTransport::default()));
    place.until_written("loading").await;

    listening.stop().await;

    assert!(place.work.join("cleaned").exists());
}

#[tokio::test(flavor = "local")]
async fn the_end_of_stdin_ends_a_plugin_load_that_hangs_and_each_request_gets_an_error() {
    let place = Place::new("rpc", "input_end_during_load");
    place.hanging_plugins();
    place.use_plugins(&["older", "stuck"]);
    let mut client = Client::start_draining(&place, Duration::from_millis(100));
    place.until_written("loading").await;
    let params = json!({ "protocolVersion": 1, "clientInfo": { "name": "test", "version": "1" } });
    let initialize = client.request("initialize", params).await;
    let list = client.request("session/list", json!({})).await;

    client.input = Box::new(tokio::io::sink());
    let mut codes = BTreeMap::new();
    while codes.len() < 2 {
        let message = client.next().await;
        if message.get("method").is_none() {
            codes.insert(message["id"].as_i64().unwrap(), message["error"]["code"].clone());
        }
    }
    client.end().await;

    let stopping = json!(ResponseError::STOPPING);
    assert_eq!(
        codes,
        BTreeMap::from([(initialize, stopping.clone()), (list, stopping)])
    );
    assert!(place.work.join("cleaned").exists());
}

/// Write the plugin `slow`. Its load writes the file `loading` of the work folder, and waits for the file `go` there.
fn slow_plugin(place: &Place) {
    place.plugin(
        "slow",
        &format!(
            "import {{ stat, writeTextFile }} from 'yuke:fs';
             export async function apply() {{
               await writeTextFile('{work}/loading', '');
               while (!(await stat('{work}/go').then(() => true, () => false))) {{
                 await new Promise((done) => setTimeout(done, 5));
               }}
             }}",
            work = place.work.display()
        ),
    );
}

#[tokio::test(flavor = "local")]
async fn a_client_that_ends_stdin_during_the_plugin_load_still_gets_its_answers() {
    let place = Place::new("rpc", "answers_after_load");
    slow_plugin(&place);
    place.use_plugins(&["slow"]);
    let mut client = Client::start(&place, Box::new(ScriptedTransport::default()));
    place.until_written("loading").await;
    let params = json!({ "protocolVersion": 1, "clientInfo": { "name": "test", "version": "1" } });
    client.request("initialize", params).await;
    let list = client.request("session/list", json!({})).await;

    client.input = Box::new(tokio::io::sink());
    // The server reads the end of the input before the load ends.
    tokio::time::sleep(Duration::from_millis(100)).await;
    std::fs::write(place.work.join("go"), "").unwrap();
    let answer = client.until(|message| is_response(message, list)).await.pop().unwrap();
    client.end().await;

    assert!(answer["result"]["sessions"].is_array(), "{answer}");
}

/// A plugin whose `session` writes a file with the id of the session to the work folder of `place` and never ends.
fn hanging_session(place: &Place) -> String {
    format!(
        "import {{ writeTextFile }} from 'yuke:fs';
         export async function session(s) {{
           await writeTextFile('{}/' + s.sessionId, '');
           await new Promise(() => {{}});
         }}",
        place.work.display()
    )
}

#[tokio::test(flavor = "local")]
async fn the_shutdown_gives_the_plugins_of_all_sessions_one_limit_together() {
    let place = Place::new("rpc", "shutdown_with_hanging_sessions");
    place.hanging_plugins();
    place.plugin("stuck", &hanging_session(&place));
    place.use_plugins(&["older", "stuck"]);
    let listening = Listening::start(&place, Box::new(Stalled));
    let mut client = connected(&listening).await;
    for _ in 0..3 {
        let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
        place.until_written(session.as_str().unwrap()).await;
        // The first turn waits for the plugins of the session.
        client.request("session/input", input_params(&session, "hi")).await;
        client
            .until(|message| message["params"]["update"]["state"] == "running")
            .await;
    }

    // Each plugin has five seconds, and the stop has ten.
    listening.stop().await;

    assert!(place.work.join("cleaned").exists());
}

#[tokio::test(flavor = "local")]
async fn a_socket_client_that_comes_during_the_plugin_load_gets_its_answers_after_the_load() {
    let place = Place::new("rpc", "socket_client_during_load");
    slow_plugin(&place);
    place.use_plugins(&["slow"]);
    let listening = Listening::start(&place, Box::new(ScriptedTransport::default()));
    place.until_written("loading").await;
    let mut client = listening.client().await;
    let params = json!({ "protocolVersion": 1, "clientInfo": { "name": "test", "version": "1" } });
    client.request("initialize", params).await;
    let list = client.request("plugin/list", json!({})).await;

    let early = tokio::time::timeout(Duration::from_millis(100), client.output.next_line()).await;
    std::fs::write(place.work.join("go"), "").unwrap();
    let answer = client.until(|message| is_response(message, list)).await.pop().unwrap();
    listening.stop().await;

    assert!(early.is_err(), "{early:?}");
    assert_eq!(answer["result"]["plugins"][0]["load"]["kind"], "loaded", "{answer}");
}

#[tokio::test(flavor = "local")]
async fn the_requests_that_come_during_the_plugin_load_get_their_answers_in_their_order() {
    let place = Place::new("rpc", "order_after_load");
    slow_plugin(&place);
    place.use_plugins(&["slow"]);
    let mut client = Client::start(&place, Box::new(ScriptedTransport::default()));
    place.until_written("loading").await;
    let params = json!({ "protocolVersion": 1, "clientInfo": { "name": "test", "version": "1" } });
    let mut sent = vec![client.request("initialize", params).await];
    for _ in 0..8 {
        // The server answers it at once, so only the wait for the load can change the order.
        sent.push(client.request("extension/serve", json!({ "extensions": [] })).await);
    }

    std::fs::write(place.work.join("go"), "").unwrap();
    let last = *sent.last().unwrap();
    let messages = client.until(|message| is_response(message, last)).await;
    let answered = messages.iter().filter(|message| message.get("method").is_none());
    let answers: Vec<i64> = answered.map(|message| message["id"].as_i64().unwrap()).collect();
    client.end().await;

    assert_eq!(answers, sent);
}

#[tokio::test(flavor = "local")]
async fn a_cancel_of_a_plugin_request_gets_its_answer_during_a_load_that_hangs() {
    let place = Place::new("rpc", "cancel_during_load");
    slow_plugin(&place);
    place.use_plugins(&["slow"]);
    let mut client = Client::start(&place, Box::new(ScriptedTransport::default()));
    place.until_written("loading").await;
    let params = json!({ "protocolVersion": 1, "clientInfo": { "name": "test", "version": "1" } });
    client.request("initialize", params).await;
    let sync = client.request("plugin/sync", json!({})).await;

    client.notify("request/cancel", json!({ "requestId": sync })).await;
    let answer = client.until(|message| is_response(message, sync)).await.pop().unwrap();
    std::fs::write(place.work.join("go"), "").unwrap();
    client.end().await;

    assert_eq!(answer["error"]["code"], ResponseError::REQUEST_CANCELLED, "{answer}");
}
