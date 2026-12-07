//! Read and replace the last valid reply for a catalog endpoint.

use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use yuke_credentials::CredentialFile;
use yuke_engine::chain_text;
use yuke_http::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use yuke_http::{Client, Request};

use super::sources::PublicCatalog;

const DEFAULT_MAX_AGE: u64 = 300;
const FETCH_LIMIT: Duration = Duration::from_secs(8);
const BODY_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    url: String,
    policy: Policy,
    body: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Policy {
    etag: Option<String>,
    fresh_until: u64,
    max_age: u64,
    no_store: bool,
    no_cache: bool,
}

pub(super) struct Cached {
    record: Record,
    pub(super) reply: Rc<PublicCatalog>,
}

impl Cached {
    pub(super) fn read(file: &CredentialFile, url: &str) -> Option<Self> {
        let record = file.read::<Option<Record>>().ok().flatten()?;
        if record.url != url || record.policy.no_store {
            return None;
        }
        Self::decode(record).ok()
    }

    fn decode(record: Record) -> Result<Self, String> {
        let reply: PublicCatalog =
            serde_json::from_str(&record.body).map_err(|error| format!("invalid catalog JSON: {error}"))?;
        reply.validate()?;
        Ok(Self {
            record,
            reply: Rc::new(reply),
        })
    }

    pub(super) fn is_fresh(&self) -> bool {
        !self.record.policy.no_cache && now() < self.record.policy.fresh_until
    }

    pub(super) async fn fetch(
        client: &Client,
        url: &str,
        previous: Option<&Self>,
        force: bool,
    ) -> Result<Self, String> {
        let previous = previous.filter(|cached| !cached.record.policy.no_store);
        let mut headers = HeaderMap::new();
        let etag = previous
            .and_then(|cached| cached.record.policy.etag.as_deref())
            .and_then(|etag| HeaderValue::from_str(etag).ok());
        let validating = etag.is_some();
        if let Some(etag) = etag {
            headers.insert(header::IF_NONE_MATCH, etag);
        }
        if force {
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        }
        let mut request = Request::new(Method::GET, url);
        request.headers = headers;
        request.deadline = Some(Instant::now() + FETCH_LIMIT);
        let mut response = client.send(request).await.map_err(|error| chain_text(&error))?;
        if response.status == StatusCode::NOT_MODIFIED
            && validating
            && let Some(previous) = previous
        {
            let policy = Policy::from_headers(&response.headers, Some(&previous.record.policy));
            return Ok(Self {
                record: Record {
                    policy,
                    ..previous.record.clone()
                },
                reply: Rc::clone(&previous.reply),
            });
        }
        if response.status != StatusCode::OK {
            return Err(format!("HTTP {}", response.status));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.body.chunk().await {
            let chunk = chunk.map_err(|error| chain_text(&error))?;
            if bytes.len() + chunk.len() > BODY_LIMIT {
                return Err("the catalog reply exceeds the body limit".to_owned());
            }
            bytes.extend_from_slice(&chunk);
        }
        let body = String::from_utf8(bytes).map_err(|error| error.to_string())?;
        let policy = Policy::from_headers(&response.headers, None);
        Self::decode(Record {
            url: url.to_owned(),
            policy,
            body,
        })
    }

    pub(super) async fn write(&self, file: CredentialFile) -> Result<(), String> {
        let record = self.record.clone();
        tokio::task::spawn_blocking(move || {
            let locked = file.lock().map_err(|error| chain_text(&error))?;
            let record = (!record.policy.no_store).then_some(record);
            locked.write(&record).map_err(|error| chain_text(&error))
        })
        .await
        .map_err(|error| chain_text(&error))?
    }
}

impl Policy {
    fn from_headers(headers: &HeaderMap, previous: Option<&Self>) -> Self {
        let mut no_store = false;
        let mut no_cache = false;
        let mut max_age = DEFAULT_MAX_AGE;
        if !headers.contains_key(header::CACHE_CONTROL)
            && let Some(previous) = previous
        {
            no_store = previous.no_store;
            no_cache = previous.no_cache;
            max_age = previous.max_age;
        }
        for value in headers
            .get_all(header::CACHE_CONTROL)
            .iter()
            .filter_map(|value| value.to_str().ok())
        {
            for directive in value.split(',') {
                let (name, value) = directive.split_once('=').unwrap_or((directive, ""));
                match name.trim().to_ascii_lowercase().as_str() {
                    "no-store" => no_store = true,
                    "no-cache" => no_cache = true,
                    "max-age" => {
                        max_age = value.trim().trim_matches('"').parse().unwrap_or(0);
                    }
                    _ => {}
                }
            }
        }
        let age = headers
            .get(header::AGE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        Self {
            etag: headers
                .get(header::ETAG)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
                .or_else(|| previous.and_then(|previous| previous.etag.clone())),
            fresh_until: now().saturating_add(max_age.saturating_sub(age)),
            max_age,
            no_store,
            no_cache,
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
