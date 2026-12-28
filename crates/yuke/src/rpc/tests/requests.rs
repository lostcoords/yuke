//! The requests of plugins to the client: an answer, an error, a cancel, a session close, and a new client.

use super::*;

/// A plugin `boarhat` whose tool `read_session` sends `session.read` and answers with the title of the result, or with the
/// failure.
const READER: &str = "import { ClientRequestError } from 'yuke:plugins';
   export function session(s) {
     s.tools.add({
       name: 'read_session', description: 'Read a session.', concurrency: 'serial',
       inputSchema: { type: 'object', properties: {} },
       async execute(_args, { signal }) {
         try {
           const found = await s.sendClientRequest('session.read', { id: 'S-42' }, { signal });
           return `title: ${found.title}`;
         } catch (error) {
           if (error instanceof ClientRequestError) return `refused ${error.code} ${error.message} ${error.data.reason}`;
           return `failed ${error.name}: ${error.message}`;
         }
       },
     });
   }";

/// A client with the plugin of `source` as `boarhat`, a model that calls `read_session` once, and a session.
async fn reader(name: &str, source: &str) -> (ScriptedTransport, Client, Value) {
    let place = Place::new("rpc", name);
    place.plugin("boarhat", source);
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["boarhat"] }"#).unwrap();
    let transport = ScriptedTransport::new([tool_reply(&[("c1", "read_session", "{}")]), text_reply("done")]);
    let mut client = Client::start(&place, Box::new(transport.clone()));
    client.initialize().await;
    client.serve(&["boarhat"]).await.unwrap();
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    (transport, client, session)
}

fn is_request(message: &Value) -> bool {
    message["method"] == "extension/request"
}

#[tokio::test(flavor = "local")]
async fn a_client_answer_becomes_the_tool_result_of_a_plugin_request() {
    let (transport, mut client, session) =
        reader("a_client_answer_becomes_the_tool_result_of_a_plugin_request", READER).await;

    client
        .request("session/input", input_params(&session, "read S-42"))
        .await;
    let request = client.until(is_request).await.pop().unwrap();
    let answer = json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "title": "fix the login" } });
    client.write(&answer.to_string()).await;
    let after = client.until(is_idle).await;

    assert_eq!(
        request["params"],
        json!({ "sessionId": session, "extension": "boarhat", "request": "session.read", "data": { "id": "S-42" } })
    );
    // An answer gets no response.
    assert!(after.iter().all(|message| message.get("error").is_none()), "{after:?}");
    assert!(
        transport.requests()[1].contains("title: fix the login"),
        "{}",
        transport.requests()[1]
    );
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_client_error_rejects_the_plugin_request_with_its_code_and_data() {
    let (transport, mut client, session) = reader(
        "a_client_error_rejects_the_plugin_request_with_its_code_and_data",
        READER,
    )
    .await;

    client
        .request("session/input", input_params(&session, "read S-42"))
        .await;
    let request = client.until(is_request).await.pop().unwrap();
    let error = json!({ "code": -32001, "message": "no such session", "data": { "reason": "deleted" } });
    client
        .write(&json!({ "jsonrpc": "2.0", "id": request["id"], "error": error }).to_string())
        .await;
    client.until(is_idle).await;

    assert!(
        transport.requests()[1].contains("refused -32001 no such session deleted"),
        "{}",
        transport.requests()[1]
    );
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_cancelled_plugin_request_sends_a_cancel_and_drops_the_late_answer() {
    let (transport, mut client, session) = reader(
        "a_cancelled_plugin_request_sends_a_cancel_and_drops_the_late_answer",
        READER,
    )
    .await;

    client
        .request("session/input", input_params(&session, "read S-42"))
        .await;
    let request = client.until(is_request).await.pop().unwrap();
    client.notify("session/cancel", json!({ "sessionId": session })).await;
    let mut ended = client.until(is_idle).await;
    if !ended.iter().any(|message| message["method"] == "extension/cancel") {
        ended.extend(client.until(|message| message["method"] == "extension/cancel").await);
    }
    let late = json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "title": "too late" } });
    client.write(&late.to_string()).await;
    let id = client.request("job/list", json!({ "sessionId": session })).await;
    let after = client.until(|message| is_response(message, id)).await;

    let cancels: Vec<&Value> = ended
        .iter()
        .filter(|message| message["method"] == "extension/cancel")
        .collect();
    assert_eq!(cancels.len(), 1, "{ended:?}");
    assert_eq!(cancels[0]["params"], json!({ "requestId": request["id"] }));
    assert_eq!(after.len(), 1, "{after:?}");
    assert_eq!(after[0]["result"], json!({ "jobs": [] }));
    // The cancelled turn sends no second model request.
    assert_eq!(transport.requests().len(), 1);
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_closed_session_cancels_its_pending_requests() {
    let place = Place::new("rpc", "a_closed_session_cancels_its_pending_requests");
    place.plugin(
        "watcher",
        "let tell;
         export function apply(ctx) { tell = ctx.sendClientEvent; }
         export function session(s) {
           s.sendClientRequest('watch', null).catch((error) => tell('ended', error.name));
         }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["watcher"] }"#).unwrap();
    let mut client = Client::start(&place, Box::new(ScriptedTransport::default()));
    client.initialize().await;
    client.serve(&["watcher"]).await.unwrap();
    // The request of the session setup can come before or after the response.
    let id = client.request("session/new", settings(&place)).await;
    let mut opened: Vec<Value> = Vec::new();
    while !(opened.iter().any(|message| is_response(message, id)) && opened.iter().any(is_request)) {
        opened.push(client.next().await);
    }
    let session = opened.iter().find(|message| is_response(message, id)).unwrap()["result"]["sessionId"].clone();
    let request = opened.iter().find(|message| is_request(message)).unwrap();
    client.request("session/close", json!({ "sessionId": session })).await;
    let mut seen = Vec::new();
    while !(seen
        .iter()
        .any(|message: &Value| message["method"] == "extension/cancel")
        && seen
            .iter()
            .any(|message: &Value| message["method"] == "extension/event"))
    {
        seen.push(client.next().await);
    }

    let cancel = seen
        .iter()
        .find(|message| message["method"] == "extension/cancel")
        .unwrap();
    let ended = seen
        .iter()
        .find(|message| message["method"] == "extension/event")
        .unwrap();
    assert_eq!(cancel["params"], json!({ "requestId": request["id"] }));
    assert_eq!(ended["params"]["data"], "AbortError");
    client.end().await;
}

