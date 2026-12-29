//! The reload of the config: plugins, providers, skills, and the cleanups of the old and the new plugins.

use super::*;

/// The source of a plugin that defines the tool `name`.
fn tool_plugin(name: &str) -> String {
    format!(
        "export function session(s) {{
           s.tools.add({{
             name: '{name}', description: 'A tool.', concurrency: 'serial',
             inputSchema: {{ type: 'object', properties: {{}} }},
             execute: async () => 'done',
           }});
         }}"
    )
}

#[tokio::test(flavor = "local")]
async fn after_a_reload_the_next_turn_of_an_open_session_has_the_tools_of_the_changed_plugin() {
    let place = Place::new("rpc", "reload_tools");
    place.plugin("tools", &tool_plugin("alpha"));
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["tools"] }"#).unwrap();
    let transport = ScriptedTransport::new([text_reply("one"), text_reply("two")]);
    let mut client = Client::initialized(&place, Box::new(transport.clone())).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    turn(&mut client, &session, "first").await;
    place.plugin("tools", &tool_plugin("beta"));

    let reloaded = client.call("profile/reload", json!({})).await;
    turn(&mut client, &session, "second").await;

    assert_eq!(reloaded, Ok(json!({})));
    let requests = transport.requests();
    assert!(requests[0].contains(r#""name":"alpha""#), "{}", requests[0]);
    assert!(
        requests[1].contains(r#""name":"beta""#) && !requests[1].contains(r#""name":"alpha""#),
        "{}",
        requests[1]
    );
    // The new runtime has the tools of yuke too.
    assert!(requests[1].contains(r#""name":"read""#), "{}", requests[1]);
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_plugin_gets_the_options_of_its_config_item_and_a_reload_reads_them_again() {
    let place = Place::new("rpc", "reload_options");
    place.plugin(
        "tools",
        "export const optionsSchema = {
           type: 'object', properties: { name: { type: 'string' } }, required: ['name'],
         };
         export function session(s) {
           s.tools.add({
             name: s.options.name, description: 'A tool.', concurrency: 'serial',
             inputSchema: { type: 'object', properties: {} },
             execute: async () => 'done',
           });
         }",
    );
    let config = |name: &str| {
        let config = json!({ "plugins": [{ "path": "tools", "options": { "name": name } }] });
        std::fs::write(place.paths.config.join("config.json"), config.to_string()).unwrap();
    };
    config("alpha");
    let transport = ScriptedTransport::new([text_reply("one"), text_reply("two")]);
    let mut client = Client::initialized(&place, Box::new(transport.clone())).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    turn(&mut client, &session, "first").await;
    config("beta");

    let reloaded = client.call("profile/reload", json!({})).await;
    turn(&mut client, &session, "second").await;

    assert_eq!(reloaded, Ok(json!({})));
    let requests = transport.requests();
    assert!(requests[0].contains(r#""name":"alpha""#), "{}", requests[0]);
    assert!(
        requests[1].contains(r#""name":"beta""#) && !requests[1].contains(r#""name":"alpha""#),
        "{}",
        requests[1]
    );
    client.end().await;
}

/// A place with the plugin `tools`, a client with a stalled turn, and its session. The plugin then changes to `beta`.
async fn stalled_turn(name: &str) -> (Place, Client, Value) {
    let place = Place::new("rpc", name);
    place.plugin("tools", &tool_plugin("alpha"));
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["tools"] }"#).unwrap();
    let mut client = Client::initialized(&place, Box::new(Stalled)).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    client.request("session/input", input_params(&session, "wait")).await;
    client
        .until(|message| message["params"]["update"]["state"] == "running")
        .await;
    (place, client, session)
}

const WAITS: &str = "The reload waits for the running turns";

#[tokio::test(flavor = "local")]
async fn a_reload_waits_for_the_running_turn_and_tells_it_before_its_response() {
    let (_place, mut client, session) = stalled_turn("reload_waits").await;

    let reload = client.request("profile/reload", json!({})).await;
    client.until(|message| message["params"]["text"] == WAITS).await;
    // A plugin request of the client does not wait for the turn, and neither does another session.
    let listed = client.request("plugin/list", json!({})).await;
    let before = client.until(|message| is_response(message, listed)).await;
    client.notify("session/cancel", json!({ "sessionId": session })).await;
    let after = client.until(|message| is_response(message, reload)).await;

    assert!(!before.iter().any(|message| is_response(message, reload)));
    let at = |holds: &dyn Fn(&Value) -> bool| after.iter().position(holds).unwrap();
    let idle = at(&|message| is_idle(message));
    let reloaded = at(&|message| message["method"] == "profile/reloaded");
    assert!(idle < reloaded && reloaded < after.len() - 1, "{after:?}");
    assert_eq!(after.last().unwrap()["result"], json!({}));
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_cancelled_reload_stops_its_wait_and_changes_nothing() {
    let (_place, mut client, session) = stalled_turn("reload_cancelled").await;
    let reload = client.request("profile/reload", json!({})).await;
    client.until(|message| message["params"]["text"] == WAITS).await;

    client.notify("request/cancel", json!({ "requestId": reload })).await;
    let ended = client.until(|message| is_response(message, reload)).await;
    client.notify("session/cancel", json!({ "sessionId": session })).await;
    client.until(is_idle).await;
    let listed = client.request("plugin/list", json!({})).await;
    let later = client.until(|message| is_response(message, listed)).await;

    assert_eq!(
        ended.last().unwrap()["error"]["code"],
        json!(ResponseError::REQUEST_CANCELLED)
    );
    assert!(!later.iter().any(|message| message["method"] == "profile/reloaded"));
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn the_shutdown_does_not_wait_for_a_reload_that_waits_for_a_turn() {
    let (_place, mut client, _session) = stalled_turn("reload_shutdown").await;
    client.request("profile/reload", json!({})).await;
    client.until(|message| message["params"]["text"] == WAITS).await;

    tokio::time::timeout(Duration::from_secs(10), client.end())
        .await
        .unwrap();
}

/// Send a reload whose plugin load hangs, and then the two kinds of requests that wait for it: one for the plugins, and
/// the first input of a session. The input goes to the empty session of `client`.
async fn hanging_reload(place: &Place, client: &mut Client) {
    let session = client.call("session/new", settings(place)).await.unwrap()["sessionId"].clone();
    place.use_plugins(&["older", "stuck"]);
    client.request("profile/reload", json!({})).await;
    place.until_written("loading").await;
    client.request("plugin/list", json!({})).await;
    client.request("session/input", input_params(&session, "hi")).await;
    // The server answers the later request of another session, so it has the two before it.
    client.call("session/list", json!({})).await.unwrap();
}

#[tokio::test(flavor = "local")]
async fn the_shutdown_ends_a_reload_that_hangs_and_the_requests_that_wait_for_it() {
    let place = Place::new("rpc", "reload_hangs_shutdown");
    place.hanging_plugins();
    place.use_plugins(&["older"]);
    let listening = Listening::start(&place, Box::new(Stalled));
    let mut client = connected(&listening).await;
    hanging_reload(&place, &mut client).await;

    listening.stop().await;

    assert!(place.work.join("cleaned").exists());
}

#[tokio::test(flavor = "local")]
async fn the_end_of_stdin_ends_a_reload_that_hangs_and_the_requests_that_wait_for_it() {
    let place = Place::new("rpc", "reload_hangs_input_end");
    place.hanging_plugins();
    place.use_plugins(&["older"]);
    let mut client = Client::start_draining(&place, Duration::from_millis(100));
    client.initialize().await;
    hanging_reload(&place, &mut client).await;

    client.end().await;

    assert!(place.work.join("cleaned").exists());
}

#[tokio::test(flavor = "local")]
async fn a_bad_config_fails_the_reload_and_keeps_the_old_plugins() {
    let place = Place::new("rpc", "reload_bad_config");
    place.plugin("tools", &tool_plugin("alpha"));
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["tools"] }"#).unwrap();
    let transport = ScriptedTransport::new([text_reply("one")]);
    let mut client = Client::initialized(&place, Box::new(transport.clone())).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    std::fs::write(place.paths.config.join("config.json"), "{").unwrap();

    let refused = client.call("profile/reload", json!({})).await.unwrap_err();
    turn(&mut client, &session, "first").await;

    assert_eq!(refused["code"], ResponseError::INVALID_PARAMS);
    assert!(transport.requests()[0].contains(r#""name":"alpha""#));
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_reload_loads_the_plugins_that_load_and_one_notice_names_the_others() {
    let place = Place::new("rpc", "reload_broken_plugin");
    place.plugin("tools", &tool_plugin("alpha"));
    place.plugin("other", &tool_plugin("beta"));
    std::fs::write(
        place.paths.config.join("config.json"),
        r#"{ "plugins": ["tools", "other"] }"#,
    )
    .unwrap();
    let transport = ScriptedTransport::new([text_reply("one")]);
    let mut client = Client::initialized(&place, Box::new(transport.clone())).await;
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    // The edits make two plugins fail to load, and add a working one.
    place.plugin("tools", "export function session(s) {");
    place.plugin("other", "export function session(s) {");
    place.plugin("fresh", &tool_plugin("gamma"));
    std::fs::write(
        place.paths.config.join("config.json"),
        r#"{ "plugins": ["tools", "other", "fresh"] }"#,
    )
    .unwrap();

    let id = client.request("profile/reload", json!({})).await;
    let reloaded = client.until(|message| is_response(message, id)).await;
    turn(&mut client, &session, "first").await;

    assert_eq!(reloaded.last().unwrap()["result"], json!({}));
    let notices: Vec<&Value> = reloaded
        .iter()
        .filter(|message| message["method"] == "notice")
        .map(|message| &message["params"]["text"])
        .collect();
    assert_eq!(
        notices,
        ["2 plugins did not load: tools, other · /plugins or `yuke plugin list` shows why"]
    );
    let request = &transport.requests()[0];
    assert!(
        request.contains(r#""name":"gamma""#) && !request.contains(r#""name":"alpha""#),
        "{request}"
    );
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_session_after_a_reload_has_a_new_provider_and_the_skills_of_a_new_plugin_folder() {
    let place = Place::new("rpc", "reload_profile");
    std::fs::create_dir_all(&place.paths.config).unwrap();
    let transport = ScriptedTransport::new([text_reply("one")]);
    let mut client = Client::initialized(&place, Box::new(transport.clone())).await;
    let mut local = settings(&place);
    local["model"] = json!({ "provider": "local", "model": "small" });
    let before = client.call("session/new", local.clone()).await;
    std::fs::write(
        place.paths.config.join("providers.json"),
        r#"{ "providers": [{
            "id": "local", "baseUrl": "http://127.0.0.1:8080/v1",
            "endpoints": [{ "protocol": "anthropic_messages" }],
            "models": [{ "id": "small", "limits": { "maxOutputTokens": 4096 } }]
        }] }"#,
    )
    .unwrap();
    place.plugin("charts", "export function session(s) {}");
    let skill = place.paths.config.join("charts/skills/charts");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: charts\ndescription: Draw charts.\n---\n",
    )
    .unwrap();
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["charts"] }"#).unwrap();

    client.call("profile/reload", json!({})).await.unwrap();
    let session = client.call("session/new", local).await.unwrap()["sessionId"].clone();
    turn(&mut client, &session, "hi").await;

    assert!(before.is_err(), "{before:?}");
    assert_eq!(transport.urls(), ["http://127.0.0.1:8080/v1/messages"]);
    assert!(transport.requests()[0].contains("<name>charts</name>"));
    client.end().await;
}

// The old plugins close during the reload, so the cleanup of each one runs once.
#[tokio::test(flavor = "local")]
async fn a_reload_runs_the_cleanups_of_the_old_plugins() {
    let place = Place::new("rpc", "reload_cleanups");
    let marks = place.work.join("marks");
    let source = format!(
        "import {{ writeTextFile, readTextFile }} from 'yuke:fs';
         const mark = async (text) => {{
           const before = await readTextFile('{marks}').catch(() => '');
           await writeTextFile('{marks}', before + text + '\\n');
         }};
         export function apply(ctx) {{ return () => mark('apply ended'); }}
         export function session(s) {{ return () => mark('session ended'); }}",
        marks = marks.display()
    );
    place.plugin("marker", &source);
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["marker"] }"#).unwrap();
    let mut client = Client::initialized(&place, Box::new(ScriptedTransport::new([]))).await;
    client.call("session/new", settings(&place)).await.unwrap();

    client.call("profile/reload", json!({})).await.unwrap();

    assert_eq!(std::fs::read_to_string(&marks).unwrap(), "session ended\napply ended\n");
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn a_bad_providers_file_fails_the_reload_and_keeps_the_old_providers() {
    let place = Place::new("rpc", "reload_bad_providers");
    let transport = ScriptedTransport::new([text_reply("one")]);
    let mut client = Client::initialized(&place, Box::new(transport.clone())).await;
    std::fs::create_dir_all(&place.paths.config).unwrap();
    std::fs::write(place.paths.config.join("providers.json"), "{").unwrap();

    let refused = client.call("profile/reload", json!({})).await.unwrap_err();
    let session = client.call("session/new", settings(&place)).await.unwrap()["sessionId"].clone();
    turn(&mut client, &session, "hi").await;

    assert_eq!(refused["code"], ResponseError::INVALID_PARAMS);
    assert_eq!(transport.requests().len(), 1);
    client.end().await;
}

// The new plugins load after the swap of the providers, so their `apply` can call a model of the new providers.
#[tokio::test(flavor = "local")]
async fn the_apply_of_a_new_plugin_can_call_a_model_of_the_new_providers() {
    let place = Place::new("rpc", "reload_apply_providers");
    std::fs::create_dir_all(&place.paths.config).unwrap();
    let transport = ScriptedTransport::new([text_reply("from apply")]);
    let mut client = Client::initialized(&place, Box::new(transport.clone())).await;
    std::fs::write(
        place.paths.config.join("providers.json"),
        r#"{ "providers": [{
            "id": "local", "baseUrl": "http://127.0.0.1:8080/v1",
            "endpoints": [{ "protocol": "anthropic_messages" }],
            "models": [{ "id": "small", "limits": { "maxOutputTokens": 4096 } }]
        }] }"#,
    )
    .unwrap();
    let answer = place.work.join("answer");
    place.plugin(
        "asker",
        &format!(
            "import {{ generateText }} from 'yuke:ai';
             import {{ writeTextFile }} from 'yuke:fs';
             export async function apply(ctx) {{
               const answer = await generateText({{ model: {{ provider: 'local', model: 'small' }}, prompt: 'hi' }});
               await writeTextFile('{}', answer.text);
             }}",
            answer.display()
        ),
    );
    std::fs::write(place.paths.config.join("config.json"), r#"{ "plugins": ["asker"] }"#).unwrap();

    client.call("profile/reload", json!({})).await.unwrap();

    assert_eq!(std::fs::read_to_string(&answer).unwrap(), "from apply");
    assert_eq!(transport.urls(), ["http://127.0.0.1:8080/v1/messages"]);
    client.end().await;
}
