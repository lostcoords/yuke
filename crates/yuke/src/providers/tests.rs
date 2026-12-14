use std::path::PathBuf;

use super::*;
use crate::config::without_comments;
use yuke_ai::catalog::ChatFlags;

fn built_in(id: &str) -> Provider {
    catalog::PROVIDERS
        .iter()
        .find(|provider| provider.id == id)
        .unwrap()
        .clone()
}

fn provider<'p>(providers: &'p Providers, id: &str) -> &'p Provider {
    providers.0.iter().find(|provider| provider.id == id).unwrap()
}

/// Parse the file text `text`, which can hold comments, and apply it to the built-in providers.
fn parse_text(text: &str) -> Result<Providers, String> {
    let file: File = serde_json::from_str(&without_comments(text)).map_err(|error| error.to_string())?;
    Providers::from_file(file)
}

/// The providers of a file with `entries` as its provider list.
fn parse(entries: &str) -> Result<Providers, String> {
    parse_text(&format!(r#"{{ "providers": [{entries}] }}"#))
}

fn folder(name: &str) -> PathBuf {
    yuke_testing::folder("providers", name)
}

#[test]
fn a_missing_file_gives_the_built_in_providers_and_a_bad_file_names_its_path() {
    let folder = folder("load");

    assert_eq!(Providers::load(&folder), Ok(Providers(catalog::PROVIDERS.to_vec())));
    std::fs::write(folder.join("providers.json"), "{ \"providers\": 5 }").unwrap();
    let error = Providers::load(&folder).unwrap_err();
    assert!(
        error.starts_with(&format!("{}: invalid type", folder.join("providers.json").display())),
        "{error}"
    );
}

#[test]
fn a_written_field_replaces_the_built_in_value_and_an_omitted_one_keeps_it() {
    let providers = parse_text(
        r#"{
          // A proxy in front of OpenAI.
          "providers": [{
            "id": "openai", "baseUrl": "http://127.0.0.1:8080/v1", "name": "Proxy",
            "headers": [{ "name": "x-team", "value": "core" }], "sessionHeader": "session_id"
          }]
        }"#,
    )
    .unwrap();

    let mut expected = built_in("openai");
    expected.base_url = "http://127.0.0.1:8080/v1".into();
    expected.name = "Proxy".into();
    expected.headers = vec![Header::new("x-team", "core")].into();
    expected.session_header = SessionHeader::SessionId;
    assert_eq!(provider(&providers, "openai"), &expected);
    assert_eq!(providers.0.len(), catalog::PROVIDERS.len());
}

#[test]
fn a_model_with_a_built_in_id_changes_only_its_written_fields_and_a_new_id_adds_one() {
    let providers = parse(
        r#"{ "id": "openai", "models": [
            { "id": "gpt-5.5", "upstreamId": "proxy-gpt", "limits": { "contextWindow": 200000 },
              "flags": { "supportsCacheBreakpoint": true } },
            { "id": "mini", "name": "Mini", "reasoningLevels": [null, "high"],
              "cost": [{ "input": 1, "output": 2 }, { "minPromptTokens": 1000, "input": 3 }],
              "flags": { "supportsToolSearch": true, "canDisableReasoning": false,
                         "supportsCacheBreakpoint": true } }
        ] }"#,
    )
    .unwrap();

    let built_in_model = catalog::lookup_in(catalog::PROVIDERS, "openai/gpt-5.5").unwrap().model;
    let mut changed = built_in_model.clone();
    changed.upstream_id = "proxy-gpt".into();
    changed.limits.context_window = Some(200_000);
    changed.caps.cache_breakpoint = Some(true);
    assert_ne!(built_in_model.limits.max_output_tokens, None);
    assert_ne!(*built_in_model.cost, *catalog::UNKNOWN_COST);
    assert_eq!(providers.lookup("openai/gpt-5.5").unwrap().model, &changed);
    let added = Model {
        id: "mini".into(),
        upstream_id: "mini".into(),
        name: "Mini".into(),
        protocol: Protocol::OpenaiResponses,
        limits: Limits::default(),
        cost: vec![
            PriceBand {
                input: Some(1.0),
                output: Some(2.0),
                ..PriceBand::default()
            },
            PriceBand {
                min_prompt_tokens: 1000,
                input: Some(3.0),
                ..PriceBand::default()
            },
        ]
        .into(),
        caps: Caps {
            tool_search: Some(true),
            disable_reasoning: Some(false),
            cache_breakpoint: Some(true),
            ..Caps::default()
        },
        reasoning_levels: vec![None, Some(Effort::High)].into(),
        dialect: Dialect::default(),
        modalities: catalog::Modalities::default(),
    };
    assert_eq!(providers.lookup("openai/mini").unwrap().model, &added);
    let openai = provider(&providers, "openai");
    assert_eq!(openai.models.len(), built_in("openai").models.len() + 1);
    assert_eq!(
        providers.lookup("openai/gpt-5.6").unwrap().model,
        catalog::lookup_in(catalog::PROVIDERS, "openai/gpt-5.6").unwrap().model
    );
}

