//! Sessions: turns, loads, settings, prompts, notices, lists, and removes.

use super::*;
use yuke_agent::EventPage;
use yuke_protocol::{EventNumber, SessionEvent};

#[tokio::test(flavor = "local")]
async fn an_input_starts_a_turn_and_the_client_sees_its_updates_in_order() {
    let place = Place::new("rpc", "an_input_starts_a_turn_and_the_client_sees_its_updates_in_order");
    let transport = ScriptedTransport::new([text_reply("hello")]);
    let mut client = Client::initialized(&place, Box::new(transport.clone())).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();

    client.request("session/input", input_params(&session, "hi")).await;
    let messages = client.until(is_idle).await;

    let labels: Vec<String> = messages.iter().filter_map(label).collect();
    assert_eq!(
        labels,
        [
            "inputAccepted",
            "response",
            "state running",
            "saved 2",
            "draftStarted",
            "saved 3",
            "draftCommitted",
            "saved 4",
            "state idle"
        ]
    );
    assert_eq!(messages[1]["result"], json!({ "inputId": 1 }));
    assert!(
        transport.requests()[0].contains("\"hi\""),
        "{}",
        transport.requests()[0]
    );
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn the_model_reads_the_model_content_of_an_input_and_the_client_sees_its_content() {
    let place = Place::new(
        "rpc",
        "the_model_reads_the_model_content_of_an_input_and_the_client_sees_its_content",
    );
    let transport = ScriptedTransport::new([text_reply("done")]);
    let mut client = Client::initialized(&place, Box::new(transport.clone())).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    let content = json!([{ "kind": "userText", "text": "Review @main.rs" }]);
    let model_content = json!([{ "kind": "userText", "text": "Review main.rs, and read it first." }]);

    let empty = client
        .call(
            "session/input",
            json!({ "sessionId": session, "content": content, "modelContent": [] }),
        )
        .await;
    client
        .request(
            "session/input",
            json!({ "sessionId": session, "content": content, "modelContent": model_content }),
        )
        .await;
    let messages = client.until(is_idle).await;

    let empty = empty.unwrap_err();
    assert_eq!(empty["code"], json!(ResponseError::INVALID_PARAMS));
    assert_eq!(empty["message"], "the model content of the input has no block");
    let accepted = messages
        .iter()
        .find(|message| message["params"]["update"]["kind"] == "inputAccepted")
        .unwrap();
    assert_eq!(accepted["params"]["update"]["input"]["content"], content);
    assert_eq!(accepted["params"]["update"]["input"]["modelContent"], model_content);
    let request = &transport.requests()[0];
    assert!(request.contains("Review main.rs, and read it first."), "{request}");
    assert!(!request.contains("Review @main.rs"), "{request}");
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_load_sends_the_saved_events_then_the_state_then_an_empty_answer() {
    let place = Place::new(
        "rpc",
        "a_load_sends_the_saved_events_then_the_state_then_an_empty_answer",
    );
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::new([text_reply("hello")]))).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    client.request("session/input", input_params(&session, "hi")).await;
    client.until(is_idle).await;

    let loaded = client.load(&session, all_events()).await;

    let numbers: Vec<&Value> = loaded
        .messages
        .iter()
        .filter_map(|message| message["params"]["update"].get("seq"))
        .collect();
    assert_eq!(numbers, [&json!(1), &json!(2), &json!(3), &json!(4)]);
    let state = &loaded.messages[loaded.messages.len() - 2];
    assert_eq!(label(state).unwrap(), "state idle");
    assert_eq!((loaded.pending, loaded.jobs), (Vec::new(), Vec::new()));
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_running_session_refuses_new_settings_and_a_cancel_ends_its_turn() {
    let place = Place::new(
        "rpc",
        "a_running_session_refuses_new_settings_and_a_cancel_ends_its_turn",
    );
    let mut client = Client::initialized(&place, Box::new(Stalled)).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    client.request("session/input", input_params(&session, "hi")).await;
    client
        .until(|message| message["params"]["update"]["state"] == "running")
        .await;

    let mut settings = settings(&place);
    settings["sessionId"] = session.clone();
    let refused = client.call("session/setSettings", settings).await;
    client.notify("session/cancel", json!({ "sessionId": session })).await;
    let messages = client.until(is_idle).await;

    let refused = refused.unwrap_err();
    assert_eq!(refused["code"], json!(ResponseError::TURN_ACTIVE));
    let end = messages
        .iter()
        .rev()
        .find_map(|message| message["params"]["update"]["commit"]["end"].as_object())
        .unwrap();
    assert_eq!(end["kind"], "cancelled");
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_removal_of_a_waiting_input_answers_removed_and_a_second_removal_answers_not_removed() {
    let place = Place::new(
        "rpc",
        "a_removal_of_a_waiting_input_answers_removed_and_a_second_removal_answers_not_removed",
    );
    let mut client = Client::initialized(&place, Box::new(Stalled)).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    client.request("session/input", input_params(&session, "hi")).await;
    client
        .until(|message| message["params"]["update"]["state"] == "running")
        .await;
    // The turn waits for the model, so this input waits for the next round.
    let input = client
        .call("session/input", input_params(&session, "later"))
        .await
        .unwrap()["inputId"]
        .clone();

    let params = json!({ "sessionId": session, "inputId": input });
    let mut messages = Vec::new();
    for _ in 0..2 {
        let id = client.request("session/removeInput", params.clone()).await;
        messages.extend(client.until(|message| message["id"] == json!(id)).await);
    }
    client.notify("session/cancel", json!({ "sessionId": session })).await;
    client.until(is_idle).await;

    let results: Vec<&Value> = messages.iter().filter_map(|message| message.get("result")).collect();
    assert_eq!(results, [&json!({ "removed": true }), &json!({ "removed": false })]);
    let removed: Vec<&Value> = messages
        .iter()
        .filter(|message| message["params"]["update"]["kind"] == "inputRemoved")
        .map(|message| &message["params"]["update"]["inputId"])
        .collect();
    assert_eq!(removed, [&input]);
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn the_server_builds_the_prompt_of_a_new_session_from_its_folder() {
    let place = Place::new("rpc", "the_server_builds_the_prompt_of_a_new_session_from_its_folder");
    let transport = ScriptedTransport::new([text_reply("one")]);
    let mut client = Client::initialized(&place, Box::new(transport.clone())).await;

    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    client.request("session/input", input_params(&session, "first")).await;
    client.until(is_idle).await;

    let request = &transport.requests()[0];
    assert!(request.contains(place.work.to_str().unwrap()), "{request}");
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_regular_file_is_no_folder_for_a_new_session_or_new_settings() {
    let place = Place::new("rpc", "a_regular_file_is_no_folder_for_a_new_session_or_new_settings");
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::default())).await;
    let file = place.work.join("notes.txt");
    std::fs::write(&file, "notes").unwrap();
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    let mut new = settings(&place);
    new["folder"] = json!(file);
    let mut changed = settings(&place);
    changed["sessionId"] = session;
    changed["folder"] = json!(file);

    let created = client.call("session/new", new).await;
    let refused = client.call("session/setSettings", changed).await;

    for error in [created.unwrap_err(), refused.unwrap_err()] {
        assert_eq!(error["code"], json!(ResponseError::INVALID_PARAMS), "{error}");
        assert!(error["message"].as_str().unwrap().ends_with("not a folder"), "{error}");
    }
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn process_and_session_notices_reach_the_client_and_a_failed_load_sends_a_notice() {
    let place = Place::new(
        "rpc",
        "process_and_session_notices_reach_the_client_and_a_failed_load_sends_a_notice",
    );
    place.plugin("broken", "export function apply() { throw new Error('no luck'); }");
    place.plugin(
        "loud",
        "export function apply(ctx) { ctx.notify('info', 'hello'); }
         export function session(s) { s.notify('info', `opened in ${s.folder}`); }",
    );
    std::fs::write(
        place.paths.config.join("config.json"),
        r#"{ "plugins": ["loud", "broken"] }"#,
    )
    .unwrap();
    let mut client = Client::start(&place, Box::new(ScriptedTransport::default()));

    let hello = client
        .until(|message| message["method"] == "notice")
        .await
        .pop()
        .unwrap();
    let notice = client
        .until(|message| message["method"] == "notice")
        .await
        .pop()
        .unwrap();
    client.initialize().await;
    // The notice of the new session can come before or after the response.
    let id = client.request("session/new", settings(&place)).await;
    let mut messages: Vec<Value> = Vec::new();
    while !(messages.iter().any(|message| message["id"] == json!(id))
        && messages.iter().any(|message| message["method"] == "notice"))
    {
        messages.push(client.next().await);
    }
    let session = &messages.iter().find(|message| message["id"] == json!(id)).unwrap()["result"]["sessionId"];
    let opened = messages.iter().find(|message| message["method"] == "notice").unwrap();

    assert_eq!(
        hello["params"],
        json!({
            "level": "info",
            "source": "loud",
            "text": "hello",
        })
    );
    assert_eq!(
        opened["params"],
        json!({
            "sessionId": session,
            "level": "info",
            "source": "loud",
            "text": format!("opened in {}", std::fs::canonicalize(&place.work).unwrap().display()),
        })
    );
    assert_eq!(notice["params"]["level"], "error");
    assert_eq!(notice["params"]["source"], "host:yuke");
    let message = notice["params"]["text"].as_str().unwrap();
    assert!(
        message.starts_with("Plugin broken did not load: Error: no luck"),
        "{message}"
    );
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn each_bad_message_gets_the_error_code_of_its_fault() {
    let place = Place::new("rpc", "each_bad_message_gets_the_error_code_of_its_fault");
    let mut client = Client::start(&place, Box::new(ScriptedTransport::default()));

    let early = client.call("session/new", settings(&place)).await;
    client.initialize().await;
    let unknown = client.call("session/delete", json!({})).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    let bad_block = client
        .call(
            "session/input",
            json!({ "sessionId": session, "content": [{ "session/input": "hi" }] }),
        )
        .await;
    client.write("{ no json").await;
    let broken = client.next().await;
    client
        .write(r#"[{ "jsonrpc": "2.0", "id": 90, "method": "session/list", "params": {} }]"#)
        .await;
    let batch = client.next().await;
    client.write(r#"{ "jsonrpc": "2.0", "id": 91 }"#).await;
    let no_method = client.next().await;
    client
        .write(r#"{ "jsonrpc": "1.0", "id": 92, "method": "session/list", "params": {} }"#)
        .await;
    let old_version = client.next().await;

    assert_eq!(early.unwrap_err()["code"], json!(ResponseError::NOT_INITIALIZED));
    assert_eq!(unknown.unwrap_err()["code"], json!(ResponseError::METHOD_NOT_FOUND));
    assert_eq!(bad_block.unwrap_err()["code"], json!(ResponseError::INVALID_PARAMS));
    assert_eq!(broken["id"], Value::Null);
    assert_eq!(broken["error"]["code"], json!(ResponseError::PARSE_ERROR));
    assert_eq!(
        [&batch["id"], &batch["error"]["code"]],
        [&Value::Null, &json!(ResponseError::INVALID_REQUEST)]
    );
    assert_eq!(
        [&no_method["id"], &no_method["error"]["code"]],
        [&json!(91), &json!(ResponseError::INVALID_REQUEST)]
    );
    assert_eq!(
        [&old_version["id"], &old_version["error"]["code"]],
        [&json!(92), &json!(ResponseError::INVALID_REQUEST)]
    );
    client.end().await;
}

/// Save a session of `model` with one waiting input in the store of `place`, before a server runs.
async fn saved_session(place: &Place, provider: &str, model: &str) -> SessionId {
    let store: Arc<dyn Store> = Arc::new(place.store().await);
    let settings = SessionSettings {
        model: ModelReference {
            provider: provider.to_owned(),
            model: model.to_owned(),
        },
        settings: yuke_ai::RequestSettings::new(),
        folder: place.work.clone(),
    };
    let mut session = Session::new(
        Arc::clone(&store),
        settings,
        vec![PromptSection::new("base", "the prompt")],
        None,
    );
    session.save().await.unwrap();
    let input = Input::new(
        InputSource::User,
        InputKind::Message,
        vec![yuke_ai::Block::user_text("waiting")],
    )
    .unwrap();
    let id = session.id();
    store.accept_input(id, input).await.unwrap();
    id
}

/// A saved and closed session with the settings events 1 (folder `work`) and 2 (folder `other`), and the commits 3 to
/// 5 of one turn.
async fn closed_session_with_new_settings(place: &Place, client: &mut Client) -> Value {
    let session = client.call("session/new", settings(place)).await.unwrap()["sessionId"].clone();
    let other = place.work.join("other");
    std::fs::create_dir(&other).unwrap();
    let mut changed = settings(place);
    changed["sessionId"] = session.clone();
    changed["folder"] = json!(other);
    client.call("session/setSettings", changed).await.unwrap();
    client.request("session/input", input_params(&session, "first")).await;
    client.until(is_idle).await;
    client
        .call("session/close", json!({ "sessionId": session }))
        .await
        .unwrap();
    session
}

/// The `seq` of each saved event in `events`.
fn numbers(events: &[Value]) -> Vec<u64> {
    events.iter().filter_map(|event| event["seq"].as_u64()).collect()
}

#[tokio::test(flavor = "local")]
async fn a_tail_load_sends_the_current_settings_first_and_only_the_last_events() {
    let place = Place::new(
        "rpc",
        "a_tail_load_sends_the_current_settings_first_and_only_the_last_events",
    );
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::new([text_reply("one")]))).await;
    let session = closed_session_with_new_settings(&place, &mut client).await;

    let loaded = client.load(&session, json!({ "kind": "tail", "limit": 1 })).await;
    let reloaded = client.load(&session, json!({ "kind": "after", "after": 3 })).await;
    let empty = client.load(&session, json!({ "kind": "tail", "limit": 0 })).await;
    client.end().await;

    let updates: Vec<Value> = loaded
        .messages
        .iter()
        .map(|message| message["params"]["update"].clone())
        .collect();
    assert_eq!(updates[0]["kind"], "settings");
    assert_eq!(updates[0].get("seq"), None);
    assert_eq!(updates[0]["folder"], json!(place.work.join("other")));
    assert_eq!(numbers(&updates), [5]);
    let reloaded: Vec<Value> = reloaded
        .messages
        .iter()
        .map(|message| message["params"]["update"].clone())
        .collect();
    assert_eq!(reloaded[0]["folder"], json!(place.work.join("other")));
    assert_eq!(numbers(&reloaded), [4, 5]);
    let labels: Vec<String> = empty.messages.iter().filter_map(label).collect();
    assert_eq!(labels, ["live settings", "state idle", "response"]);
}

#[tokio::test(flavor = "local")]
async fn event_pages_go_back_to_the_first_event_and_leave_a_closed_session_closed() {
    let place = Place::new(
        "rpc",
        "event_pages_go_back_to_the_first_event_and_leave_a_closed_session_closed",
    );
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::new([text_reply("one")]))).await;
    let session = closed_session_with_new_settings(&place, &mut client).await;

    let mut pages = Vec::new();
    let mut before = None;
    loop {
        let mut params = json!({ "sessionId": session, "limit": 2 });
        if let Some(before) = before {
            params["before"] = json!(before);
        }
        let page = client.call("session/events", params).await.unwrap();
        let page = numbers(page["events"].as_array().unwrap());
        let Some(first) = page.first().copied() else { break };
        pages.push(page);
        before = Some(first);
    }
    let row = client
        .call("session/get", json!({ "sessionId": session }))
        .await
        .unwrap();
    let unknown = client
        .call(
            "session/events",
            json!({ "sessionId": SessionId::generate(), "limit": 2 }),
        )
        .await;
    client.end().await;

    assert_eq!(pages, [vec![4, 5], vec![2, 3], vec![1]]);
    assert_eq!(row["state"], "closed");
    assert_eq!(unknown.unwrap_err()["code"], json!(ResponseError::SESSION_NOT_FOUND));
}

#[tokio::test(flavor = "local")]
async fn a_load_only_reads_and_waiting_input_blocks_new_settings() {
    let place = Place::new("rpc", "a_load_only_reads_and_waiting_input_blocks_new_settings");
    let session = saved_session(&place, "minimax", "MiniMax-M3").await;
    let mut client = Client::initialized(&place, Box::new(Stalled)).await;

    let loaded = client.load(&json!(session), all_events()).await;
    let mut settings = settings(&place);
    settings["sessionId"] = json!(session);
    let id = client.request("session/setSettings", settings).await;
    let refused = client.until(|message| message["id"] == json!(id)).await;
    let reloaded = client
        .load(&json!(session), json!({ "kind": "after", "after": 1 }))
        .await;

    let labels: Vec<String> = loaded.messages.iter().filter_map(label).collect();
    assert_eq!(
        labels,
        ["live settings", "settings", "state idle", "inputAccepted", "response"]
    );
    // No turn started: the session is still idle, and the input still waits.
    assert!(
        !refused
            .iter()
            .chain(&reloaded.messages)
            .any(|message| message["params"]["update"]["state"] == "running")
    );
    assert_eq!(reloaded.state, "idle");
    // The session has one saved event, and the reload asked for the events after it.
    assert!(
        !reloaded
            .messages
            .iter()
            .any(|message| message["params"]["update"].get("seq").is_some()),
        "{:?}",
        reloaded.messages
    );
    assert_eq!(loaded.state, "idle");
    assert_eq!(loaded.pending.len(), 1);
    assert_eq!(loaded.pending[0]["content"][0]["text"], "waiting");
    assert_eq!(reloaded.pending, loaded.pending);
    assert_eq!(
        refused.last().unwrap()["error"]["code"],
        json!(ResponseError::TURN_ACTIVE)
    );
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_fork_that_has_no_credential_fails_and_leaves_no_session() {
    let place = Place::new("rpc", "a_fork_that_has_no_credential_fails_and_leaves_no_session");
    let source = saved_session(&place, "anthropic", "claude-sonnet-4-5").await;
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::default())).await;

    let forked = client.call("session/fork", json!({ "sessionId": source })).await;
    client.end().await;

    assert_eq!(forked.unwrap_err()["code"], json!(ResponseError::INVALID_PARAMS));
    let store = place.store().await;
    let page = store.list_sessions(None, None, None, 10).await.unwrap();
    let ids: Vec<_> = page.sessions.iter().map(|session| session.session_id).collect();
    assert_eq!(ids, [source]);
}

#[tokio::test(flavor = "local")]
async fn the_prompt_hook_leaves_the_saved_prompt_of_the_session() {
    let place = Place::new("rpc", "the_prompt_hook_leaves_the_saved_prompt_of_the_session");
    place.plugin(
        "counted",
        "let count = 0;
         export function session(s) {
           s.addHook('prompt.build', ({ sections }) => { count += 1; return { sections: { ...sections, turn: `number ${count}` } }; });
         }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["counted"] }"#).unwrap();
    let transport = ScriptedTransport::new([text_reply("one"), text_reply("two")]);
    let mut client = Client::initialized(&place, Box::new(transport.clone())).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    let id: SessionId = serde_json::from_value(session.clone()).unwrap();

    client.request("session/input", input_params(&session, "first")).await;
    client.until(is_idle).await;
    client.request("session/input", input_params(&session, "second")).await;
    client.until(is_idle).await;

    // The TypeScript tests check the requests. The test host of `yuke:test` does not show the store.
    assert!(transport.requests()[1].contains("number 2"));
    let saved = place.store().await.read_session(id).await.unwrap().prompt;
    let saved = yuke_agent::prompt_text(&saved);
    assert!(!saved.contains("number"), "{saved}");
    client.end().await;
}

// The request is an input of the plugin in the same turn: the model reads the notice, and the saved record keeps what
// the user saw.
#[tokio::test(flavor = "local")]
async fn a_plugin_sends_the_model_on_once_after_its_final_answer() {
    let place = Place::new("rpc", "a_plugin_sends_the_model_on_once_after_its_final_answer");
    place.plugin(
        "guard",
        "export function session(s) {
           s.addHook('round.after', ({ finishReason, continues }) =>
             finishReason === 'stop' && continues === 0 ? { continue: 'Run the tests.' } : undefined);
         }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["guard"] }"#).unwrap();
    let transport = ScriptedTransport::new([text_reply("done"), text_reply("tests pass")]);
    let mut client = Client::initialized(&place, Box::new(transport.clone())).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();

    client.request("session/input", input_params(&session, "fix it")).await;
    client.until(is_idle).await;
    let loaded = client.load(&session, all_events()).await;

    let requests = transport.requests();
    assert_eq!(requests.len(), 2);
    let notice = r#"<system_notification plugin=\"guard\">Run the tests.</system_notification>"#;
    assert!(requests[1].contains(notice), "{}", requests[1]);
    let commits: Vec<&Value> = loaded
        .messages
        .iter()
        .map(|message| &message["params"]["update"])
        .filter(|update| update["kind"] == "commit")
        .collect();
    let ends: Vec<&Value> = commits.iter().map(|commit| &commit["commit"]["end"]).collect();
    let (last, middle) = ends.split_last().unwrap();
    assert_eq!(middle, [&Value::Null; 4]);
    // The duration depends on the clock, so only its type is fixed.
    assert_eq!(
        (&last["kind"], &last["finishReason"], last["durationMs"].is_u64()),
        (&json!("completed"), &json!("stop"), true)
    );
    assert_eq!(
        commits[2]["consumed"],
        json!([{
            "id": 2,
            "source": { "kind": "plugin", "name": "guard" },
            "kind": "notification",
            "displayContent": [{ "kind": "userText", "text": "Run the tests." }],
            "blockCount": 1,
        }])
    );
    assert_eq!(
        commits[3]["commit"]["blocks"],
        json!([{ "kind": "assistantText", "text": "tests pass" }])
    );
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_skipped_skill_reaches_the_client_as_a_warning_of_the_new_session() {
    let place = Place::new("rpc", "a_skipped_skill_reaches_the_client");
    let skill = place.work.join(".agents/skills/broken");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"), "No frontmatter.").unwrap();
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::new([]))).await;

    let id = client.request("session/new", settings(&place)).await;
    let messages = client.until(|message| message["id"] == json!(id)).await;

    let session = &messages[messages.len() - 1]["result"]["sessionId"];
    let notice = &messages
        .iter()
        .find(|message| message["method"] == "notice")
        .expect("a notice comes before the answer")["params"];
    assert_eq!(&notice["sessionId"], session);
    assert_eq!(notice["level"], "warn");
    assert_eq!(
        notice["text"],
        format!(
            "yuke skipped the skill at {}: the file has no frontmatter",
            skill.join("SKILL.md").display()
        )
    );
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_close_ends_the_turn_keeps_waiting_input_and_a_load_opens_the_session_again() {
    let place = Place::new(
        "rpc",
        "a_close_ends_the_turn_keeps_waiting_input_and_a_load_opens_the_session_again",
    );
    let mut client = Client::initialized(&place, Box::new(Stalled)).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    client.request("session/input", input_params(&session, "first")).await;
    // The turn takes the waiting input when it starts, so the second input comes after its request.
    client
        .until(|message| message["params"]["update"]["kind"] == "draftStarted")
        .await;
    client
        .call("session/input", input_params(&session, "second"))
        .await
        .unwrap();

    let id = client.request("session/close", json!({ "sessionId": session })).await;
    let closed = client.until(|message| message["id"] == json!(id)).await;
    let refused = client.call("session/input", input_params(&session, "third")).await;
    let closed_again = client.call("session/close", json!({ "sessionId": session })).await;
    let loaded = client.load(&session, all_events()).await;

    let labels: Vec<String> = closed.iter().filter_map(label).collect();
    assert_eq!(labels.last().unwrap(), "response");
    // A turn that started after the close would stall, and the close would not answer.
    assert!(labels.contains(&"state idle".to_owned()), "{labels:?}");
    assert_eq!(closed.last().unwrap()["result"], json!({}));
    assert_eq!(refused.unwrap_err()["code"], json!(ResponseError::SESSION_NOT_FOUND));
    assert_eq!(
        closed_again.unwrap_err()["code"],
        json!(ResponseError::SESSION_NOT_FOUND)
    );
    assert_eq!(loaded.state, "idle");
    let pending: Vec<&Value> = loaded
        .pending
        .iter()
        .map(|input| &input["content"][0]["text"])
        .collect();
    assert_eq!(pending, [&json!("second")]);
    client.end().await;
}

/// The state of each row of `listed`, a `session/list` result, by session id.
fn states(listed: &Value) -> BTreeMap<String, String> {
    listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let id = row["sessionId"].as_str().unwrap().to_owned();
            (id, row["state"].as_str().unwrap().to_owned())
        })
        .collect()
}