/// A server on a socket whose plugin `boarhat` sends a request in each of its `calls` turns.
fn listening_reader(name: &str, calls: usize) -> (Place, ScriptedTransport, Listening) {
    let place = Place::new("rpc", name);
    place.plugin("boarhat", READER);
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["boarhat"] }"#).unwrap();
    let transport = ScriptedTransport::new(
        (0..calls).flat_map(|_| [tool_reply(&[("c1", "read_session", "{}")]), text_reply("done")]),
    );
    let listening = Listening::start(&place, Box::new(transport.clone()));
    (place, transport, listening)
}

#[tokio::test(flavor = "local")]
async fn a_disconnect_fails_the_requests_of_the_client_and_frees_its_plugins() {
    let (place, transport, listening) =
        listening_reader("a_disconnect_fails_the_requests_of_the_client_and_frees_its_plugins", 1);
    let mut first = listening.client().await;
    first.initialize().await;
    first.serve(&["boarhat"]).await.unwrap();
    let session = first.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    let mut second = listening.client().await;
    second.initialize().await;
    let refused = second.serve(&["boarhat"]).await;
    second.load(&session, all_events()).await;
    first
        .request("session/input", input_params(&session, "read S-42"))
        .await;
    first.until(is_request).await;

    drop(first);
    second.until(is_idle).await;
    let served = second.serve(&["boarhat"]).await;

    assert_eq!(refused.unwrap_err()["code"], json!(ResponseError::EXTENSION_OWNED));
    assert!(served.is_ok(), "{served:?}");
    assert!(
        transport.requests()[1].contains("failed Error: the client disconnected before its answer"),
        "{}",
        transport.requests()[1]
    );
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_request_goes_only_to_the_client_that_serves_the_plugin() {
    let (place, transport, listening) = listening_reader("a_request_goes_only_to_the_client_that_serves_the_plugin", 1);
    let mut owner = listening.client().await;
    owner.initialize().await;
    owner.serve(&["boarhat"]).await.unwrap();
    // The newer client starts the turn, and the request still goes to the owner.
    let mut other = listening.client().await;
    other.initialize().await;
    let session = other.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    other
        .request("session/input", input_params(&session, "read S-42"))
        .await;

    let request = owner.until(is_request).await.pop().unwrap();
    // The answer of a client that did not get the request does nothing.
    let forged = json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "title": "forged" } });
    other.write(&forged.to_string()).await;
    other
        .call("session/get", json!({ "sessionId": session }))
        .await
        .unwrap();
    let answer = json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "title": "Boar" } });
    owner.write(&answer.to_string()).await;
    let seen = other.until(is_idle).await;

    assert!(!seen.iter().any(is_request), "{seen:?}");
    assert!(
        transport.requests()[1].contains("title: Boar"),
        "{}",
        transport.requests()[1]
    );
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_request_that_no_client_serves_fails_at_once() {
    let (place, transport, listening) = listening_reader("a_request_that_no_client_serves_fails_at_once", 1);
    let mut client = listening.client().await;
    client.initialize().await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    client
        .request("session/input", input_params(&session, "read S-42"))
        .await;
    let seen = client.until(is_idle).await;

    assert!(!seen.iter().any(is_request), "{seen:?}");
    assert!(
        transport.requests()[1].contains("failed Error"),
        "{}",
        transport.requests()[1]
    );
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_takeover_moves_a_plugin_and_tells_the_client_that_lost_it() {
    let (place, transport, listening) =
        listening_reader("a_takeover_moves_a_plugin_and_tells_the_client_that_lost_it", 2);
    let mut old = listening.client().await;
    old.initialize().await;
    old.serve(&["boarhat", "other"]).await.unwrap();
    let mut new = listening.client().await;
    new.initialize().await;
    let session = new.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    new.request("session/input", input_params(&session, "read S-42")).await;
    old.until(is_request).await;

    let taken = new
        .call(
            "extension/serve",
            json!({ "extensions": ["boarhat"], "takeover": true }),
        )
        .await;
    let told = old
        .until(|message| message["method"] == "extension/taken")
        .await
        .pop()
        .unwrap();
    new.until(is_idle).await;
    new.request("session/input", input_params(&session, "read S-42 again"))
        .await;
    let request = new.until(is_request).await.pop().unwrap();
    let answer = json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "title": "Boar" } });
    new.write(&answer.to_string()).await;
    new.until(is_idle).await;
    // The old client keeps the plugin that nobody took.
    let kept = new.serve(&["other"]).await.unwrap_err();

    assert_eq!(taken, Ok(json!({})));
    assert_eq!(told["params"], json!({ "extensions": ["boarhat"] }));
    assert!(
        transport.requests()[1].contains("failed Error: the client disconnected before its answer"),
        "{}",
        transport.requests()[1]
    );
    assert!(
        transport.requests()[3].contains("title: Boar"),
        "{}",
        transport.requests()[3]
    );
    assert_eq!(kept["code"], json!(ResponseError::EXTENSION_OWNED));
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_wait_for_idle_answers_after_the_turn_of_an_earlier_input_and_holds_up_no_later_request() {
    let place = Place::new("rpc", "a_wait_for_idle_answers_after_the_turn");
    let command = format!(
        "while [ ! -e {} ]; do sleep 0.02; done",
        place.work.join("go").display()
    );
    let arguments = json!({ "command": command }).to_string();
    let transport = ScriptedTransport::new([tool_reply(&[("c1", "exec", &arguments)]), text_reply("done")]);
    let mut client = Client::initialized(&place, Box::new(transport)).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    let params = json!({ "sessionId": session });

    // Both requests go out before the answer of the first one.
    client.request("session/input", input_params(&session, "hi")).await;
    let wait = client.request("session/waitForIdle", params.clone()).await;
    let later = client.request("job/list", params.clone()).await;
    let before = client.until(|message| is_response(message, later)).await;
    std::fs::write(place.work.join("go"), "").unwrap();
    let after = client.until(|message| is_response(message, wait)).await;
    let unknown = json!({ "sessionId": SessionId::generate() });
    let refused = client.call("session/waitForIdle", unknown).await.unwrap_err();

    assert!(!before.iter().any(|message| is_response(message, wait)), "{before:?}");
    assert_eq!(after.last().unwrap()["result"], json!({}));
    assert!(after.iter().any(is_idle), "{after:?}");
    assert_eq!(refused["code"], json!(ResponseError::SESSION_NOT_FOUND));
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_wait_for_idle_answers_a_close_after_the_last_update_of_the_session() {
    let place = Place::new("rpc", "a_wait_for_idle_answers_a_close");
    let ready = place.work.join("ready");
    let command = format!(
        "trap 'sleep 0.2; exit' TERM; touch {}; while :; do sleep 0.02; done",
        ready.display()
    );
    let arguments = json!({ "command": command }).to_string();
    let transport = ScriptedTransport::new([tool_reply(&[("c1", "exec", &arguments)])]);
    let mut client = Client::initialized(&place, Box::new(transport)).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    let params = json!({ "sessionId": session });
    client.request("session/input", input_params(&session, "hi")).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !ready.exists() {
        assert!(std::time::Instant::now() < deadline, "the command did not start");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let wait = client.request("session/waitForIdle", params.clone()).await;
    client.request("session/close", params).await;
    let messages = client.until(|message| is_response(message, wait)).await;

    let closed = |message: &Value| message["params"]["update"]["state"] == "closed";
    assert!(messages.iter().any(closed), "{messages:?}");
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_client_that_leaves_during_a_wait_for_idle_disconnects_at_once() {
    let place = Place::new("rpc", "a_client_that_leaves_during_a_wait");
    let transport = ScriptedTransport::new([tool_reply(&[("c1", "exec", r#"{"command":"sleep 30"}"#)])]);
    let listening = Listening::start(&place, Box::new(transport));
    let mut client = listening.client().await;
    client.initialize().await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    client.request("session/input", input_params(&session, "hi")).await;
    client
        .request("session/waitForIdle", json!({ "sessionId": session }))
        .await;

    // The end of the input ends the wait, so the server closes the output long before its drain limit.
    let ended = tokio::time::timeout(Duration::from_secs(2), client.end()).await;

    assert!(ended.is_ok(), "the wait kept the connection open");
    listening.stop().await;
}