#[test]
fn a_written_reasoning_budget_bound_keeps_the_other_bound_of_the_budget() {
    let providers = parse(&local(&serde_json::json!({
        "models": [
            { "id": "m", "limits": { "maxOutputTokens": 10 },
              "flags": { "anthropicThinking": "budget", "reasoningBudgetMin": 1024, "reasoningBudgetMax": 8000 } },
            { "id": "m", "flags": { "reasoningBudgetMax": 32000 } }
        ]
    })))
    .unwrap();

    assert_eq!(
        providers.lookup("local/m").unwrap().model.dialect.anthropic_thinking,
        AnthropicThinking::Budget {
            min: Some(1024),
            max: Some(32000)
        }
    );
}

#[test]
fn endpoints_replace_the_whole_list_and_every_model_still_needs_one() {
    let providers = parse(
        r#"{ "id": "openai", "endpoints": [
            { "protocol": "openai_responses", "credentialHeader": "api_key", "responsesDialect": "codex" }
        ] }"#,
    )
    .unwrap();

    assert_eq!(
        *provider(&providers, "openai").endpoints,
        [Endpoint {
            protocol: Protocol::OpenaiResponses,
            credential_header: Some(CredentialHeader::ApiKey),
            cache_breakpoint: false,
            responses_dialect: ResponsesDialect::Codex,
            chat_dialect: ChatDialect::Standard,
        }]
    );
    assert_eq!(
        parse(r#"{ "id": "openai", "endpoints": [{ "protocol": "openai_chat", "credentialHeader": "api_key" }] }"#),
        Err(format!(
            "provider openai: model {}: the catalog provider declares no endpoint for the model protocol",
            built_in("openai").models[0].id
        ))
    );
}

#[test]
fn a_new_provider_takes_defaults_for_the_fields_that_it_omits() {
    let providers = parse(
        r#"{ "id": "local", "baseUrl": "http://127.0.0.1:8080/v1",
             "endpoints": [{ "protocol": "openai_chat", "chatDialect": "mistral" },
                           { "protocol": "anthropic_messages", "cacheBreakpoint": true }],
             "models": [
               { "id": "qwen/small", "protocol": "openai_chat", "flags": {
                 "thinkingFormat": "qwen", "reasoningReplay": "reasoning_content",
                 "maxTokensField": "max_completion_tokens" } },
               { "id": "big", "protocol": "anthropic_messages", "limits": { "maxOutputTokens": 64000 },
                 "flags": { "anthropicThinking": "budget", "reasoningBudgetMin": 1024, "reasoningBudgetMax": 32000 } }
             ] }"#,
    )
    .unwrap();

    let local = provider(&providers, "local");
    assert_eq!(local.name, "local");
    assert_eq!(local.auth, Auth::ApiKey(None));
    assert_eq!(local.base_url, "http://127.0.0.1:8080/v1");
    assert_eq!(local.session_header, SessionHeader::None);
    assert!(local.headers.is_empty());
    let model = providers.lookup("local/qwen/small").unwrap().model;
    assert_eq!(model.upstream_id, "qwen/small");
    assert_eq!(model.protocol, Protocol::OpenaiChat);
    assert_eq!(
        model.dialect.chat,
        ChatFlags {
            thinking_format: ThinkingFormat::Qwen,
            reasoning_replay: ReasoningReplayMode::ReasoningContent,
            max_tokens_field: MaxTokensField::MaxCompletionTokens,
        }
    );
    assert_eq!(*model.cost, *catalog::UNKNOWN_COST);
    assert_eq!(
        providers.lookup("local/big").unwrap().model.dialect.anthropic_thinking,
        AnthropicThinking::Budget {
            min: Some(1024),
            max: Some(32000)
        }
    );
    assert_eq!(
        *local.endpoints,
        [
            Endpoint {
                protocol: Protocol::OpenaiChat,
                credential_header: None,
                cache_breakpoint: false,
                responses_dialect: ResponsesDialect::Standard,
                chat_dialect: ChatDialect::Mistral,
            },
            Endpoint {
                protocol: Protocol::AnthropicMessages,
                credential_header: None,
                cache_breakpoint: true,
                responses_dialect: ResponsesDialect::Standard,
                chat_dialect: ChatDialect::Standard,
            }
        ]
    );
}

