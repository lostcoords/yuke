//! The public catalog and the Codex model list. These responses can supply model data only.

use std::borrow::Cow;
use std::collections::HashSet;

use serde::Deserialize;
use yuke_ai::catalog::{
    AnthropicThinking, Caps, ChatFlags, Dialect, Limits, Modalities, Model, PriceBand, UNKNOWN_COST, valid_cost,
};
use yuke_ai::{Effort, MaxTokensField, Modality, Protocol, ReasoningReplayMode, ThinkingFormat};

pub(super) trait CatalogReply: serde::de::DeserializeOwned {
    fn validate(&self) -> Result<(), String>;
}

#[derive(Deserialize)]
pub(super) struct PublicCatalog {
    catalog_rev: String,
    providers: Vec<PublicProvider>,
}

impl CatalogReply for PublicCatalog {
    fn validate(&self) -> Result<(), String> {
        if self.catalog_rev.trim().is_empty() || self.providers.is_empty() {
            return Err("the public catalog has no revision or providers".to_owned());
        }
        unique_ids(self.providers.iter().map(|provider| provider.id.as_str()))?;
        for provider in &self.providers {
            unique_ids(provider.models.iter().map(|model| model.id.as_str()))?;
            for model in &provider.models {
                if model.name.trim().is_empty() || model.upstream_id.trim().is_empty() {
                    return Err(format!("{}: a catalog model has no name or upstream ID", provider.id));
                }
                if !model.cost.is_empty() && !valid_cost(&model.cost.iter().map(PriceBand::from).collect::<Vec<_>>()) {
                    return Err(format!("{}/{}: invalid price bands", provider.id, model.id));
                }
            }
        }
        Ok(())
    }
}

impl PublicCatalog {
    pub(super) fn models(&self) -> impl Iterator<Item = (String, Vec<Model>)> + '_ {
        self.providers.iter().map(|provider| {
            (
                provider.id.clone(),
                provider.models.iter().filter_map(PublicModel::model).collect(),
            )
        })
    }
}

#[derive(Deserialize)]
struct PublicProvider {
    id: String,
    models: Vec<PublicModel>,
}

#[derive(Deserialize)]
struct PublicModel {
    id: String,
    upstream_id: String,
    name: String,
    protocol: WireName<Protocol>,
    #[serde(default)]
    limits: TokenLimits,
    #[serde(default)]
    cost: Vec<Price>,
    #[serde(default)]
    flags: Flags,
    #[serde(default)]
    modalities: PublicModalities,
    #[serde(default)]
    reasoning_levels: Vec<Option<Effort>>,
}

