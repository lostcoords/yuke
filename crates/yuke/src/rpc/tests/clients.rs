//! Many clients of one server: what each one subscribes to, and what one client does to the others.

use super::*;

/// The updates of `session` in `messages`.
fn updates<'a>(messages: &'a [Value], session: &Value) -> Vec<&'a Value> {
    messages
        .iter()
        .filter(|message| message["method"] == "session/update" && message["params"]["sessionId"] == *session)
        .map(|message| &message["params"]["update"])
        .collect()
}

/// A client of `listening` after `initialize`.
async fn connected(listening: &Listening) -> Client {
    let mut client = listening.client().await;
    client.initialize().await;
    client
}

/// A new session of `client`.
async fn new_session(client: &mut Client, place: &Place) -> Value {
    client.call("session/new", settings(place)).await.unwrap()["sessionId"].clone()
}

/// The messages that `client` gets up to the answer of a request that has no other effect.
async fn so_far(client: &mut Client) -> Vec<Value> {
    let id = client.request("session/list", json!({})).await;
    client.until(|message| is_response(message, id)).await
}

/// Whether `message` is the last update of a closed session.
fn is_closed(message: &Value) -> bool {
    message["params"]["update"]["state"] == "closed"
}

#[tokio::test(flavor = "local")]
async fn each_client_gets_the_updates_of_its_subscriptions_and_of_no_other_session() {
    let place = Place::new("rpc", "each_client_gets_the_updates_of_its_sessions");
    let transport = ScriptedTransport::new([text_reply("one"), text_reply("two")]);
    let listening = Listening::start(&place, Box::new(transport));
    let mut first = connected(&listening).await;
    let mut second = connected(&listening).await;
    let shared = new_session(&mut first, &place).await;
    let private = new_session(&mut first, &place).await;
    second.load(&shared, all_events()).await;

    first.request("session/input", input_params(&shared, "hi")).await;
    let first_shared = first.until(is_idle).await;
    let second_shared = second.until(is_idle).await;
    first.request("session/input", input_params(&private, "hi")).await;
    first.until(is_idle).await;
    let after = so_far(&mut second).await;

    let commits = |messages: &[Value]| -> Vec<Value> {
        updates(messages, &shared)
            .into_iter()
            .filter(|update| update["kind"] == "commit")
            .map(|update| update["seq"].clone())
            .collect()
    };
    assert!(!commits(&first_shared).is_empty(), "{first_shared:?}");
    assert_eq!(commits(&first_shared), commits(&second_shared));
    assert!(updates(&after, &private).is_empty(), "{after:?}");
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_new_session_starts_with_its_settings_and_its_state() {
    let place = Place::new("rpc", "a_new_session_starts_with_its_settings_and_its_state");
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::default())).await;

    let id = client.request("session/new", settings(&place)).await;
    let messages = client.until(|message| is_response(message, id)).await;

    let session = &messages.last().unwrap()["result"]["sessionId"];
    let kinds: Vec<&Value> = updates(&messages, session)
        .iter()
        .map(|update| &update["kind"])
        .collect();
    assert_eq!(kinds, ["opened", "settings", "state", "loaded"]);
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_changed_credential_tells_each_client_that_the_catalog_changed() {
    let place = Place::new("rpc", "a_changed_credential_tells_each_client");
    let listening = Listening::start(&place, Box::new(ScriptedTransport::default()));
    let mut first = connected(&listening).await;
    let mut second = connected(&listening).await;

    first
        .call("auth/setApiKey", json!({ "provider": "anthropic", "apiKey": "key" }))
        .await
        .unwrap();

    let messages = second.until(|message| message["method"] == "catalog/changed").await;
    assert_eq!(
        messages,
        [json!({ "jsonrpc": "2.0", "method": "catalog/changed", "params": {} })]
    );
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_client_that_loads_during_a_command_learns_that_it_can_move_and_a_move_of_another_client_ends_that() {
    let place = Place::new("rpc", "a_client_learns_that_a_command_can_move");
    let arguments = json!({ "command": "sleep 30" }).to_string();
    let transport = ScriptedTransport::new([tool_reply(&[("c1", "exec", &arguments)]), text_reply("moved on")]);
    let listening = Listening::start(&place, Box::new(transport));
    let mut first = connected(&listening).await;
    let mut second = connected(&listening).await;
    let session = new_session(&mut first, &place).await;
    let background = |message: &Value| message["params"]["update"]["kind"] == "background";
    first.request("session/input", input_params(&session, "run it")).await;
    first.until(background).await;

    let id = second
        .request("session/load", json!({ "sessionId": session, "history": all_events() }))
        .await;
    let loaded = second.until(|message| is_response(message, id)).await;
    first
        .notify("session/background", json!({ "sessionId": session }))
        .await;
    let moved = second.until(background).await;

    let told = |messages: &[Value]| -> Vec<Value> {
        updates(messages, &session)
            .into_iter()
            .filter(|update| update["kind"] == "background")
            .map(|update| update["available"].clone())
            .collect()
    };
    assert_eq!((told(&loaded), told(&moved)), (vec![json!(true)], vec![json!(false)]));
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn an_unsubscribe_stops_the_updates_of_one_client_and_keeps_the_session_open() {
    let place = Place::new("rpc", "an_unsubscribe_stops_the_updates_of_one_client");
    let listening = Listening::start(&place, Box::new(ScriptedTransport::new([text_reply("one")])));
    let mut first = connected(&listening).await;
    let mut second = connected(&listening).await;
    let session = new_session(&mut first, &place).await;
    second.load(&session, all_events()).await;

    let unsubscribed = second
        .call("session/unsubscribe", json!({ "sessionId": session }))
        .await;
    first.request("session/input", input_params(&session, "hi")).await;
    let turn = first.until(is_idle).await;
    let after = so_far(&mut second).await;

    assert_eq!(unsubscribed, Ok(json!({})));
    assert!(
        updates(&turn, &session).iter().any(|update| update["kind"] == "commit"),
        "{turn:?}"
    );
    assert!(updates(&after, &session).is_empty(), "{after:?}");
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_close_of_one_client_tells_each_subscriber_and_a_later_load_opens_the_session_again() {
    let place = Place::new("rpc", "a_close_of_one_client_tells_each_subscriber");
    let listening = Listening::start(&place, Box::new(ScriptedTransport::new([text_reply("one")])));
    let mut first = connected(&listening).await;
    let mut second = connected(&listening).await;
    let session = new_session(&mut first, &place).await;
    first.request("session/input", input_params(&session, "hi")).await;
    first.until(is_idle).await;
    second.load(&session, all_events()).await;

    let id = first.request("session/close", json!({ "sessionId": session })).await;
    let closer = first.until(|message| is_response(message, id)).await;
    let subscriber = second.until(is_closed).await;
    let loaded = second.load(&session, all_events()).await;

    assert!(closer.iter().any(is_closed), "{closer:?}");
    assert_eq!(updates(&subscriber, &session).last().unwrap()["state"], "closed");
    assert_eq!(loaded.state, "idle");
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_client_subscribes_to_the_sessions_that_work_for_its_session() {
    let place = Place::new("rpc", "a_client_subscribes_to_the_sessions_that_work");
    let listening = Listening::start(&place, Box::new(ScriptedTransport::new([text_reply("one")])));
    let mut parent_client = connected(&listening).await;
    let mut child_client = connected(&listening).await;
    let parent = new_session(&mut parent_client, &place).await;
    let mut params = settings(&place);
    params["parent"] = parent.clone();
    let child = child_client.call("session/new", params).await.unwrap()["sessionId"].clone();
    // A client that comes later gets the open child with the load of the parent.
    let mut late_client = connected(&listening).await;
    let late = late_client.load(&parent, all_events()).await;
    // The subscription to the child sent its idle state already.
    so_far(&mut parent_client).await;

    child_client.request("session/input", input_params(&child, "hi")).await;
    let turn = parent_client.until(is_idle).await;
    late_client.until(is_idle).await;
    let unsubscribed = parent_client
        .call("session/unsubscribe", json!({ "sessionId": parent }))
        .await;
    child_client
        .call("session/close", json!({ "sessionId": child }))
        .await
        .unwrap();
    let after = so_far(&mut parent_client).await;

    assert!(
        updates(&turn, &child).iter().any(|update| update["kind"] == "commit"),
        "{turn:?}"
    );
    // The snapshot of the child names the session that it works for.
    assert_eq!(
        updates(&late.messages, &child)[0],
        &json!({ "kind": "opened", "parent": parent })
    );
    assert_eq!(unsubscribed, Ok(json!({})));
    assert!(updates(&after, &child).is_empty(), "{after:?}");
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_request_that_waits_holds_up_no_other_session_and_no_other_client() {
    let place = Place::new("rpc", "a_request_that_waits_holds_up_no_other_session");
    // The close of a session waits for the cleanup of its plugins, and the cleanup waits for a file.
    place.plugin(
        "slow",
        "import { stat } from 'yuke:fs';
         export function session(s) {
           return async () => {
             while (!(await stat(`${s.folder}/go`).then(() => true, () => false))) {
               await new Promise((done) => setTimeout(done, 5));
             }
           };
         }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["slow"] }"#).unwrap();
    let listening = Listening::start(&place, Box::new(ScriptedTransport::new([text_reply("one")])));
    let mut first = connected(&listening).await;
    let mut second = connected(&listening).await;
    let slow = new_session(&mut first, &place).await;
    let other = new_session(&mut first, &place).await;

    let close = first.request("session/close", json!({ "sessionId": slow })).await;
    // A later request of the same session waits for its turn.
    let queued = first.request("job/list", json!({ "sessionId": slow })).await;
    let same_client = first.request("session/input", input_params(&other, "hi")).await;
    let before = first.until(is_idle).await;
    let other_client = second.call("session/list", json!({})).await;
    std::fs::write(place.work.join("go"), "").unwrap();
    let after = first.until(|message| is_response(message, queued)).await;

    assert!(
        before.iter().any(|message| is_response(message, same_client)),
        "{before:?}"
    );
    assert!(!before.iter().any(|message| is_response(message, close)), "{before:?}");
    assert!(other_client.is_ok(), "{other_client:?}");
    let position = |id| after.iter().position(|message| is_response(message, id));
    assert!(position(close) < position(queued), "{after:?}");
    assert!(position(close).is_some(), "{after:?}");
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_client_that_loads_waiting_input_and_leaves_starts_no_turn() {
    let place = Place::new("rpc", "a_client_that_loads_waiting_input_and_leaves_starts_no_turn");
    let session = json!(saved_session(&place, "minimax", "MiniMax-M3").await);
    let transport = ScriptedTransport::new([text_reply("one")]);
    let listening = Listening::start(&place, Box::new(transport.clone()));
    let mut first = connected(&listening).await;
    let loaded = first.load(&session, all_events()).await;

    drop(first);
    let mut second = connected(&listening).await;
    // Each request gives the server time to see the end of the first client.
    for _ in 0..20 {
        so_far(&mut second).await;
    }
    let again = second.load(&session, all_events()).await;

    assert_eq!(loaded.pending.len(), 1);
    assert_eq!((again.state, again.pending.len()), (json!("idle"), 1));
    assert_eq!(transport.requests().len(), 0);
    listening.stop().await;
}

/// A new session of `client` that works for `parent`.
async fn new_child(client: &mut Client, place: &Place, parent: &Value) -> Value {
    let mut params = settings(place);
    params["parent"] = parent.clone();
    client.call("session/new", params).await.unwrap()["sessionId"].clone()
}

/// Run one turn of `session` with `client`, and answer how many commits and states `watcher` gets of it.
async fn counted_turn(client: &mut Client, watcher: &mut Client, session: &Value) -> (usize, usize) {
    client.request("session/input", input_params(session, "again")).await;
    client.until(is_idle).await;
    let seen = so_far(watcher).await;
    let count = |kind: &str| {
        updates(&seen, session)
            .iter()
            .filter(|update| update["kind"] == kind)
            .count()
    };
    (count("commit"), count("state"))
}

/// The commits and the states of one turn with a text reply.
const ONE_TURN: (usize, usize) = (3, 2);

#[tokio::test(flavor = "local")]
async fn a_later_load_of_a_subscribed_session_sends_each_update_once() {
    let place = Place::new("rpc", "a_later_load_of_a_subscribed_session_sends_each_update_once");
    let listening = Listening::start(
        &place,
        Box::new(ScriptedTransport::new([text_reply("one"), text_reply("two")])),
    );
    let mut creator = connected(&listening).await;
    let mut watcher = connected(&listening).await;
    let parent = new_session(&mut creator, &place).await;
    let child = new_child(&mut creator, &place, &parent).await;
    // The first load gives the child through its parent, and the later ones load it again.
    watcher.load(&parent, all_events()).await;
    watcher.load(&child, all_events()).await;
    watcher.load(&child, all_events()).await;

    let of_child = counted_turn(&mut creator, &mut watcher, &child).await;
    watcher.load(&parent, all_events()).await;
    let after_parent = counted_turn(&mut creator, &mut watcher, &child).await;

    assert_eq!((of_child, after_parent), (ONE_TURN, ONE_TURN));
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn an_unsubscribe_without_a_subscription_keeps_the_updates_of_the_children() {
    let place = Place::new("rpc", "an_unsubscribe_without_a_subscription");
    let listening = Listening::start(&place, Box::new(ScriptedTransport::new([text_reply("one")])));
    let mut creator = connected(&listening).await;
    let mut watcher = connected(&listening).await;
    let parent = new_session(&mut creator, &place).await;
    let child = new_child(&mut creator, &place, &parent).await;
    watcher.load(&parent, all_events()).await;
    // The close ends the subscription to the parent, and the child stays open.
    creator
        .call("session/close", json!({ "sessionId": parent }))
        .await
        .unwrap();
    watcher.until(is_closed).await;

    watcher
        .call("session/unsubscribe", json!({ "sessionId": parent }))
        .await
        .unwrap();
    let turn = counted_turn(&mut creator, &mut watcher, &child).await;

    assert_eq!(turn, ONE_TURN);
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_child_keeps_its_updates_until_the_client_leaves_its_parent() {
    let place = Place::new("rpc", "a_child_keeps_its_updates_until_the_client_leaves_its_parent");
    let replies = ["one", "two", "three"].map(text_reply);
    let listening = Listening::start(&place, Box::new(ScriptedTransport::new(replies)));
    let mut creator = connected(&listening).await;
    let mut watcher = connected(&listening).await;
    let parent = new_session(&mut creator, &place).await;
    let child = new_child(&mut creator, &place, &parent).await;
    let grandchild = new_child(&mut creator, &place, &child).await;
    watcher.load(&parent, all_events()).await;

    watcher
        .call("session/unsubscribe", json!({ "sessionId": child }))
        .await
        .unwrap();
    let without_child = counted_turn(&mut creator, &mut watcher, &child).await;
    let of_grandchild = counted_turn(&mut creator, &mut watcher, &grandchild).await;
    watcher
        .call("session/unsubscribe", json!({ "sessionId": parent }))
        .await
        .unwrap();
    let without_parent = counted_turn(&mut creator, &mut watcher, &grandchild).await;

    assert_eq!((without_child, of_grandchild), (ONE_TURN, ONE_TURN));
    assert_eq!(without_parent, (0, 0));
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_load_that_fails_keeps_an_earlier_subscription() {
    let place = Place::new("rpc", "a_load_that_fails_keeps_an_earlier_subscription");
    let listening = Listening::start(&place, Box::new(ScriptedTransport::new([text_reply("one")])));
    let mut creator = connected(&listening).await;
    let mut watcher = connected(&listening).await;
    let parent = new_session(&mut creator, &place).await;
    let child = new_child(&mut creator, &place, &parent).await;
    creator.request("session/input", input_params(&child, "hi")).await;
    creator.until(is_idle).await;
    watcher.load(&parent, all_events()).await;
    // A log that does not read fails the load after its hold.
    let folder = child.as_str().unwrap().replace('-', "");
    let log = place.paths.data.join("sessions").join(folder).join("events.jsonl");
    let text = std::fs::read_to_string(&log).unwrap();
    std::fs::write(&log, format!("{text}not json\n")).unwrap();

    let failed = watcher
        .call("session/load", json!({ "sessionId": child, "history": all_events() }))
        .await;
    creator
        .call("session/close", json!({ "sessionId": child }))
        .await
        .unwrap();
    let after = so_far(&mut watcher).await;

    assert_eq!(failed.unwrap_err()["code"], json!(ResponseError::INTERNAL_ERROR));
    assert!(
        updates(&after, &child).iter().any(|update| update["state"] == "closed"),
        "{after:?}"
    );
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_reload_right_after_a_plugin_request_reads_what_that_request_wrote() {
    let place = Place::new("rpc", "a_reload_right_after_a_plugin_request");
    place.plugin("loud", "export function apply(ctx) { ctx.sendClientEvent('applied'); }");
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["loud"] }"#).unwrap();
    let mut client = Client::start(&place, Box::new(ScriptedTransport::default()));
    let is_applied = |message: &Value| message["params"]["event"] == "applied";
    client.until(is_applied).await;
    client.initialize().await;

    let removed = client.request("plugin/remove", json!({ "name": "loud" })).await;
    let reloaded = client.request("profile/reload", json!({})).await;
    let messages = client.until(|message| is_response(message, reloaded)).await;
    let after = so_far(&mut client).await;

    let answer = |id| messages.iter().find(|message| is_response(message, id)).unwrap();
    assert_eq!(answer(removed)["result"], json!({}));
    assert_eq!(answer(reloaded)["result"], json!({}));
    assert!(!messages.iter().chain(&after).any(is_applied), "{messages:?} {after:?}");
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn two_clients_that_load_one_closed_session_at_once_both_get_it() {
    let place = Place::new("rpc", "two_clients_that_load_one_closed_session_at_once");
    let session = json!(saved_session(&place, "minimax", "MiniMax-M3").await);
    let listening = Listening::start(&place, Box::new(ScriptedTransport::default()));
    let mut first = connected(&listening).await;
    let mut second = connected(&listening).await;

    let (one, two) = tokio::join!(first.load(&session, all_events()), second.load(&session, all_events()));

    assert_eq!((one.pending.len(), two.pending.len()), (1, 1));
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn the_event_of_a_new_session_reaches_only_the_clients_of_that_session() {
    let place = Place::new("rpc", "the_event_of_a_new_session_reaches_only_its_clients");
    // The plugin sends its event while the session still opens.
    place.plugin(
        "todo",
        "export function session(s) { s.sendClientEvent('private', s.sessionId); s.notify('info', 'private'); }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["todo"] }"#).unwrap();
    let listening = Listening::start(&place, Box::new(ScriptedTransport::default()));
    let mut creator = connected(&listening).await;
    let mut stranger = connected(&listening).await;
    let mut silent = listening.client().await;
    let events = |messages: &[Value]| -> Vec<Value> {
        messages
            .iter()
            .filter(|message| message["method"] == "extension/event" || message["method"] == "notice")
            .map(|message| message["params"]["sessionId"].clone())
            .collect()
    };

    let mut seen = Vec::new();
    let parent = new_session(&mut creator, &place).await;
    seen.extend(so_far(&mut creator).await);
    let mut watcher = connected(&listening).await;
    watcher.load(&parent, all_events()).await;
    let child = new_child(&mut creator, &place, &parent).await;
    let of_creator = so_far(&mut creator).await;
    let of_watcher = so_far(&mut watcher).await;
    let of_stranger = so_far(&mut stranger).await;
    let early = silent.initialize().await;

    // `new_session` and `new_child` drop the messages before their answer, so only what came later counts here.
    assert!(events(&of_creator).iter().all(|session| *session == child));
    assert_eq!(events(&of_watcher), [child.clone(), child]);
    assert!(events(&of_stranger).is_empty(), "{of_stranger:?}");
    assert!(early["instanceId"].is_string());
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_client_gets_no_message_of_the_process_before_its_initialize() {
    let place = Place::new("rpc", "a_client_gets_no_message_before_its_initialize");
    place.plugin(
        "loud",
        "export function apply(ctx) { ctx.setRequestHandler('shout', () => ctx.notify('info', 'loud')); }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["loud"] }"#).unwrap();
    let listening = Listening::start(&place, Box::new(ScriptedTransport::default()));
    let mut client = connected(&listening).await;
    let mut silent = listening.client().await;
    // The refusal shows that the server knows the silent client.
    let refused = silent.call("session/list", json!({})).await;
    let is_loud = |message: &Value| message["params"]["text"] == "loud";

    client
        .request("extension/request", json!({ "extension": "loud", "request": "shout" }))
        .await;
    client.until(is_loud).await;
    let id = silent
        .request(
            "initialize",
            json!({ "protocolVersion": 1, "clientInfo": { "name": "test", "version": "1" } }),
        )
        .await;
    let before = silent.until(|message| is_response(message, id)).await;
    client
        .request("extension/request", json!({ "extension": "loud", "request": "shout" }))
        .await;
    silent.until(is_loud).await;

    assert_eq!(refused.unwrap_err()["code"], json!(ResponseError::NOT_INITIALIZED));
    assert_eq!(before.len(), 1, "{before:?}");
    listening.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_remove_refuses_a_session_with_an_open_child_that_has_no_input() {
    let place = Place::new("rpc", "a_remove_refuses_a_session_with_an_open_child");
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::default())).await;
    let parent = new_session(&mut client, &place).await;
    let child = new_child(&mut client, &place, &parent).await;
    client
        .call("session/close", json!({ "sessionId": parent }))
        .await
        .unwrap();

    let refused = client.call("session/remove", json!({ "sessionId": parent })).await;
    client
        .call("session/close", json!({ "sessionId": child }))
        .await
        .unwrap();
    let removed = client.call("session/remove", json!({ "sessionId": parent })).await;

    assert_eq!(refused.unwrap_err()["code"], json!(ResponseError::SESSION_OPEN));
    assert_eq!(removed, Ok(json!({})));
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_failed_cleanup_at_the_close_of_a_session_reaches_its_client() {
    let place = Place::new("rpc", "a_failed_cleanup_reaches_its_client");
    place.plugin(
        "messy",
        "export function session() { return () => { throw new Error('no luck'); }; }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["messy"] }"#).unwrap();
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::default())).await;
    let session = new_session(&mut client, &place).await;

    let id = client.request("session/close", json!({ "sessionId": session })).await;
    let messages = client.until(|message| is_response(message, id)).await;

    let notice = messages.iter().find(|message| message["method"] == "notice");
    let text = notice.unwrap_or_else(|| panic!("{messages:?}"))["params"]["text"]
        .as_str()
        .unwrap();
    assert!(text.contains("no luck"), "{text}");
    client.end().await;
}