#[test]
fn an_api_key_variable_replaces_the_key_of_a_built_in_provider() {
    let providers = parse(r#"{ "id": "openai", "apiKeyEnv": "PROXY_KEY" }"#).unwrap();

    assert_eq!(
        provider(&providers, "openai").auth,
        Auth::ApiKey(Some("PROXY_KEY".into()))
    );
}

/// A valid new provider, with `changes` written over its fields.
fn local(changes: &serde_json::Value) -> String {
    let mut entry = serde_json::json!({
        "id": "local",
        "baseUrl": "http://h/v1",
        "endpoints": [{ "protocol": "anthropic_messages" }],
        "models": [{ "id": "m", "limits": { "maxOutputTokens": 10 } }],
    });
    for (field, value) in changes.as_object().unwrap() {
        entry[field] = value.clone();
    }
    entry.to_string()
}

/// Check that each entry list stops the parse with an error that starts with the given provider, model, and field.
fn assert_errors<const N: usize>(cases: [(String, &str); N]) {
    for (entries, prefix) in cases {
        let error = parse(&entries).unwrap_err();
        assert!(error.starts_with(prefix), "{entries}: {error}");
    }
}

#[test]
fn a_bad_provider_field_stops_the_load_and_names_the_field() {
    assert_errors([
        (r#"{ "id": "a/b" }"#.to_owned(), "provider a/b: id:"),
        (r#"{ "id": "" }"#.to_owned(), "provider : id:"),
        (
            r#"{ "id": "local", "endpoints": [{ "protocol": "openai_chat" }], "models": [] }"#.to_owned(),
            "provider local: baseUrl:",
        ),
        (
            r#"{ "id": "openai", "baseUrl": "ftp://h" }"#.to_owned(),
            "provider openai: baseUrl:",
        ),
        (
            r#"{ "id": "xai-grok", "apiKeyEnv": "XAI_KEY" }"#.to_owned(),
            "provider xai-grok: apiKeyEnv:",
        ),
        (
            r#"{ "id": "openai", "apiKeyEnv": "" }"#.to_owned(),
            "provider openai: apiKeyEnv:",
        ),
        (
            r#"{ "id": "openai", "endpoints": [] }"#.to_owned(),
            "provider openai: endpoints:",
        ),
    ]);
}

#[test]
fn a_bad_endpoint_or_header_stops_the_load_and_names_the_field() {
    assert_errors([
        (
            r#"{ "id": "openai", "endpoints": [
                { "protocol": "openai_responses", "credentialHeader": "api_key" },
                { "protocol": "openai_responses", "credentialHeader": "api_key" }] }"#
                .to_owned(),
            "provider openai: endpoints[1].protocol:",
        ),
        (
            r#"{ "id": "openai", "endpoints": [{ "protocol": "openai_chat", "cacheBreakpoint": true }] }"#.to_owned(),
            "provider openai: endpoints[0].cacheBreakpoint:",
        ),
        (
            r#"{ "id": "openai", "endpoints": [{ "protocol": "openai_chat", "responsesDialect": "codex" }] }"#
                .to_owned(),
            "provider openai: endpoints[0].responsesDialect:",
        ),
        (
            r#"{ "id": "openai", "endpoints": [{ "protocol": "openai_responses", "chatDialect": "mistral" }] }"#
                .to_owned(),
            "provider openai: endpoints[0].chatDialect:",
        ),
        (
            r#"{ "id": "openai", "endpoints": [{ "protocol": "openai_responses" }] }"#.to_owned(),
            "provider openai: endpoints[0].credentialHeader:",
        ),
        (
            local(
                &serde_json::json!({ "endpoints": [{ "protocol": "anthropic_messages", "credentialHeader": "x_api_key" }] }),
            ),
            "provider local: endpoints[0].credentialHeader:",
        ),
        (
            local(&serde_json::json!({ "headers": [{ "name": "content-type", "value": "x" }] })),
            "provider local: headers:",
        ),
    ]);
}

#[test]
fn a_bad_model_stops_the_load_and_names_the_model_and_the_field() {
    assert_errors([
        (
            r#"{ "id": "openai", "models": [{ "id": "" }] }"#.to_owned(),
            "provider openai: model : id:",
        ),
        (
            r#"{ "id": "openai", "models": [{ "id": "a", "cost": [{ "minPromptTokens": 5 }] }] }"#.to_owned(),
            "provider openai: model a: cost:",
        ),
        (
            r#"{ "id": "openai", "models": [{ "id": "a", "flags": { "maxTokensField": "max_tokens" } }] }"#.to_owned(),
            "provider openai: model a: flags:",
        ),
        (
            r#"{ "id": "openai", "models": [{ "id": "a", "flags": { "anthropicThinking": "toggle" } }] }"#.to_owned(),
            "provider openai: model a: flags.anthropicThinking:",
        ),
        (
            local(&serde_json::json!({
                "models": [{ "id": "m", "flags": { "anthropicThinking": "adaptive", "reasoningBudgetMax": 9 } }]
            })),
            "provider local: model m: flags:",
        ),
        (
            local(&serde_json::json!({ "models": [{ "id": "m" }] })),
            "provider local: model m:",
        ),
        (
            r#"{ "id": "local", "baseUrl": "http://h/v1", "models": [{ "id": "m" }],
                 "endpoints": [{ "protocol": "openai_chat" }, { "protocol": "openai_responses" }] }"#
                .to_owned(),
            "provider local: model m: protocol:",
        ),
    ]);
}

