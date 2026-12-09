//! Catalog refresh through the RPC transport with loopback endpoints.

use yuke_http::testing::{Answer, listen, serve};

use super::*;

const PUBLIC_MODEL: &str = "runtime-claude";
const OVERRIDE: &str = "local-override";
fn response(body: &Value) -> Answer {
    Answer {
        status: 200,
        body: body.to_string().into_bytes(),
        headers: vec![("Cache-Control", "max-age=300"), ("ETag", "\"catalog\"")],
        ..Answer::default()
    }
}

fn public(name: &str) -> Value {
    json!({
        "catalog_rev": name,
        "providers": [
            {"id": "anthropic", "base_url": "https://ignored.test", "auth": {"kind": "ignored"}, "models": [
                {"id": PUBLIC_MODEL, "name": name, "upstream_id": "new-claude-wire", "protocol": "anthropic_messages",
                 "limits": {"context_window": 94000, "max_output_tokens": 4000},
                 "cost": [{"min_prompt_tokens": 0, "input": 2.5}, {"min_prompt_tokens": 64000, "input": 4.5}],
                 "flags": {"supports_tools": true}, "modalities": {"input": ["text", "image", "future"], "output": ["text"]}},
                {"id": OVERRIDE, "name": "Remote override", "upstream_id": "remote-override", "protocol": "anthropic_messages",
                 "limits": {"max_output_tokens": 500}},
                {"id": "wrong-protocol", "name": "Wrong protocol", "upstream_id": "wrong-wire", "protocol": "openai_responses"},
                {"id": "future-protocol", "name": "Future protocol", "upstream_id": "future-wire", "protocol": "future_protocol"}
            ]},
            {"id": "unknown-provider", "models": [{"id": "unknown", "name": "Unknown", "upstream_id": "unknown", "protocol": "openai_responses"}]}
        ]
    })
}

