//! The model sources and the effective provider snapshot shared by the app.

mod cache;
mod sources;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use tokio::sync::Mutex;
use yuke_ai::OAuth;
use yuke_credentials::CredentialFile;
use yuke_http::Client;
use yuke_http::http::{HeaderMap, HeaderName, HeaderValue, header};

use self::cache::{Cached, Scope};
use self::sources::{Discovery, PublicCatalog};
use crate::providers::{LocalProviders, Providers, uses_codex_discovery};

const PUBLIC_URL: &str = "https://catalog.yuke.sh/v1/catalog?executable=true";
/// The `client_version` and endpoint documented in OpenAI's "Roll out a gateway" guide.
const CODEX_URL: &str = "https://chatgpt.com/backend-api/codex/models?client_version=0.162.1";
pub(crate) const CODEX_ID: &str = "openai-codex";

#[derive(Clone)]
pub(crate) struct Endpoints {
    pub(crate) public: Option<String>,
    pub(crate) codex: Option<String>,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            public: Some(PUBLIC_URL.to_owned()),
            codex: Some(CODEX_URL.to_owned()),
        }
    }
}

impl Endpoints {
    pub(crate) const DISABLED: Self = Self {
        public: None,
        codex: None,
    };
}

pub(crate) struct Catalog {
    endpoints: Endpoints,
    public_file: CredentialFile,
    discovery_file: CredentialFile,
    state: RefCell<State>,
    /// Changes of the active login invalidate discovery results still in flight.
    generation: Cell<u64>,
    /// Startup, a login change, and a manual refresh share one writer.
    pub(crate) refreshing: Mutex<()>,
}

struct State {
    local: Rc<LocalProviders>,
    effective: Rc<Providers>,
    public: Option<Rc<Cached<PublicCatalog>>>,
    discovered: Option<Discovered>,
}

struct Discovered {
    cache: Rc<Cached<Discovery>>,
    /// A reply without a reusable account scope belongs to this exact credential.
    credential: Option<OAuth>,
}

fn account_header(credential: &OAuth) -> Option<&yuke_ai::Header> {
    let name = yuke_ai::oauth::Flow::Codex.account_header()?;
    credential
        .headers
        .iter()
        .find(|header| header.name.eq_ignore_ascii_case(name))
}

impl State {
    fn rebuild(&mut self) -> bool {
        let effective = self.local.effective(
            self.public.iter().flat_map(|cached| cached.reply.models()),
            self.discovered
                .as_ref()
                .map(|model_list| (CODEX_ID, model_list.cache.reply.models())),
        );
        if self.effective.as_ref() == &effective {
            return false;
        }
        self.effective = Rc::new(effective);
        true
    }
}

impl Catalog {
    pub(crate) fn load(folder: &Path, endpoints: Endpoints, local: LocalProviders) -> Self {
        let public_file = CredentialFile::new(folder, "model-catalog");
        let discovery_file = CredentialFile::new(folder, "codex-models");
        let public = endpoints.public.as_ref().and_then(|endpoint| {
            Cached::<PublicCatalog>::read(
                &public_file,
                &Scope {
                    endpoint: endpoint.clone(),
                    account: None,
                },
            )
            .map(Rc::new)
        });
        let effective = local.effective(public.iter().flat_map(|cached| cached.reply.models()), None);
        Self {
            endpoints,
            public_file,
            discovery_file,
            state: RefCell::new(State {
                local: Rc::new(local),
                effective: Rc::new(effective),
                public,
                discovered: None,
            }),
            generation: Cell::new(0),
            refreshing: Mutex::new(()),
        }
    }

    pub(crate) fn providers(&self) -> Rc<Providers> {
        Rc::clone(&self.state.borrow().effective)
    }

    pub(crate) fn set_local(&self, local: Rc<LocalProviders>) -> Rc<LocalProviders> {
        let mut state = self.state.borrow_mut();
        let old = std::mem::replace(&mut state.local, local);
        state.rebuild();
        old
    }

    pub(crate) fn can_discover(&self) -> bool {
        self.endpoints.codex.is_some() && self.providers().get(CODEX_ID).is_ok_and(uses_codex_discovery)
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.get()
    }

    pub(crate) fn login_changed(&self) {
        self.generation.update(|generation| generation + 1);
    }

    pub(crate) fn has_discovery(&self) -> bool {
        self.state.borrow().discovered.is_some()
    }