#[test]
fn an_unknown_field_is_an_error() {
    let error = parse(r#"{ "id": "openai", "baseUr": "x" }"#).unwrap_err();
    assert!(error.contains("unknown field `baseUr`"), "{error}");
    assert!(
        parse_text(r#"{ "provider": [] }"#)
            .unwrap_err()
            .contains("unknown field `provider`")
    );
}

#[test]
fn an_entry_with_only_the_id_of_a_built_in_provider_keeps_that_provider() {
    for built_in in catalog::PROVIDERS {
        let providers = parse(&format!(r#"{{ "id": "{}" }}"#, built_in.id)).unwrap();
        assert_eq!(provider(&providers, &built_in.id), built_in);
    }
}

#[test]
fn a_repeated_provider_id_or_model_id_applies_in_file_order_so_the_last_value_wins() {
    let providers =
        parse(r#"{ "id": "openai", "name": "First", "baseUrl": "http://a/v1" }, { "id": "openai", "name": "Last" }"#)
            .unwrap();
    let repeated = parse(&local(&serde_json::json!({
        "models": [
            { "id": "m", "upstreamId": "one", "limits": { "maxOutputTokens": 10 } },
            { "id": "m", "upstreamId": "two" }
        ]
    })))
    .unwrap();

    let openai = provider(&providers, "openai");
    assert_eq!((&*openai.name, &*openai.base_url), ("Last", "http://a/v1"));
    let models = &provider(&repeated, "local").models;
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].upstream_id, "two");
    assert_eq!(models[0].limits.max_output_tokens, Some(10));
}

#[test]
fn a_written_null_is_an_error_and_keeps_no_built_in_value() {
    for field in [
        "name",
        "apiKeyEnv",
        "baseUrl",
        "headers",
        "sessionHeader",
        "endpoints",
        "models",
    ] {
        // Without the check, a null reads as an omitted field and the parse succeeds.
        let parsed = parse(&format!(r#"{{ "id": "openai", "{field}": null }}"#));
        assert!(parsed.is_err(), "{field}");
    }
    for model in [
        r#"{ "id": "gpt-5.5", "upstreamId": null }"#,
        r#"{ "id": "gpt-5.5", "cost": null }"#,
        r#"{ "id": "gpt-5.5", "reasoningLevels": null }"#,
        r#"{ "id": "gpt-5.5", "limits": { "contextWindow": null } }"#,
        r#"{ "id": "gpt-5.5", "flags": { "supportsToolSearch": null } }"#,
    ] {
        let parsed = parse(&format!(r#"{{ "id": "openai", "models": [{model}] }}"#));
        assert!(parsed.is_err(), "{model}");
    }
}

#[test]
fn a_changed_login_provider_keeps_its_login_and_other_providers_have_none() {
    let providers = parse(
        r#"{ "id": "xai-grok", "baseUrl": "http://[::1]:8080/v1" },
           { "id": "local", "baseUrl": "http://h/v1", "endpoints": [{ "protocol": "openai_chat" }], "models": [] }"#,
    )
    .unwrap();

    let (provider, flow) = providers.login("xai-grok").unwrap();
    assert_eq!(flow, Flow::Xai);
    assert_eq!(provider.base_url, "http://[::1]:8080/v1");
    let supported = providers.login_providers();
    assert_eq!(
        providers.login("local").unwrap_err(),
        format!("yuke has no login for local. {supported}")
    );
    assert_eq!(
        providers.login("openai").unwrap_err(),
        format!(
            "openai takes an API key, not a login: run /login openai in yuke to store one, or set OPENAI_API_KEY. {supported}"
        )
    );
    assert!(
        supported.contains("xai-grok") && supported.contains("openai-codex"),
        "{supported}"
    );
}
