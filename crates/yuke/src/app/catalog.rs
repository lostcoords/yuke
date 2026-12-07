//! The answer of `catalog/list`: the providers of the profile with their state, and their models.

use std::rc::Rc;
use yuke_ai::catalog::{Model, Provider, ReasoningLevel};

use yuke_ai::oauth::Flow;
use yuke_ai::{Credential, Modality, ReasoningSettings};
use yuke_engine::{CredentialSource, chain_text};
use yuke_protocol::{
    ModelInfo, ProviderInfo, ProviderState, ReasoningChoice, ReasoningSelection, RefreshCatalogResult,
};

use super::{AppError, Shared, StoredKind, login_source};
use crate::providers::Providers;
use crate::runtime_catalog::CODEX_ID;

/// The info of `provider` in `state`. A provider that is not ready has no models.
pub(super) fn provider_info(providers: &Providers, provider: &Provider, state: ProviderState) -> ProviderInfo {
    let models = match state {
        ProviderState::Ready { .. } => provider
            .models
            .iter()
            .map(|model| model_info(model, providers.hidden(&provider.id, &model.id)))
            .collect(),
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
fn model_info(model: &Model, hidden: bool) -> ModelInfo {
    ModelInfo {
        id: model.id.to_string(),
        name: model.name.to_string(),
        hidden,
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
    let efforts = model.reasoning_levels.iter().filter_map(Clone::clone);
    let levels = std::iter::once(ReasoningLevel::Off).chain(efforts.map(ReasoningLevel::Effort));
    for level in levels {
        if let Ok(settings) = model.reasoning(level.clone()) {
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Refresh {
    Stale,
    Account(u64),
    Now,
}

impl Shared {
    pub(super) async fn load_discovery_cache(&self) {
        if self.models.can_discover() {
            let generation = self.models.generation();
            let account = login_source(self, CODEX_ID, Flow::Codex).account().await;
            if generation == self.models.generation() && self.models.load_discovery(account) {
                self.facts.catalog_changed();
            }
        }
    }

    pub(super) fn login_changed(self: &Rc<Self>, provider: &str, account: Option<&str>) {
        if provider == CODEX_ID {
            self.models.login_changed(account);
            self.start_catalog_refresh(Refresh::Account(self.models.generation()));
        }
        self.facts.catalog_changed();
    }

    pub(super) fn start_catalog_refresh(self: &Rc<Self>, refresh: Refresh) {
        let shared = Rc::clone(self);
        tokio::task::spawn_local(async move {
            _ = shared.refresh_models(refresh).await;
        });
    }

    /// Request both sources now and keep the last valid snapshot for each source on failure.
    pub(crate) async fn refresh_catalog(&self) -> Result<RefreshCatalogResult, AppError> {
        self.refresh_models(Refresh::Now).await
    }

    async fn refresh_models(&self, refresh: Refresh) -> Result<RefreshCatalogResult, AppError> {
        tokio::select! {
            biased;
            () = self.catalog_stop.cancelled() => Err(AppError::Stopped),
            result = self.refresh_sources(refresh) => Ok(result),
        }
    }

    async fn refresh_sources(&self, refresh: Refresh) -> RefreshCatalogResult {
        let _refresh = self.models.refreshing.lock().await;
        let mut errors = Vec::new();
        if matches!(refresh, Refresh::Account(generation) if generation != self.models.generation()) {
            return RefreshCatalogResult { errors };
        }
        let earlier = self.providers();
        if let Err(error) = self
            .models
            .refresh_public(&self.machine.http, refresh == Refresh::Now)
            .await
        {
            errors.push(format!("Yuke catalog: {error}"));
        }
        if !Rc::ptr_eq(&earlier, &self.providers()) {
            self.facts.catalog_changed();
        }
        if self.models.can_discover() {
            let earlier = self.providers();
            if let Err(error) = self.refresh_discovery(refresh).await {
                errors.push(format!("Codex model discovery: {error}"));
            }
            if !Rc::ptr_eq(&earlier, &self.providers()) {
                self.facts.catalog_changed();
            }
        }
        RefreshCatalogResult { errors }
    }

    async fn refresh_discovery(&self, refresh: Refresh) -> Result<(), String> {
        let generation = self.models.generation();
        let source = login_source(self, CODEX_ID, Flow::Codex);
        if !source.has_pushed() {
            let stored = crate::auth::stored_kinds(self.machine.paths.data.clone())
                .await
                .map_err(|error| chain_text(&*error))?;
            if stored.get(CODEX_ID) != Some(&StoredKind::Login) && !source.has_pushed() {
                return Ok(());
            }
        }
        if matches!(refresh, Refresh::Account(_)) {
            self.load_discovery_cache().await;
        }
        let credential = source.credential().await.map_err(|error| chain_text(&*error))?;
        if let Credential::OAuth(credential) = credential {
            self.models
                .discover(&self.machine.http, credential, generation, refresh != Refresh::Stale)
                .await?;
        }
        Ok(())
    }
}
