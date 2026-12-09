//! The effective model catalog and its public refresh.

use std::rc::Rc;
use yuke_ai::catalog::{Model, Provider, ReasoningLevel};
use yuke_ai::{Modality, ReasoningSettings};
use yuke_protocol::{
    ModelInfo, ProviderInfo, ProviderState, ReasoningChoice, ReasoningSelection, RefreshCatalogResult,
};

use super::{AppError, Shared};

/// The info of `provider` in `state`. A provider that is not ready has no models.
pub(super) fn provider_info(provider: &Provider, state: ProviderState) -> ProviderInfo {
    let models = match state {
        ProviderState::Ready { .. } => provider.models.iter().map(model_info).collect(),
        ProviderState::NeedsApiKey { .. } | ProviderState::NeedsLogin => Vec::new(),
    };
    ProviderInfo {
        id: provider.id.to_string(),
        name: provider.name.to_string(),
        state,
        models,
    }
}

/// The info of `model`.
fn model_info(model: &Model) -> ModelInfo {
    ModelInfo {
        id: model.id.to_string(),
        name: model.name.to_string(),
        context_window: model.limits.context_window,
        max_output_tokens: model.limits.max_output_tokens,
        reasoning: reasoning_choices(model),
        cost: model.cost.to_vec(),
        tools: model.caps.tools,
        tool_search: model.caps.tool_search,
        input: model
            .modalities
            .input
            .iter()
            .copied()
            // The catalog never lists `Other`, and the protocol does not name it.
            .filter(|kind| *kind != Modality::Other)
            .collect(),
    }
}

/// The reasoning choices of `model`: the endpoint default, then off and each effort of the catalog that the model
/// takes, each once. An effort that the catalog does not list is not a choice.
pub(super) fn reasoning_choices(model: &Model) -> Vec<ReasoningChoice> {
    let mut choices = vec![ReasoningChoice {
        level: ReasoningSelection::Default,
        settings: ReasoningSettings::default(),
    }];
    let efforts = model.reasoning_levels.iter().filter_map(|level| *level);
    let levels = std::iter::once(ReasoningLevel::Off).chain(efforts.map(ReasoningLevel::Effort));
    for level in levels {
        if let Ok(settings) = model.reasoning(level) {
            let level = match level {
                ReasoningLevel::Off => ReasoningSelection::Off,
                ReasoningLevel::Effort(effort) => ReasoningSelection::Effort(effort),
            };
            // `providers.json` can list a level twice, and a client keys the choices by level.
            if choices.iter().all(|choice| choice.level != level) {
                choices.push(ReasoningChoice { level, settings });
            }
        }
    }
    choices
}

impl Shared {
    pub(super) fn start_catalog_refresh(self: &Rc<Self>) {
        let shared = Rc::clone(self);
        tokio::task::spawn_local(async move {
            _ = shared.refresh_models(false).await;
        });
    }

    /// Refresh the public catalog now. A failed refresh keeps the previous data.
    pub(crate) async fn refresh_catalog(&self) -> Result<RefreshCatalogResult, AppError> {
        self.refresh_models(true).await
    }

    async fn refresh_models(&self, force: bool) -> Result<RefreshCatalogResult, AppError> {
        tokio::select! {
            biased;
            () = self.catalog_stop.cancelled() => Err(AppError::Stopped),
            result = self.models.refresh(&self.machine.http, force) => {
                let (changed, result) = result;
                if changed {
                    self.facts.catalog_changed();
                }
                let errors = result.err().map(|error| format!("Yuke catalog: {error}")).into_iter().collect();
                Ok(RefreshCatalogResult { errors })
            }
        }
    }
}
