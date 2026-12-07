//! `providers.json`: the providers of the profile. The file changes a built-in provider, or adds one. It is JSON with
//! `//` and `/* */` comments, and an unknown field is an error.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Deserializer};
use yuke_ai::catalog::{
    self, AnthropicThinking, Auth, Caps, ChatFlags, Dialect, Endpoint, Entry, Limits, Model, PriceBand, Provider,
};
use yuke_ai::oauth::Flow;
use yuke_ai::{
    ChatDialect, CredentialHeader, Effort, Header, MaxTokensField, Protocol, ReasoningReplayMode, ResponsesDialect,
    SessionHeader, ThinkingFormat, invalid_header,
};

use crate::config::read_json;

/// The name of the file in the config folder.
const FILE: &str = "providers.json";

/// The built-in providers with the changes and the additions of `providers.json`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Providers(Vec<Provider>, HashMap<String, HashSet<String>>);

/// The local integrations with the explicitly configured model IDs.
pub(crate) struct LocalProviders {
    providers: Providers,
    overrides: HashMap<String, HashSet<String>>,
}

impl LocalProviders {
    pub(crate) fn load(folder: &Path) -> Result<Self, String> {
        let path = folder.join(FILE);
        let file = read_json::<File>(&path)?.unwrap_or_default();
        let mut overrides = HashMap::<String, HashSet<String>>::new();
        for provider in &file.providers {
            if let Some(models) = &provider.models {
                overrides
                    .entry(provider.id.clone())
                    .or_default()
                    .extend(models.iter().map(|model| model.id.clone()));
            }
        }
        let providers = Providers::from_file(file).map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(Self { providers, overrides })
    }

    pub(crate) fn effective(
        &self,
        remote: impl Iterator<Item = (String, Vec<Model>)>,
        discovery: Option<(&str, Vec<(Model, bool)>)>,
    ) -> Providers {
        let mut providers = self.providers.clone();
        for (id, models) in remote {
            let Some(integration) = catalog::PROVIDERS.iter().find(|provider| provider.id == id) else {
                continue;
            };
            let Some(provider) = providers.0.iter_mut().find(|provider| provider.id == id) else {
                continue;
            };
            let overrides = self.overrides.get(&id);
            for model in models {
                if !overrides.is_some_and(|ids| ids.contains(model.id.as_ref()))
                    && integration
                        .endpoints
                        .iter()
                        .any(|endpoint| endpoint.protocol == model.protocol)
                    && (Entry {
                        provider,
                        model: &model,
                    })
                    .bind()
                    .is_ok()
                {
                    put_model(provider.models.to_mut(), model);
                }
            }
        }
        if let Some((id, models)) = discovery
            && let Some(provider) = providers.0.iter_mut().find(|provider| provider.id == id)
            && uses_codex_discovery(provider)
        {
            let overrides = self.overrides.get(id);
            let mut visible = HashSet::new();
            // Discovery order is picker order. The previous rows can still open a saved session.
            let mut rows = Vec::new();
            for (mut model, list) in models {
                if overrides.is_some_and(|ids| ids.contains(model.id.as_ref())) {
                    continue;
                }
                // Discovery has account visibility and reasoning controls but no prices or output limits.
                if let Some(known) = provider
                    .models
                    .iter()
                    .find(|known| known.id == model.id && known.protocol == model.protocol)
                {
                    model.limits.context_window = model.limits.context_window.or(known.limits.context_window);
                    model.limits.max_output_tokens = known.limits.max_output_tokens;
                    model.cost.clone_from(&known.cost);
                    model.caps.tools = known.caps.tools;
                    model.caps.tool_search = model.caps.tool_search.or(known.caps.tool_search);
                    model.caps.cache_breakpoint = known.caps.cache_breakpoint;
                    model.dialect = known.dialect;
                    model.modalities.output.clone_from(&known.modalities.output);
                }
                if (Entry {
                    provider,
                    model: &model,
                })
                .bind()
                .is_err()
                {
                    continue;
                }
                if list {
                    visible.insert(model.id.to_string());
                }
                rows.push(model);
            }
            let discovered: HashSet<_> = rows.iter().map(|model| model.id.clone()).collect();
            rows.extend(
                provider
                    .models
                    .iter()
                    .filter(|model| !discovered.contains(&model.id))
                    .cloned(),
            );
            let hidden = rows
                .iter()
                .filter(|model| {
                    !visible.contains(model.id.as_ref())
                        && !overrides.is_some_and(|ids| ids.contains(model.id.as_ref()))
                })
                .map(|model| model.id.to_string())
                .collect();
            providers.1.insert(id.to_owned(), hidden);
            provider.models = rows.into();
        }
        providers
    }
}

