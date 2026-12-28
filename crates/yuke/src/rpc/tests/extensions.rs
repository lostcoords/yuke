//! What a plugin shows the clients, and the requests of the clients to a plugin.

use super::*;

/// A client of a new server with the plugin of `source` as `board`, and a session.
async fn board(name: &str, source: &str) -> (Place, Client, Value) {
    let place = Place::new("rpc", name);
    place.plugin("board", source);
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["board"] }"#).unwrap();
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::default())).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    (place, client, session)
}

impl Client {
    /// Send `request` with `data` to the plugin `board` for `session`, or for the whole process when it is null.
    async fn ask_board(&mut self, session: &Value, request: &str, data: Value) -> Result<Value, Value> {
        let mut params = json!({ "extension": "board", "request": request, "data": data });
        if !session.is_null() {
            params["sessionId"] = session.clone();
        }
        self.call("extension/request", params).await
    }
}

/// The states of `board` in `messages`. `None` is a removal.
fn states(messages: &[Value]) -> Vec<Option<Value>> {
    messages
        .iter()
        .map(|message| &message["params"]["update"])
        .filter(|update| update["kind"] == "extensionState")
        .inspect(|update| assert_eq!(update["extension"], "board"))
        .map(|update| update.get("state").cloned())
        .collect()
}

const COUNTER: &str = "export function session(s) {
   let count = 0;
   s.setClientState({ count });
   s.setRequestHandler('add', (data) => {
     count += data.by;
     s.setClientState({ count });
     return count;
   });
   s.setRequestHandler('clear', () => s.setClientState(null));
 }";