    /// Drop the previous login's snapshot before it can supply models for the current login.
    pub(crate) fn reconcile(&self, credential: Option<&OAuth>) -> bool {
        let mut state = self.state.borrow_mut();
        if state.discovered.as_ref().is_some_and(|discovered| {
            !credential.is_some_and(|credential| match &discovered.credential {
                Some(previous) => previous == credential,
                None => discovered.cache.account() == account_header(credential).map(|header| header.value.as_ref()),
            })
        }) {
            state.discovered = None;
            return state.rebuild();
        }
        false
    }

    pub(crate) fn load_discovery(&self, credential: &OAuth) -> bool {
        if self.has_discovery() {
            return false;
        }
        let Some(account) = account_header(credential) else {
            return false;
        };
        let Some(endpoint) = &self.endpoints.codex else {
            return false;
        };
        let scope = Scope {
            endpoint: endpoint.clone(),
            account: Some(account.value.to_string()),
        };
        let cached = Cached::read(&self.discovery_file, &scope).filter(Cached::can_use_discovery_cache);
        let Some(cached) = cached else { return false };
        let mut state = self.state.borrow_mut();
        state.discovered = Some(Discovered {
            cache: Rc::new(cached),
            credential: None,
        });
        state.rebuild()
    }

    pub(crate) fn discovery_is_fresh(&self) -> bool {
        self.state
            .borrow()
            .discovered
            .as_ref()
            .is_some_and(|discovered| discovered.cache.is_fresh())
    }

    pub(crate) async fn refresh_public(&self, client: &Client, force: bool) -> Result<(), String> {
        let Some(endpoint) = &self.endpoints.public else {
            return Ok(());
        };
        let scope = Scope {
            endpoint: endpoint.clone(),
            account: None,
        };
        let previous = self.state.borrow().public.clone();
        if !force && previous.as_ref().is_some_and(|cached| cached.is_fresh()) {
            return Ok(());
        }
        let cached =
            Rc::new(Cached::<PublicCatalog>::fetch(client, scope, HeaderMap::new(), previous.as_deref(), force).await?);
        let saved = cached.write(self.public_file.clone()).await;
        let mut state = self.state.borrow_mut();
        state.public = Some(cached);
        state.rebuild();
        saved
    }

    pub(crate) async fn discover(
        &self,
        client: &Client,
        credential: OAuth,
        generation: u64,
        force: bool,
    ) -> Result<(), String> {
        let Some(endpoint) = &self.endpoints.codex else {
            return Ok(());
        };
        if generation != self.generation.get() || !self.can_discover() {
            return Ok(());
        }
        self.reconcile(Some(&credential));
        let account_header = account_header(&credential);
        let scope = Scope {
            endpoint: endpoint.clone(),
            account: account_header.map(|header| header.value.to_string()),
        };
        let previous = self
            .state
            .borrow()
            .discovered
            .as_ref()
            .map(|discovered| Rc::clone(&discovered.cache));
        let previous_disk = if previous.is_none() && scope.account.is_some() {
            Cached::read(&self.discovery_file, &scope)
        } else {
            None
        };
        let previous = previous.as_deref().or(previous_disk.as_ref());
        let mut headers = HeaderMap::new();
        let mut authorization = HeaderValue::from_str(&format!("Bearer {}", credential.access_token))
            .map_err(|_| "invalid Codex access token header")?;
        authorization.set_sensitive(true);
        headers.insert(header::AUTHORIZATION, authorization);
        if let Some(account_header) = account_header {
            headers.insert(
                HeaderName::from_bytes(account_header.name.as_bytes())
                    .map_err(|_| "invalid Codex account header name")?,
                HeaderValue::from_str(&account_header.value).map_err(|_| "invalid Codex account header")?,
            );
        }
        let save = scope.account.is_some();
        let cached = Rc::new(Cached::<Discovery>::fetch(client, scope, headers, previous, force).await?);
        // A login without an account ID has no stable key for a disk cache.
        let saved = if save {
            cached.write(self.discovery_file.clone()).await
        } else {
            Ok(())
        };
        if generation != self.generation.get() {
            return Ok(());
        }
        let mut state = self.state.borrow_mut();
        let credential = (!save || cached.no_store()).then_some(credential);
        state.discovered = Some(Discovered {
            cache: cached,
            credential,
        });
        state.rebuild();
        saved
    }
}