#[tokio::test(flavor = "local")]
async fn a_closed_session_without_input_leaves_nothing_in_the_store() {
    let place = Place::new("rpc", "a_closed_session_without_input_leaves_nothing_in_the_store");
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::default())).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();

    client
        .call("session/close", json!({ "sessionId": session }))
        .await
        .unwrap();

    let listed = client.call("session/list", json!({})).await.unwrap();
    let loaded = client
        .call("session/load", json!({ "sessionId": session, "history": all_events() }))
        .await;
    client.end().await;
    assert_eq!(states(&listed), BTreeMap::new());
    assert_eq!(loaded.unwrap_err()["code"], json!(ResponseError::SESSION_NOT_FOUND));
    let folders = std::fs::read_dir(place.paths.data.join("sessions")).map_or(0, Iterator::count);
    assert_eq!(folders, 0);
}

#[tokio::test(flavor = "local")]
async fn the_first_input_saves_the_settings_that_changed_before_it_with_their_numbers() {
    let place = Place::new(
        "rpc",
        "the_first_input_saves_the_settings_that_changed_before_it_with_their_numbers",
    );
    let transport = ScriptedTransport::new([text_reply("one")]);
    let mut client = Client::initialized(&place, Box::new(transport)).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    let id: SessionId = serde_json::from_value(session.clone()).unwrap();
    let other = place.work.join("other");
    std::fs::create_dir(&other).unwrap();
    let mut changed = settings(&place);
    changed["sessionId"] = session.clone();
    changed["folder"] = json!(other);

    client.call("session/setSettings", changed).await.unwrap();
    client.request("session/input", input_params(&session, "first")).await;
    client.until(is_idle).await;
    client.end().await;

    let events = place
        .store()
        .await
        .load(id, EventPage::After(None))
        .await
        .unwrap()
        .events;
    let folders: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::Settings(settings) => Some((event.event_number, settings.folder.clone())),
            SessionEvent::Commit(_) => None,
        })
        .collect();
    assert_eq!(folders, [(EventNumber(1), place.work.clone()), (EventNumber(2), other)]);
}