#[tokio::test(flavor = "local")]
async fn a_request_changes_the_state_and_its_update_comes_before_the_answer() {
    let (_place, mut client, session) = board("a_request_changes_the_state", COUNTER).await;

    let id = client
        .request(
            "extension/request",
            json!({ "sessionId": session, "extension": "board", "request": "add", "data": { "by": 2 } }),
        )
        .await;
    let messages = client.until(|message| is_response(message, id)).await;
    let same = client.ask_board(&session, "add", json!({ "by": 0 })).await;
    let loaded = client.load(&session, all_events()).await;
    let id = client
        .request(
            "extension/request",
            json!({ "sessionId": session, "extension": "board", "request": "clear" }),
        )
        .await;
    let cleared = client.until(|message| is_response(message, id)).await;
    let empty = client.load(&session, all_events()).await;

    assert_eq!(
        states(&messages).last(),
        Some(&Some(json!({ "count": 2 }))),
        "{messages:?}"
    );
    assert_eq!(messages.last().unwrap()["result"], 2);
    assert_eq!(same, Ok(json!(2)));
    // The load gives the newest state once. An equal state sent no update before it.
    assert_eq!(states(&loaded.messages), [Some(json!({ "count": 2 }))]);
    assert_eq!(
        (states(&cleared), &cleared.last().unwrap()["result"]),
        (vec![None], &Value::Null)
    );
    assert!(states(&empty.messages).is_empty(), "{:?}", empty.messages);
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_request_without_a_session_reaches_the_part_for_the_whole_process() {
    let (_place, mut client, session) = board(
        "a_request_without_a_session",
        "export function apply(ctx) { ctx.setRequestHandler('where', () => 'process'); }
         export function session(s) { s.setRequestHandler('where', () => s.sessionId); }",
    )
    .await;

    let process = client.ask_board(&Value::Null, "where", Value::Null).await;
    let of_session = client.ask_board(&session, "where", Value::Null).await;

    assert_eq!(process, Ok(json!("process")));
    assert_eq!(of_session, Ok(session));
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn an_unknown_request_and_a_throw_give_their_error_codes() {
    let (_place, mut client, session) = board(
        "an_unknown_request_and_a_throw_give_their_error_codes",
        "export function session(s) {
           s.setRequestHandler('fail', () => { throw new Error('no luck'); });
           s.setRequestHandler('gone', () => 1)();
         }",
    )
    .await;

    let failed = client.ask_board(&session, "fail", Value::Null).await.unwrap_err();
    let unknown = client.ask_board(&session, "other", Value::Null).await.unwrap_err();
    let removed = client.ask_board(&session, "gone", Value::Null).await.unwrap_err();
    let process = client.ask_board(&Value::Null, "fail", Value::Null).await.unwrap_err();
    let extension = client
        .call("extension/request", json!({ "extension": "nobody", "request": "fail" }))
        .await
        .unwrap_err();

    assert_eq!(failed["code"], json!(ResponseError::EXTENSION_FAILED));
    assert!(failed["message"].as_str().unwrap().contains("no luck"), "{failed}");
    for error in [unknown, removed, process, extension] {
        assert_eq!(error["code"], json!(ResponseError::METHOD_NOT_FOUND), "{error}");
    }
    client.end().await;
}

/// A plugin whose request `wait` ends only by its signal. It then writes the file `aborted` of the workspace.
const WAITER: &str = "import { writeTextFile } from 'yuke:fs';
 export function session(s) {
   s.setRequestHandler('wait', (_data, { signal }) => new Promise((_done, fail) => {
     s.setClientState('waits');
     signal.addEventListener('abort', () => {
       void writeTextFile('aborted', '', { folder: s.folder });
       fail(signal.reason);
     });
   }));
 }";

fn waits(message: &Value) -> bool {
    message["params"]["update"]["state"] == "waits"
}

/// Wait until the plugin of [`WAITER`] got the abort.
async fn aborted(place: &Place) {
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while !place.work.join("aborted").exists() {
        assert!(std::time::Instant::now() < end, "the handler got no abort");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "local")]
async fn a_cancel_aborts_the_handler_and_answers_the_request_and_other_requests_go_on() {
    let (place, mut client, session) = board("a_cancel_aborts_the_handler", WAITER).await;
    let params = json!({ "sessionId": session, "extension": "board", "request": "wait" });

    let id = client.request("extension/request", params).await;
    client.until(waits).await;
    let meanwhile = client.call("job/list", json!({ "sessionId": session })).await;
    client.notify("extension/cancel", json!({ "requestId": id })).await;
    let answer = client.until(|message| is_response(message, id)).await.pop().unwrap();

    assert!(meanwhile.is_ok(), "{meanwhile:?}");
    assert_eq!(answer["error"]["code"], json!(ResponseError::EXTENSION_FAILED));
    aborted(&place).await;
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_disconnect_aborts_the_requests_of_the_client() {
    let place = Place::new("rpc", "a_disconnect_aborts_the_requests_of_the_client");
    place.plugin("board", WAITER);
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["board"] }"#).unwrap();
    let listening = Listening::start(&place, Box::new(ScriptedTransport::default()));
    let mut client = listening.client().await;
    client.initialize().await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    let params = json!({ "sessionId": session, "extension": "board", "request": "wait" });
    client.request("extension/request", params).await;
    client.until(waits).await;

    drop(client);

    aborted(&place).await;
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_shutdown_does_not_wait_for_a_handler_that_never_answers() {
    let (_place, mut client, session) = board(
        "a_shutdown_does_not_wait_for_a_handler",
        "export function session(s) {
           s.setRequestHandler('wait', () => { s.setClientState('waits'); return new Promise(() => {}); });
         }",
    )
    .await;
    let params = json!({ "sessionId": session, "extension": "board", "request": "wait" });
    client.request("extension/request", params).await;
    client.until(waits).await;

    // The end fails the test when the server does not end within ten seconds.
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn after_a_reload_the_state_of_the_new_plugin_stays_and_a_removed_plugin_leaves_none() {
    let (place, mut client, session) = board("after_a_reload_the_state_of_the_new_plugin_stays", COUNTER).await;
    client.ask_board(&session, "add", json!({ "by": 2 })).await.unwrap();

    client.call("profile/reload", json!({})).await.unwrap();
    // The new plugin set its state before the old one ended.
    let reloaded = client.load(&session, all_events()).await;
    let count = client.ask_board(&session, "add", json!({ "by": 1 })).await;
    std::fs::write(place.paths.config.join("config.json"), "{}").unwrap();
    client.call("profile/reload", json!({})).await.unwrap();
    let removed = client.load(&session, all_events()).await;

    assert_eq!(count, Ok(json!(1)));
    assert_eq!(states(&reloaded.messages), [Some(json!({ "count": 0 }))]);
    assert!(states(&removed.messages).is_empty(), "{:?}", removed.messages);
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_failed_session_setup_leaves_no_state_and_no_handler() {
    let (_place, mut client, session) = board(
        "a_failed_session_setup_leaves_no_state_and_no_handler",
        "export function session(s) {
           s.setClientState('early');
           s.setRequestHandler('ping', () => 'pong');
           throw new Error('no luck');
         }",
    )
    .await;

    let error = client.ask_board(&session, "ping", Value::Null).await.unwrap_err();
    let loaded = client.load(&session, all_events()).await;

    assert_eq!(error["code"], json!(ResponseError::METHOD_NOT_FOUND));
    assert!(states(&loaded.messages).is_empty(), "{:?}", loaded.messages);
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn the_server_runs_no_terminal_part() {
    let place = Place::new("rpc", "the_server_runs_no_terminal_part");
    place.plugin(
        "work",
        "export function apply(ctx) { ctx.sendClientEvent('ran', 'server'); }",
    );
    place.tui_plugin(
        "view",
        "export function apply(ctx) { ctx.notify('info', 'ran in the terminal'); }",
    );
    std::fs::write(
        place.paths.config.join("config.json"),
        r#"{ "plugins": ["view", "work"] }"#,
    )
    .unwrap();
    let mut client = Client::start(&place, Box::new(ScriptedTransport::default()));

    let mut messages = client.until(|message| message["params"]["event"] == "ran").await;
    client.initialize().await;
    let id = client.request("plugin/list", json!({})).await;
    messages.extend(client.until(|message| is_response(message, id)).await);

    let listed = &messages.last().unwrap()["result"]["plugins"];
    assert!(
        messages.iter().all(|message| message["method"] != "notice"),
        "{messages:?}"
    );
    assert_eq!(listed[0]["load"], json!({ "kind": "loaded" }));
    client.end().await;
}