/// Discovery applies only to the built-in Codex integration, not a gateway with the same ID.
pub(crate) fn uses_codex_discovery(provider: &Provider) -> bool {
    matches!(provider.auth, Auth::OAuth(Flow::Codex))
        && catalog::PROVIDERS.iter().any(|integration| {
            integration.id == provider.id
                && integration.base_url.trim_end_matches('/') == provider.base_url.trim_end_matches('/')
        })
}

fn put_model(models: &mut Vec<Model>, model: Model) {
    match models.iter_mut().find(|existing| existing.id == model.id) {
        Some(existing) => *existing = model,
        None => models.push(model),
    }
}

impl Providers {
    /// The providers with the file in the config folder `folder`. A missing file gives the built-in providers.
    ///
    /// # Errors
    ///
    /// Returns a text that names the file, the entry, and the field of the first bad value.
    pub(crate) fn load(folder: &Path) -> Result<Providers, String> {
        LocalProviders::load(folder).map(|local| local.providers)
    }

    /// Apply the entries of `file` to the built-in providers, and give the result.
    fn from_file(file: File) -> Result<Providers, String> {
        let mut providers = catalog::PROVIDERS.to_vec();
        // An entry with an id that an earlier entry has changes the result of that entry.
        for patch in file.providers {
            let id = patch.id.clone();
            patch
                .apply(&mut providers)
                .map_err(|error| format!("provider {id}: {error}"))?;
        }
        Ok(Providers(providers, HashMap::new()))
    }

    /// The providers in catalog order: the built-in ones, then the additions of the file.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Provider> {
        self.0.iter()
    }

    /// Whether discovery hides an otherwise resolvable model.
    pub(crate) fn hidden(&self, provider: &str, model: &str) -> bool {
        self.1.get(provider).is_some_and(|models| models.contains(model))
    }

    /// Find the model that a `provider/model` selector names.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`catalog::lookup_in`].
    pub(crate) fn lookup(&self, selector: &str) -> Result<Entry<'_>, catalog::Error> {
        catalog::lookup_in(&self.0, selector)
    }

    /// The provider `id`.
    ///
    /// # Errors
    ///
    /// Returns a text for the user when yuke has no provider `id`.
    pub(crate) fn get(&self, id: &str) -> Result<&Provider, String> {
        self.0
            .iter()
            .find(|provider| provider.id == id)
            .ok_or_else(|| format!("yuke has no provider {id}"))
    }

    /// The provider `id` and its login flow.
    ///
    /// # Errors
    ///
    /// Returns a text for the user when the provider has no login flow of yuke.
    pub(crate) fn login(&self, id: &str) -> Result<(&Provider, Flow), String> {
        let provider = self.0.iter().find(|provider| provider.id == id);
        match provider.map(|provider| (provider, &provider.auth)) {
            Some((provider, Auth::OAuth(flow))) => return Ok((provider, *flow)),
            Some((_, Auth::ApiKey(Some(variable)))) => {
                return Err(format!(
                    "{id} takes an API key, not a login: run /login {id} in yuke to store one, or set {variable}. {}",
                    self.login_providers()
                ));
            }
            _ => {}
        }
        Err(format!("yuke has no login for {id}. {}", self.login_providers()))
    }

    /// The sentence that names the providers with a login flow of yuke.
    fn login_providers(&self) -> String {
        let ids: Vec<_> = self
            .0
            .iter()
            .filter(|provider| matches!(provider.auth, Auth::OAuth(_)))
            .map(|provider| &*provider.id)
            .collect();
        format!("The providers that support a login: {}.", ids.join(", "))
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    providers: Vec<ProviderPatch>,
}