#[tokio::test(flavor = "local")]
async fn the_list_and_a_get_give_each_saved_session_with_its_state() {
    let place = Place::new("rpc", "the_list_and_a_get_give_each_saved_session_with_its_state");
    let saved = saved_session(&place, "minimax", "MiniMax-M3").await;
    let mut client = Client::initialized(&place, Box::new(Stalled)).await;
    let running = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    client.request("session/input", input_params(&running, "hi")).await;
    client
        .until(|message| message["params"]["update"]["state"] == "running")
        .await;
    let idle = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();

    let listed = client.call("session/list", json!({})).await.unwrap();
    let row = client.call("session/get", json!({ "sessionId": saved })).await.unwrap();
    let idle_row = client.call("session/get", json!({ "sessionId": idle })).await.unwrap();
    let unknown = client
        .call("session/get", json!({ "sessionId": SessionId::generate() }))
        .await;
    client.notify("session/cancel", json!({ "sessionId": running })).await;
    client.until(is_idle).await;
    client.end().await;

    // The idle session has no input, so the store does not hold it.
    let expected = BTreeMap::from([
        (saved.to_string(), "closed".to_owned()),
        (running.as_str().unwrap().to_owned(), "running".to_owned()),
    ]);
    assert_eq!(states(&listed), expected);
    assert_eq!(idle_row["state"], "idle");
    assert_eq!(row["state"], "closed");
    assert_eq!(row["title"], "waiting");
    assert_eq!(row["folder"], json!(place.work));
    assert_eq!(unknown.unwrap_err()["code"], json!(ResponseError::SESSION_NOT_FOUND));
}