impl PublicModel {
    fn model(&self) -> Option<Model> {
        let protocol = self.protocol.known()?;
        let flags = &self.flags;
        let mut dialect = Dialect::default();
        match protocol {
            Protocol::OpenaiChat => {
                dialect.chat = ChatFlags {
                    thinking_format: flags.thinking_format.known()?,
                    reasoning_replay: flags.reasoning_replay.known()?,
                    max_tokens_field: flags.max_tokens_field.known()?,
                };
            }
            Protocol::AnthropicMessages => {
                dialect.anthropic_thinking = match flags.anthropic_thinking.known()? {
                    ThinkingShape::None => AnthropicThinking::None,
                    ThinkingShape::Toggle => AnthropicThinking::Toggle,
                    ThinkingShape::Adaptive => AnthropicThinking::Adaptive,
                    ThinkingShape::Budget => AnthropicThinking::Budget {
                        min: flags.reasoning_budget_min,
                        max: flags.reasoning_budget_max,
                    },
                };
            }
            Protocol::OpenaiResponses => {}
        }
        Some(Model {
            id: self.id.clone().into(),
            upstream_id: self.upstream_id.clone().into(),
            name: self.name.clone().into(),
            protocol,
            limits: Limits {
                context_window: self.limits.context_window,
                max_output_tokens: self.limits.max_output_tokens,
            },
            cost: if self.cost.is_empty() {
                UNKNOWN_COST.into()
            } else {
                self.cost.iter().map(PriceBand::from).collect::<Vec<_>>().into()
            },
            caps: Caps {
                tools: flags.supports_tools,
                tool_search: flags.supports_tool_search,
                disable_reasoning: flags.can_disable_reasoning,
                cache_breakpoint: flags.supports_cache_breakpoint,
            },
            reasoning_levels: self.reasoning_levels.clone().into(),
            dialect,
            modalities: Modalities {
                input: modalities(&self.modalities.input).into(),
                output: modalities(&self.modalities.output).into(),
            },
        })
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireName<T> {
    Known(T),
    Unknown(#[expect(dead_code, reason = "require a string even when the wire name is unknown")] String),
}

impl<T: Copy> WireName<T> {
    fn known(&self) -> Option<T> {
        match self {
            Self::Known(value) => Some(*value),
            Self::Unknown(_) => None,
        }
    }
}

impl<T: Default> Default for WireName<T> {
    fn default() -> Self {
        Self::Known(T::default())
    }
}

#[derive(Default, Deserialize)]
struct TokenLimits {
    context_window: Option<u64>,
    max_output_tokens: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Price {
    min_prompt_tokens: u64,
    input: Option<f64>,
    output: Option<f64>,
    reasoning: Option<f64>,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
}

impl From<&Price> for PriceBand {
    fn from(price: &Price) -> Self {
        Self {
            min_prompt_tokens: price.min_prompt_tokens,
            input: price.input,
            output: price.output,
            reasoning: price.reasoning,
            cache_read: price.cache_read,
            cache_write: price.cache_write,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Flags {
    supports_tools: Option<bool>,
    supports_tool_search: Option<bool>,
    can_disable_reasoning: Option<bool>,
    supports_cache_breakpoint: Option<bool>,
    thinking_format: WireName<ThinkingFormat>,
    reasoning_replay: WireName<ReasoningReplayMode>,
    max_tokens_field: WireName<MaxTokensField>,
    anthropic_thinking: WireName<ThinkingShape>,
    reasoning_budget_min: Option<u64>,
    reasoning_budget_max: Option<u64>,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ThinkingShape {
    #[default]
    None,
    Toggle,
    Adaptive,
    Budget,
}

#[derive(Default, Deserialize)]
struct PublicModalities {
    input: Vec<WireName<Modality>>,
    output: Vec<WireName<Modality>>,
}

fn modalities(values: &[WireName<Modality>]) -> Vec<Modality> {
    values
        .iter()
        .filter_map(WireName::known)
        .filter(|kind| *kind != Modality::Other)
        .collect()
}

#[derive(Deserialize)]
pub(super) struct Discovery {
    models: Vec<AccountModel>,
}

impl CatalogReply for Discovery {
    fn validate(&self) -> Result<(), String> {
        unique_ids(self.models.iter().map(|model| model.slug.as_str()))?;
        if self.models.iter().any(|model| model.display_name.trim().is_empty()) {
            return Err("an account model has no display name".to_owned());
        }
        Ok(())
    }
}

impl Discovery {
    pub(super) fn models(&self) -> Vec<(Model, bool)> {
        let mut models = self.models.iter().collect::<Vec<_>>();
        models.sort_by_key(|model| model.priority);
        models
            .into_iter()
            .map(|model| {
                let reasoning_levels = model
                    .supported_reasoning_levels
                    .iter()
                    .map(|level| (level.effort.as_str() != "none").then(|| level.effort.clone()))
                    .collect::<Vec<_>>();
                (
                    Model {
                        id: model.slug.clone().into(),
                        upstream_id: model.slug.clone().into(),
                        name: model.display_name.clone().into(),
                        protocol: Protocol::OpenaiResponses,
                        limits: Limits {
                            context_window: model.context_window,
                            max_output_tokens: None,
                        },
                        cost: UNKNOWN_COST.into(),
                        caps: Caps {
                            tool_search: model.supports_search_tool,
                            disable_reasoning: (!reasoning_levels.is_empty()).then(|| reasoning_levels.contains(&None)),
                            ..Caps::default()
                        },
                        reasoning_levels: reasoning_levels.into(),
                        dialect: Dialect::default(),
                        modalities: Modalities {
                            input: model.input_modalities.as_deref().map_or_else(
                                || Cow::Borrowed(&[Modality::Text, Modality::Image][..]),
                                |values| modalities(values).into(),
                            ),
                            output: Cow::Borrowed(&[]),
                        },
                    },
                    model.visibility == Visibility::List,
                )
            })
            .collect()
    }
}

#[derive(Deserialize)]
struct AccountModel {
    slug: String,
    display_name: String,
    visibility: Visibility,
    priority: i32,
    context_window: Option<u64>,
    supported_reasoning_levels: Vec<ReasoningPreset>,
    input_modalities: Option<Vec<WireName<Modality>>>,
    supports_search_tool: Option<bool>,
}

#[derive(Deserialize)]
struct ReasoningPreset {
    effort: Effort,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Visibility {
    List,
    #[serde(other)]
    Hidden,
}

fn unique_ids<'a>(ids: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut seen = HashSet::new();
    for id in ids {
        if id.trim().is_empty() || !seen.insert(id) {
            return Err("the catalog has an empty or repeated ID".to_owned());
        }
    }
    Ok(())
}