async fn models(client: &mut Client, id: &str) -> Vec<Value> {
    let result = client.call("catalog/list", json!({})).await.unwrap();
    result["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["id"] == id)
        .map_or_else(Vec::new, |provider| provider["models"].as_array().unwrap().clone())
}

async fn wait_for_model(client: &mut Client, provider: &str, model: &str) -> Vec<Value> {
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let rows = models(client, provider).await;
            if rows.iter().any(|row| row["id"] == model) {
                break rows;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the model never entered the effective catalog")
}

fn model_settings(place: &Place, provider: &str, model: &str) -> Value {
    let mut settings = settings(place);
    settings["model"] = json!({"provider": provider, "model": model});
    settings
}

#[tokio::test(flavor = "local")]
async fn public_refresh_keeps_local_routes_and_overrides_and_preserves_a_valid_offline_catalog() {
    let place = Place::new("rpc", "public_catalog_refresh");
    std::fs::create_dir_all(&place.paths.config).unwrap();
    std::fs::write(
        place.paths.config.join("providers.json"),
        json!({
            "providers": [{"id": "anthropic", "models": [{
                "id": OVERRIDE, "name": "Local name", "limits": {"maxOutputTokens": 600}
            }]}]
        })
        .to_string(),
    )
    .unwrap();
    assert!(yuke_ai::catalog::resolve(&format!("anthropic/{PUBLIC_MODEL}")).is_err());

    let (port, server) = serve(vec![
        response(&public("First name")),
        response(&public("New name")),
        Answer {
            status: 304,
            ..Answer::default()
        },
        response(&json!({"catalog_rev": "malformed", "providers": [{"id": "anthropic"}]})),
    ])
    .await;
    let endpoint = format!("http://127.0.0.1:{port}/v1/catalog?executable=true");
    let transport = ScriptedTransport::new([text_reply("Reply")]);
    let mut machine = place.machine(
        Box::new(|name| (name == "ANTHROPIC_API_KEY").then(|| "test-key".into())),
        Box::new(transport.clone()),
    );
    machine.catalog_url = Some(endpoint.clone());
    let mut client = Client::start_machine(machine);
    client.initialize().await;
    let rows = wait_for_model(&mut client, "anthropic", PUBLIC_MODEL).await;
    assert_eq!(
        rows.iter().find(|row| row["id"] == PUBLIC_MODEL).unwrap()["name"],
        "First name"
    );
    assert_eq!(
        client.call("catalog/refresh", json!({})).await.unwrap(),
        json!({"errors": []})
    );
    assert_eq!(
        client.call("catalog/refresh", json!({})).await.unwrap(),
        json!({"errors": []})
    );
    let result = client.call("catalog/refresh", json!({})).await.unwrap();
    assert!(result["errors"][0].as_str().unwrap().contains("invalid catalog JSON"));
    let rows = models(&mut client, "anthropic").await;
    let new = rows.iter().find(|row| row["id"] == PUBLIC_MODEL).unwrap();
    assert_eq!(new["name"], "New name");
    assert_eq!(new["contextWindow"], 94000);
    assert_eq!(new["maxOutputTokens"], 4000);
    assert_eq!(new["input"], json!(["text", "image"]));
    assert_eq!(new["tools"], true);
    assert_eq!(
        new["cost"],
        json!([{"minPromptTokens": 0, "input": 2.5}, {"minPromptTokens": 64000, "input": 4.5}])
    );
    let local = rows.iter().find(|row| row["id"] == OVERRIDE).unwrap();
    assert_eq!(local["name"], "Local name");
    assert_eq!(local["maxOutputTokens"], 600);
    assert!(
        !rows
            .iter()
            .any(|row| row["id"] == "wrong-protocol" || row["id"] == "future-protocol")
    );

    let session = client
        .call("session/new", model_settings(&place, "anthropic", PUBLIC_MODEL))
        .await
        .unwrap();
    client
        .request("session/input", input_params(&session["sessionId"], "hi"))
        .await;
    client.until(is_idle).await;
    client.end().await;
    assert_eq!(transport.urls(), ["https://api.anthropic.com/v1/messages"]);
    assert_eq!(
        serde_json::from_str::<Value>(&transport.requests()[0]).unwrap()["model"],
        "new-claude-wire"
    );
    let seen = server.await.unwrap();
    assert!(
        seen.iter()
            .all(|request| request.target == "/v1/catalog?executable=true"
                && request.values("authorization").is_empty()
                && request.values("x-api-key").is_empty())
    );
    assert_eq!(seen[2].values("if-none-match"), ["\"catalog\""]);

    assert_offline_public_model(&place, endpoint).await;
}

async fn assert_offline_public_model(place: &Place, endpoint: String) {
    let mut machine = place.machine(
        Box::new(|name| (name == "ANTHROPIC_API_KEY").then(|| "test-key".into())),
        Box::new(ScriptedTransport::default()),
    );
    machine.catalog_url = Some(endpoint);
    let mut offline = Client::start_machine(machine);
    offline.initialize().await;
    assert!(
        models(&mut offline, "anthropic")
            .await
            .iter()
            .any(|row| row["id"] == PUBLIC_MODEL && row["name"] == "New name")
    );
    assert_ne!(
        offline.call("catalog/refresh", json!({})).await.unwrap()["errors"],
        json!([])
    );
    assert!(
        offline
            .call("session/new", model_settings(place, "anthropic", PUBLIC_MODEL))
            .await
            .is_ok()
    );
    offline.end().await;
}

#[tokio::test(flavor = "local")]
async fn startup_and_shutdown_do_not_wait_for_a_catalog_reply() {
    let place = Place::new("rpc", "startup_catalog_refresh");
    let (port, server) = listen(Answer {
        silent: true,
        ..Answer::default()
    })
    .await;
    let mut machine = place.machine(
        Box::new(|name| (name == "ANTHROPIC_API_KEY").then(|| "test-key".into())),
        Box::new(ScriptedTransport::default()),
    );
    machine.catalog_url = Some(format!("http://127.0.0.1:{port}/catalog"));
    let mut client = Client::start_machine(machine);
    tokio::time::timeout(Duration::from_secs(3), async {
        client.initialize().await;
        assert_ne!(models(&mut client, "anthropic").await, Vec::<Value>::new());
        client.end().await;
        assert_eq!(server.await.unwrap().target, "/catalog");
    })
    .await
    .expect("startup or shutdown waited for the network deadline");
}