/// One provider entry. A field that the entry omits keeps the built-in value, and a written `null` is an error.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
struct ProviderPatch {
    id: String,
    #[serde(default, deserialize_with = "written")]
    name: Option<String>,
    #[serde(default, deserialize_with = "written")]
    api_key_env: Option<String>,
    #[serde(default, deserialize_with = "written")]
    base_url: Option<String>,
    #[serde(default, deserialize_with = "written")]
    headers: Option<Vec<HeaderEntry>>,
    #[serde(default, deserialize_with = "written")]
    session_header: Option<SessionHeader>,
    #[serde(default, deserialize_with = "written")]
    endpoints: Option<Vec<EndpointEntry>>,
    #[serde(default, deserialize_with = "written")]
    models: Option<Vec<ModelEntry>>,
}

/// A written field. Serde reads `null` as `None`, which would keep the built-in value without a word.
fn written<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HeaderEntry {
    name: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
struct EndpointEntry {
    protocol: Protocol,
    credential_header: Option<CredentialHeader>,
    #[serde(default)]
    cache_breakpoint: bool,
    responses_dialect: Option<ResponsesDialect>,
    chat_dialect: Option<ChatDialect>,
}

/// One model entry. It replaces the built-in model with its id as a whole.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
struct ModelEntry {
    id: String,
    upstream_id: Option<String>,
    name: Option<String>,
    protocol: Option<Protocol>,
    #[serde(default)]
    limits: Limits,
    cost: Option<Vec<PriceBand>>,
    #[serde(default)]
    reasoning_levels: Vec<Option<Effort>>,
    #[serde(default)]
    flags: Flags,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
struct Flags {
    supports_tool_search: Option<bool>,
    can_disable_reasoning: Option<bool>,
    supports_cache_breakpoint: Option<bool>,
    thinking_format: Option<ThinkingFormat>,
    reasoning_replay: Option<ReasoningReplayMode>,
    max_tokens_field: Option<MaxTokensField>,
    anthropic_thinking: Option<ThinkingShape>,
    reasoning_budget_min: Option<u64>,
    reasoning_budget_max: Option<u64>,
}

/// The names of [`AnthropicThinking`] in the file. The budget bounds are flags of their own.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ThinkingShape {
    Toggle,
    Adaptive,
    Budget,
}

impl ProviderPatch {
    /// Change the provider with this id in `providers`, or add it.
    fn apply(self, providers: &mut Vec<Provider>) -> Result<(), String> {
        if self.id.is_empty() || self.id.contains('/') {
            return Err(format!("id: {:?} must not be empty and must have no '/'", self.id));
        }
        let position = providers.iter().position(|provider| provider.id == self.id);
        let index = if let Some(index) = position {
            index
        } else {
            providers.push(self.new_provider()?);
            providers.len() - 1
        };
        self.change(&mut providers[index])
    }

    /// An empty provider of a new id. The change gives it the fields that it needs.
    fn new_provider(&self) -> Result<Provider, String> {
        let missing = [
            ("baseUrl", self.base_url.is_none()),
            ("endpoints", self.endpoints.is_none()),
            ("models", self.models.is_none()),
        ];
        if let Some((field, _)) = missing.iter().find(|(_, missing)| *missing) {
            return Err(format!("{field}: a new provider needs it"));
        }
        Ok(Provider {
            id: self.id.clone().into(),
            name: self.id.clone().into(),
            auth: Auth::ApiKey(None),
            base_url: Cow::Borrowed(""),
            headers: Cow::Borrowed(&[]),
            session_header: SessionHeader::None,
            endpoints: Cow::Borrowed(&[]),
            models: Cow::Borrowed(&[]),
        })
    }

    /// Write each field of the entry into `provider`, and check the result.
    fn change(self, provider: &mut Provider) -> Result<(), String> {
        if let Some(name) = self.name {
            provider.name = name.into();
        }
        if let Some(variable) = self.api_key_env {
            if matches!(provider.auth, Auth::OAuth(_)) {
                return Err("apiKeyEnv: the provider uses a login of `yuke login`".to_owned());
            }
            if variable.is_empty() || variable.contains(['=', '\0']) {
                return Err(format!(
                    "apiKeyEnv: {variable:?} is not a variable name: write a name with no '=' and no NUL"
                ));
            }
            provider.auth = Auth::ApiKey(Some(variable.into()));
        }
        if let Some(base_url) = self.base_url {
            if !base_url.starts_with("http://") && !base_url.starts_with("https://") {
                return Err("baseUrl: the URL must start with http:// or https://".to_owned());
            }
            provider.base_url = base_url.into();
        }
        if let Some(headers) = self.headers {
            provider.headers = headers
                .into_iter()
                .map(|header| Header::new(header.name, header.value))
                .collect::<Vec<_>>()
                .into();
        }
        if let Some(session_header) = self.session_header {
            provider.session_header = session_header;
        }
        if let Some(entries) = self.endpoints {
            provider.endpoints = endpoints(entries)?.into();
        }
        if let Some(entries) = self.models {
            // A model with an id that an earlier model has replaces it.
            for entry in entries {
                let id = entry.id.clone();
                let model = entry
                    .model(&provider.endpoints)
                    .map_err(|error| format!("model {id}: {error}"))?;
                put_model(provider.models.to_mut(), model);
            }
        }
        check(provider)
    }
}

/// The endpoints of `entries`. Each protocol has one endpoint at most.
fn endpoints(entries: Vec<EndpointEntry>) -> Result<Vec<Endpoint>, String> {
    if entries.is_empty() {
        return Err("endpoints: the list is empty".to_owned());
    }
    let mut endpoints: Vec<Endpoint> = Vec::with_capacity(entries.len());
    for (index, entry) in entries.into_iter().enumerate() {
        let protocol = entry.protocol;
        let field = |name: &str| format!("endpoints[{index}].{name}");
        if endpoints.iter().any(|endpoint| endpoint.protocol == protocol) {
            return Err(format!("{}: another endpoint has this protocol", field("protocol")));
        }
        if entry.cache_breakpoint && protocol == Protocol::OpenaiChat {
            return Err(format!(
                "{}: Chat Completions has no breakpoint",
                field("cacheBreakpoint")
            ));
        }
        if entry.responses_dialect.is_some() && protocol != Protocol::OpenaiResponses {
            return Err(format!(
                "{}: only an openai_responses endpoint takes it",
                field("responsesDialect")
            ));
        }
        if entry.chat_dialect.is_some() && protocol != Protocol::OpenaiChat {
            return Err(format!(
                "{}: only an openai_chat endpoint takes it",
                field("chatDialect")
            ));
        }
        endpoints.push(Endpoint {
            protocol,
            credential_header: entry.credential_header,
            cache_breakpoint: entry.cache_breakpoint,
            responses_dialect: entry.responses_dialect.unwrap_or_default(),
            chat_dialect: entry.chat_dialect.unwrap_or_default(),
        });
    }
    Ok(endpoints)
}

impl ModelEntry {
    /// The model of the entry on a provider with `endpoints`.
    fn model(self, endpoints: &[Endpoint]) -> Result<Model, String> {
        if self.id.is_empty() {
            return Err("id: the id must not be empty".to_owned());
        }
        let protocol = match (self.protocol, endpoints) {
            (Some(protocol), _) => protocol,
            (None, [only]) => only.protocol,
            (None, _) => return Err("protocol: the provider has more than one endpoint, so name one".to_owned()),
        };
        let cost = match self.cost {
            None => Cow::Borrowed(catalog::UNKNOWN_COST),
            Some(bands) if catalog::valid_cost(&bands) => Cow::Owned(bands),
            Some(_) => {
                return Err(
                    "cost: the first band starts at 0, each next band starts higher, and no price is negative"
                        .to_owned(),
                );
            }
        };
        let flags = self.flags;
        let chat_flags = [
            flags.thinking_format.is_some(),
            flags.reasoning_replay.is_some(),
            flags.max_tokens_field.is_some(),
        ];
        if chat_flags.contains(&true) && protocol != Protocol::OpenaiChat {
            return Err(
                "flags: thinkingFormat, reasoningReplay, and maxTokensField need the openai_chat protocol".to_owned(),
            );
        }
        if flags.anthropic_thinking.is_some() && protocol != Protocol::AnthropicMessages {
            return Err("flags.anthropicThinking: it needs the anthropic_messages protocol".to_owned());
        }
        let anthropic_thinking = match flags.anthropic_thinking {
            Some(ThinkingShape::Budget) => AnthropicThinking::Budget {
                min: flags.reasoning_budget_min,
                max: flags.reasoning_budget_max,
            },
            _ if flags.reasoning_budget_min.is_some() || flags.reasoning_budget_max.is_some() => {
                return Err("flags: the reasoning budget needs \"anthropicThinking\": \"budget\"".to_owned());
            }
            Some(ThinkingShape::Toggle) => AnthropicThinking::Toggle,
            Some(ThinkingShape::Adaptive) => AnthropicThinking::Adaptive,
            None => AnthropicThinking::None,
        };
        Ok(Model {
            upstream_id: self.upstream_id.unwrap_or_else(|| self.id.clone()).into(),
            name: self.name.unwrap_or_else(|| self.id.clone()).into(),
            id: self.id.into(),
            protocol,
            limits: self.limits,
            cost,
            caps: Caps {
                tool_search: flags.supports_tool_search,
                disable_reasoning: flags.can_disable_reasoning,
                cache_breakpoint: flags.supports_cache_breakpoint,
                ..Caps::default()
            },
            reasoning_levels: self.reasoning_levels.into(),
            dialect: Dialect {
                chat: ChatFlags {
                    thinking_format: flags.thinking_format.unwrap_or_default(),
                    reasoning_replay: flags.reasoning_replay.unwrap_or_default(),
                    max_tokens_field: flags.max_tokens_field.unwrap_or_default(),
                },
                anthropic_thinking,
            },
            modalities: catalog::Modalities::default(),
        })
    }
}

/// Check a changed provider as a whole: the credential headers match the auth, the headers are valid, and each model
/// binds.
fn check(provider: &Provider) -> Result<(), String> {
    let sends_credential = !matches!(provider.auth, Auth::ApiKey(None));
    for (index, endpoint) in provider.endpoints.iter().enumerate() {
        match (sends_credential, endpoint.credential_header) {
            (true, None) => {
                return Err(format!(
                    "endpoints[{index}].credentialHeader: the provider sends a credential, so name its header"
                ));
            }
            (false, Some(_)) => {
                return Err(format!(
                    "endpoints[{index}].credentialHeader: the provider sends no credential: set apiKeyEnv, or \
                     remove the header"
                ));
            }
            _ => {}
        }
    }
    let written: Vec<&str> = provider
        .endpoints
        .iter()
        .filter_map(|endpoint| endpoint.credential_header.map(CredentialHeader::name))
        .chain(provider.session_header.name())
        .collect();
    if let Some(name) = invalid_header(&provider.headers, &written) {
        return Err(format!(
            "headers: '{name}' is not a valid header name or value, or yuke writes this header itself"
        ));
    }
    for model in provider.models.iter() {
        Entry { provider, model }
            .bind()
            .map_err(|error| format!("model {}: {error}", model.id))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