#[tokio::test(flavor = "local")]
async fn a_session_can_be_renamed_before_its_first_message_and_after_close() {
    let place = Place::new(
        "rpc",
        "a_session_can_be_renamed_before_its_first_message_and_after_close",
    );
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::default())).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();

    let renamed = client
        .call(
            "session/rename",
            json!({ "sessionId": session, "title": "  first   title " }),
        )
        .await;
    let row = client
        .call("session/get", json!({ "sessionId": session }))
        .await
        .unwrap();
    client
        .call("session/close", json!({ "sessionId": session }))
        .await
        .unwrap();
    client
        .call(
            "session/rename",
            json!({ "sessionId": session, "title": "closed title" }),
        )
        .await
        .unwrap();
    let closed_row = client
        .call("session/get", json!({ "sessionId": session }))
        .await
        .unwrap();
    client.end().await;

    assert_eq!(renamed.unwrap(), json!({}));
    assert_eq!(row["title"], "first title");
    assert_eq!(closed_row["title"], "closed title");
}

#[tokio::test(flavor = "local")]
async fn a_list_pages_by_cursor_in_one_folder_and_refuses_a_bad_cursor_or_limit() {
    let place = Place::new(
        "rpc",
        "a_list_pages_by_cursor_in_one_folder_and_refuses_a_bad_cursor_or_limit",
    );
    for _ in 0..3 {
        saved_session(&place, "minimax", "MiniMax-M3").await;
    }
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::default())).await;
    let work = json!(place.work);

    let first = client
        .call("session/list", json!({ "folder": work, "limit": 2 }))
        .await
        .unwrap();
    let cursor = first["nextCursor"].clone();
    let second = client
        .call("session/list", json!({ "folder": work, "limit": 2, "cursor": cursor }))
        .await
        .unwrap();
    let elsewhere = client
        .call("session/list", json!({ "folder": "/elsewhere" }))
        .await
        .unwrap();
    let mut refused = Vec::new();
    for params in [
        json!({ "cursor": "-1" }),
        json!({ "folder": work, "cursor": "not a cursor" }),
        json!({ "cursor": "18446744073709551616" }),
        json!({ "limit": 0 }),
        json!({ "limit": 101 }),
    ] {
        refused.push(client.call("session/list", params).await.unwrap_err()["code"].clone());
    }
    client.end().await;

    let ids: BTreeSet<String> = states(&first).into_keys().chain(states(&second).into_keys()).collect();
    assert_eq!(first["sessions"].as_array().unwrap().len(), 2);
    assert_eq!(second["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(second.get("nextCursor"), None);
    assert_eq!(ids.len(), 3);
    assert_eq!(elsewhere["sessions"], json!([]));
    assert_eq!(refused, vec![json!(ResponseError::INVALID_PARAMS); 5]);
}

#[tokio::test(flavor = "local")]
async fn a_remove_deletes_a_closed_session_keeps_its_fork_and_refuses_an_open_or_held_one() {
    let place = Place::new(
        "rpc",
        "a_remove_deletes_a_closed_session_keeps_its_fork_and_refuses_an_open_or_held_one",
    );
    let source = saved_session(&place, "minimax", "MiniMax-M3").await;
    let held = saved_session(&place, "minimax", "MiniMax-M3").await;
    let store = place.store().await;
    let (Opened { id: fork, .. }, _) = store.fork_session(source, None).await.unwrap();
    // This writer stands for another process that writes the session.
    let writer = store.open_session(held).await.unwrap();
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::default())).await;
    let open = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    // The rename saves the new session.
    client
        .call("session/rename", json!({ "sessionId": open, "title": "open" }))
        .await
        .unwrap();

    let removed = client.call("session/remove", json!({ "sessionId": source })).await;
    let again = client.call("session/remove", json!({ "sessionId": source })).await;
    let refused_open = client.call("session/remove", json!({ "sessionId": open })).await;
    let refused_held = client.call("session/remove", json!({ "sessionId": held })).await;
    client
        .call("session/close", json!({ "sessionId": open }))
        .await
        .unwrap();
    let closed = client.call("session/remove", json!({ "sessionId": open })).await;
    let listed = client.call("session/list", json!({})).await.unwrap();
    let fork_row = client.call("session/get", json!({ "sessionId": fork })).await.unwrap();
    client.end().await;
    drop(writer);

    assert_eq!(removed.unwrap(), json!({}));
    assert_eq!(again.unwrap_err()["code"], json!(ResponseError::SESSION_NOT_FOUND));
    assert_eq!(refused_open.unwrap_err()["code"], json!(ResponseError::SESSION_OPEN));
    assert_eq!(refused_held.unwrap_err()["code"], json!(ResponseError::SESSION_OWNED));
    assert_eq!(closed.unwrap(), json!({}));
    let expected = BTreeMap::from([
        (fork.to_string(), "closed".to_owned()),
        (held.to_string(), "closed".to_owned()),
    ]);
    assert_eq!(states(&listed), expected);
    assert_eq!(fork_row["forkOf"], json!(source));
}

