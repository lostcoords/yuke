//! The public model catalog and the effective provider snapshot shared by the app.

mod cache;
mod sources;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use tokio::sync::Mutex;
use yuke_credentials::CredentialFile;
use yuke_http::Client;

use self::cache::Cached;
use crate::providers::{LocalProviders, Providers};

pub(crate) const PUBLIC_URL: &str = "https://catalog.yuke.sh/v1/catalog?executable=true";

pub(crate) struct Catalog {
    url: Option<String>,
    file: CredentialFile,
    state: RefCell<State>,
    refreshing: Mutex<()>,
}

struct State {
    local: Rc<LocalProviders>,
    effective: Rc<Providers>,
    public: Option<Rc<Cached>>,
}

impl State {
    fn rebuild(&mut self) -> bool {
        let effective = self
            .local
            .effective(self.public.iter().flat_map(|cached| cached.reply.models()));
        if self.effective.as_ref() == &effective {
            return false;
        }
        self.effective = Rc::new(effective);
        true
    }
}

impl Catalog {
    pub(crate) fn load(folder: &Path, url: Option<String>, local: LocalProviders) -> Self {
        let file = CredentialFile::new(folder, "model-catalog");
        let public = url.as_ref().and_then(|url| Cached::read(&file, url)).map(Rc::new);
        let effective = local.effective(public.iter().flat_map(|cached| cached.reply.models()));
        Self {
            url,
            file,
            state: RefCell::new(State {
                local: Rc::new(local),
                effective: Rc::new(effective),
                public,
            }),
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

    /// Refresh stale data, or revalidate now with `force`. A disk error does not discard a valid reply.
    pub(crate) async fn refresh(&self, client: &Client, force: bool) -> (bool, Result<(), String>) {
        let Some(url) = &self.url else {
            return (false, Ok(()));
        };
        let _refresh = self.refreshing.lock().await;
        let previous = self.state.borrow().public.clone();
        if !force && previous.as_ref().is_some_and(|cached| cached.is_fresh()) {
            return (false, Ok(()));
        }
        let cached = match Cached::fetch(client, url, previous.as_deref(), force).await {
            Ok(cached) => cached,
            Err(error) => return (false, Err(error)),
        };
        let saved = cached.write(self.file.clone()).await;
        let mut state = self.state.borrow_mut();
        state.public = Some(Rc::new(cached));
        (state.rebuild(), saved)
    }
}
