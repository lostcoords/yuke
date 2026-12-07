//! Catalog refresh through the RPC transport with loopback endpoints.

use yuke_ai::scripted::ScriptedAnswer;
use yuke_http::testing::{Answer, listen, serve};

use super::*;
use crate::runtime_catalog::Endpoints;

const PUBLIC_MODEL: &str = "runtime-claude";
const OVERRIDE: &str = "local-override";
const ACCOUNT_MODEL: &str = "account-only";
const HIDDEN_MODEL: &str = "account-hidden";
const SECOND_MODEL: &str = "other-account-only";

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

fn codex_model(slug: &str, visibility: &str, priority: i32) -> Value {
    json!({
        "slug": slug, "display_name": format!("Name of {slug}"),
        "visibility": visibility, "priority": priority,
        "context_window": 64000, "max_context_window": 999_999,
        "truncation_policy": {"mode": "tokens", "limit": 1234},
        "supported_reasoning_levels": [{"effort": "ultra", "description": "Do more reasoning"}],
        "input_modalities": ["text", "image"]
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
    let endpoints = Endpoints {
        public: Some(format!("http://127.0.0.1:{port}/v1/catalog?executable=true")),
        codex: None,
    };
    let transport = ScriptedTransport::new([text_reply("Reply")]);
    let mut machine = place.machine(
        Box::new(|name| (name == "ANTHROPIC_API_KEY").then(|| "test-key".into())),
        Box::new(transport.clone()),
    );
    machine.catalog_endpoints = endpoints.clone();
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

    assert_offline_public_model(&place, endpoints).await;
}

async fn assert_offline_public_model(place: &Place, endpoints: Endpoints) {
    let mut machine = place.machine(
        Box::new(|name| (name == "ANTHROPIC_API_KEY").then(|| "test-key".into())),
        Box::new(ScriptedTransport::default()),
    );
    machine.catalog_endpoints = endpoints;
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
    machine.catalog_endpoints.public = Some(format!("http://127.0.0.1:{port}/catalog"));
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

async fn push(client: &mut Client, token: &str, account: &str) {
    let expires_at = crate::auth::millis(std::time::SystemTime::now()) + 3_600_000;
    client
        .call(
            "credential/update",
            json!({
                "provider": "openai-codex", "accessToken": token, "accountId": account, "expiresAt": expires_at
            }),
        )
        .await
        .unwrap();
}

#[tokio::test(flavor = "local")]
async fn account_discovery_uses_pushed_credentials_and_keeps_hidden_models_resolvable_only_in_their_scope() {
    let place = Place::new("rpc", "account_catalog_refresh");
    configure_account_override(&place);
    assert!(yuke_ai::catalog::resolve(&format!("openai-codex/{ACCOUNT_MODEL}")).is_err());

    let mut no_store = response(&json!({"models": [codex_model(SECOND_MODEL, "list", 0)]}));
    no_store.headers = vec![("Cache-Control", "no-store")];
    let (port, server) = serve(vec![
        response(&json!({"models": [
            codex_model(OVERRIDE, "hide", 0),
            codex_model(HIDDEN_MODEL, "hide", 1),
            codex_model(ACCOUNT_MODEL, "list", 10)
        ]})),
        no_store,
        Answer {
            status: 503,
            ..Answer::default()
        },
    ])
    .await;
    let transport = ScriptedTransport::default();
    transport.push_answer(ScriptedAnswer::Text {
        text: "Account reply".to_owned(),
        input_tokens: 12,
    });
    let mut machine = place.machine(
        Box::new(|name| (name == "ANTHROPIC_API_KEY").then(|| "test-key".into())),
        Box::new(transport.clone()),
    );
    machine.catalog_endpoints.codex = Some(format!(
        "http://127.0.0.1:{port}/backend-api/codex/models?client_version=0.162.1"
    ));
    let mut client = Client::start_machine(machine);
    client.initialize().await;

    push(&mut client, "token-a", "account-a").await;
    let rows = wait_for_model(&mut client, "openai-codex", ACCOUNT_MODEL).await;
    let visible = rows
        .iter()
        .filter(|row| row["hidden"] == false)
        .map(|row| row["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(visible, [ACCOUNT_MODEL, OVERRIDE]);
    let new = rows.iter().find(|row| row["id"] == ACCOUNT_MODEL).unwrap();
    assert_eq!(new["contextWindow"], 64000);
    assert!(new.get("maxOutputTokens").is_none());
    assert_eq!(new["cost"], json!([{"minPromptTokens": 0}]));
    assert_account_request(&mut client, &place, new, &transport).await;
    assert!(
        client
            .call("session/new", model_settings(&place, "openai-codex", HIDDEN_MODEL))
            .await
            .is_ok()
    );
    let fallback = rows
        .iter()
        .find(|row| row["id"] != ACCOUNT_MODEL && row["id"] != HIDDEN_MODEL && row["id"] != OVERRIDE)
        .unwrap();
    assert_eq!(fallback["hidden"], true);
    assert!(
        client
            .call(
                "session/new",
                model_settings(&place, "openai-codex", fallback["id"].as_str().unwrap())
            )
            .await
            .is_ok()
    );

    push(&mut client, "token-b", "account-b").await;
    let rows = wait_for_model(&mut client, "openai-codex", SECOND_MODEL).await;
    assert!(
        !rows
            .iter()
            .any(|row| row["id"] == ACCOUNT_MODEL || row["id"] == HIDDEN_MODEL)
    );
    assert!(
        client
            .call("session/new", model_settings(&place, "openai-codex", ACCOUNT_MODEL))
            .await
            .is_err()
    );

    push(&mut client, "token-a-new", "account-a").await;
    let rows = wait_for_model(&mut client, "openai-codex", ACCOUNT_MODEL).await;
    assert!(!rows.iter().any(|row| row["id"] == SECOND_MODEL));
    let seen = tokio::time::timeout(Duration::from_secs(4), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen[0].values("authorization"), ["Bearer token-a"]);
    assert_eq!(seen[0].values("chatgpt-account-id"), ["account-a"]);
    assert_eq!(seen[1].values("authorization"), ["Bearer token-b"]);
    assert_eq!(seen[1].values("chatgpt-account-id"), ["account-b"]);
    assert_eq!(seen[1].values("if-none-match"), [] as [&str; 0]);
    assert_eq!(seen[2].values("authorization"), ["Bearer token-a-new"]);
    assert_eq!(seen[2].values("if-none-match"), ["\"catalog\""]);
    let disk = std::fs::read_to_string(place.paths.cache.join("codex-models.json")).unwrap();
    assert!(!disk.contains("token-a") && !disk.contains(SECOND_MODEL));
    client.end().await;
}

#[tokio::test(flavor = "local")]
async fn discovery_that_varies_by_token_does_not_survive_a_token_change() {
    let place = Place::new("rpc", "token_catalog");
    let mut token_specific = response(&json!({"models": [codex_model(ACCOUNT_MODEL, "list", 0)]}));
    token_specific.headers.push(("Vary", "Authorization"));
    let (port, server) = serve(vec![
        token_specific,
        Answer {
            status: 503,
            ..Answer::default()
        },
    ])
    .await;
    let mut machine = place.machine(Box::new(|_| None), Box::new(ScriptedTransport::default()));
    machine.catalog_endpoints.codex = Some(format!("http://127.0.0.1:{port}/models"));
    let mut client = Client::start_machine(machine);
    client.initialize().await;
    push(&mut client, "token-a", "account-a").await;
    wait_for_model(&mut client, "openai-codex", ACCOUNT_MODEL).await;
    push(&mut client, "token-b", "account-a").await;
    let requests = tokio::time::timeout(Duration::from_secs(4), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(requests[1].values("authorization"), ["Bearer token-b"]);
    assert_eq!(requests[1].values("if-none-match"), [] as [&str; 0]);
    assert!(
        !models(&mut client, "openai-codex")
            .await
            .iter()
            .any(|row| row["id"] == ACCOUNT_MODEL)
    );
    client.end().await;
}

fn store_account(place: &Place, account: &str, seconds_left: u64) {
    let expires_at = crate::auth::millis(std::time::SystemTime::now()) + seconds_left * 1000;
    std::fs::create_dir_all(&place.paths.data).unwrap();
    std::fs::write(
        place.paths.data.join("auth.json"),
        json!({"openai-codex": {"access_token": "stored-token", "refresh_token": "stored-refresh", "expires_at": expires_at, "account_id": account}}).to_string(),
    )
    .unwrap();
}

#[tokio::test(flavor = "local")]
async fn an_external_login_change_replaces_discovery_even_when_the_network_fails() {
    let place = Place::new("rpc", "external_catalog_login");
    let account_models = |model| response(&json!({"models": [codex_model(model, "list", 0)]}));
    let (port, server) = serve(vec![
        account_models(SECOND_MODEL),
        account_models(ACCOUNT_MODEL),
        Answer {
            status: 503,
            ..Answer::default()
        },
    ])
    .await;
    let machine = || {
        let mut machine = place.machine(Box::new(|_| None), Box::new(ScriptedTransport::default()));
        machine.catalog_endpoints.codex = Some(format!("http://127.0.0.1:{port}/models"));
        machine
    };
    // Save B's cache before the running server starts on A.
    store_account(&place, "account-b", 3600);
    let mut seed = Client::start_machine(machine());
    seed.initialize().await;
    wait_for_model(&mut seed, "openai-codex", SECOND_MODEL).await;
    seed.end().await;

    store_account(&place, "account-a", 3600);
    let mut client = Client::start_machine(machine());
    client.initialize().await;
    wait_for_model(&mut client, "openai-codex", ACCOUNT_MODEL).await;
    store_account(&place, "account-b", 3600);
    let stale = client
        .call("session/new", model_settings(&place, "openai-codex", ACCOUNT_MODEL))
        .await;
    let before = models(&mut client, "openai-codex").await;
    let refresh = client.call("catalog/refresh", json!({})).await.unwrap();
    let after = models(&mut client, "openai-codex").await;
    assert!(stale.is_err(), "the previous account model still resolves");
    assert!(!before.iter().any(|row| row["id"] == ACCOUNT_MODEL));
    assert!(refresh["errors"][0].as_str().unwrap().contains("HTTP 503"));
    assert!(after.iter().any(|row| row["id"] == SECOND_MODEL));
    assert!(!after.iter().any(|row| row["id"] == ACCOUNT_MODEL));
    client.end().await;
    let requests = server.await.unwrap();
    assert_eq!(requests[2].values("chatgpt-account-id"), ["account-b"]);
}

#[tokio::test(flavor = "local")]
async fn discovery_keeps_bundled_metadata_that_the_account_does_not_supply() {
    let place = Place::new("rpc", "discovery_metadata");
    std::fs::create_dir_all(&place.paths.config).unwrap();
    std::fs::write(
        place.paths.config.join("providers.json"),
        r#"{"providers":[{"id":"openai-codex","baseUrl":"https://chatgpt.com/backend-api/codex/"}]}"#,
    )
    .unwrap();
    let model = "gpt-5.5";
    let mut discovered = codex_model(model, "list", 0);
    discovered.as_object_mut().unwrap().remove("input_modalities");
    let (port, server) = serve(vec![response(&json!({"models": [discovered]}))]).await;
    let mut machine = place.machine(Box::new(|_| None), Box::new(ScriptedTransport::default()));
    machine.catalog_endpoints.codex = Some(format!("http://127.0.0.1:{port}/models"));
    let mut client = Client::start_machine(machine);
    client.initialize().await;
    push(&mut client, "token-a", "account-a").await;
    tokio::time::timeout(Duration::from_secs(4), server)
        .await
        .unwrap()
        .unwrap();
    let rows = tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let rows = models(&mut client, "openai-codex").await;
            if let Some(row) = rows.into_iter().find(|row| row["name"] == "Name of gpt-5.5") {
                break row;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(rows["contextWindow"], 64000);
    assert_eq!(rows["maxOutputTokens"], 128_000);
    assert_eq!(rows["tools"], true);
    assert!(rows["cost"][0]["input"].as_f64().unwrap() > 0.0);
    assert_eq!(rows["input"], json!(["text", "image"]));
    assert!(
        rows["reasoning"]
            .as_array()
            .unwrap()
            .iter()
            .any(|choice| choice["level"] == "ultra")
    );
    client.end().await;
}

fn configure_account_override(place: &Place) {
    std::fs::create_dir_all(&place.paths.config).unwrap();
    std::fs::write(
        place.paths.config.join("providers.json"),
        json!({
            "providers": [{"id": "openai-codex", "models": [{"id": OVERRIDE, "name": "Local account model"}]}]
        })
        .to_string(),
    )
    .unwrap();
}

async fn assert_account_request(client: &mut Client, place: &Place, new: &Value, transport: &ScriptedTransport) {
    let ultra = new["reasoning"]
        .as_array()
        .unwrap()
        .iter()
        .find(|choice| choice["level"] == "ultra")
        .unwrap();
    let mut options = model_settings(place, "openai-codex", ACCOUNT_MODEL);
    options["settings"]["reasoning"] = ultra["settings"].clone();
    let active = client.call("session/new", options).await.unwrap()["sessionId"].clone();
    client.request("session/input", input_params(&active, "hi")).await;
    client.until(is_idle).await;
    let saved = place
        .store()
        .await
        .read_session(serde_json::from_value(active).unwrap())
        .await
        .unwrap();
    assert_eq!(saved.settings.settings.reasoning.effort.unwrap().as_str(), "ultra");
    let body = serde_json::from_str::<Value>(&transport.requests()[0]).unwrap();
    assert_eq!(body["model"], ACCOUNT_MODEL);
    assert_eq!(body["reasoning"]["effort"], "ultra");
    assert_eq!(transport.header("Authorization"), [Some("Bearer token-a".to_owned())]);
    assert!(
        new["reasoning"]
            .as_array()
            .unwrap()
            .iter()
            .all(|choice| choice["level"] != "off")
    );
}