#[tokio::test(flavor = "local")]
async fn process_and_session_events_of_a_plugin_reach_the_client_under_its_name() {
    let place = Place::new(
        "rpc",
        "process_and_session_events_of_a_plugin_reach_the_client_under_its_name",
    );
    place.plugin(
        "todo",
        "export function apply(ctx) { ctx.sendClientEvent('ready', { version: 1 }); }
         export function session(s) { s.sendClientEvent('changed', ['milk']); }",
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["todo"] }"#).unwrap();
    let mut client = Client::start(&place, Box::new(ScriptedTransport::default()));

    let ready = client
        .until(|message| message["method"] == "extension/event")
        .await
        .pop()
        .unwrap();
    client.initialize().await;
    // The event of the new session can come before or after the response.
    let id = client.request("session/new", settings(&place)).await;
    let mut messages: Vec<Value> = Vec::new();
    while !(messages.iter().any(|message| message["id"] == json!(id))
        && messages.iter().any(|message| message["method"] == "extension/event"))
    {
        messages.push(client.next().await);
    }
    let session = &messages.iter().find(|message| message["id"] == json!(id)).unwrap()["result"]["sessionId"];
    let changed = messages
        .iter()
        .find(|message| message["method"] == "extension/event")
        .unwrap();

    assert_eq!(
        ready["params"],
        json!({ "extension": "todo", "event": "ready", "data": { "version": 1 } })
    );
    assert_eq!(
        changed["params"],
        json!({ "sessionId": session, "extension": "todo", "event": "changed", "data": ["milk"] })
    );
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_put_blob_reaches_the_model_in_an_input_and_reads_back_after_the_close() {
    let place = Place::new(
        "rpc",
        "a_put_blob_reaches_the_model_in_an_input_and_reads_back_after_the_close",
    );
    let transport = ScriptedTransport::new([text_reply("seen")]);
    let mut client = Client::initialized(&place, Box::new(transport.clone())).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();

    // "AQID" is the base64 of the bytes 1, 2, 3.
    let blob = client
        .call("blob/put", json!({ "sessionId": session, "data": "AQID" }))
        .await
        .unwrap();
    let content =
        json!([{ "kind": "userText", "text": "see" }, { "kind": "media", "blob": blob, "mimeType": "image/png" }]);
    client
        .request("session/input", json!({ "sessionId": session, "content": content }))
        .await;
    client.until(is_idle).await;
    client
        .call("session/close", json!({ "sessionId": session }))
        .await
        .unwrap();
    let read = client
        .call("blob/get", json!({ "sessionId": session, "blob": blob }))
        .await;
    client.end().await;

    assert_eq!(blob["len"], json!(3));
    let request = &transport.requests()[0];
    assert!(request.contains("AQID"), "{request}");
    assert_eq!(read.unwrap(), json!({ "data": "AQID" }));
}

#[tokio::test(flavor = "local")]
async fn a_blob_request_refuses_bad_base64_and_an_unknown_blob_or_session() {
    let place = Place::new(
        "rpc",
        "a_blob_request_refuses_bad_base64_and_an_unknown_blob_or_session",
    );
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::default())).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    let unknown_blob = json!({ "digest": "00".repeat(32), "len": 3 });
    // A blob saves the new session.
    client
        .call("blob/put", json!({ "sessionId": session, "data": "AQID" }))
        .await
        .unwrap();

    let not_base64 = client
        .call("blob/put", json!({ "sessionId": session, "data": "AQ*D" }))
        .await;
    let no_blob = client
        .call("blob/get", json!({ "sessionId": session, "blob": unknown_blob }))
        .await;
    let no_session = client
        .call(
            "blob/get",
            json!({ "sessionId": SessionId::generate(), "blob": unknown_blob }),
        )
        .await;
    client.end().await;

    let not_base64 = not_base64.unwrap_err();
    assert_eq!(not_base64["code"], json!(ResponseError::INVALID_PARAMS));
    let message = not_base64["message"].as_str().unwrap();
    assert!(message.contains("the data is not standard base64"), "{message}");
    assert_eq!(no_blob.unwrap_err()["code"], json!(ResponseError::BLOB_NOT_FOUND));
    assert_eq!(no_session.unwrap_err()["code"], json!(ResponseError::SESSION_NOT_FOUND));
}
