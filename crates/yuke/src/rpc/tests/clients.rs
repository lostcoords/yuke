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
    assert_eq!(kinds, ["settings", "state"]);
    client.end().await;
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
    assert!(!updates(&late.messages, &child).is_empty(), "{:?}", late.messages);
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
