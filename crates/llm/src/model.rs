use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use spore_http::{
    ClientOptions, absolute_http_url,
    http::{HeaderValue, header::AUTHORIZATION},
};
use std::{collections::BTreeMap, num::NonZeroUsize};
use tokio::sync::Semaphore;
use url::Url;

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Limits {
    max_concurrent_requests: usize,
    max_queue_size: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_concurrent_requests: 16,
            max_queue_size: 128,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Retry {
    pub max_attempts: u32,
    pub backoff_ms: u32,
    pub max_backoff_ms: u32,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            max_attempts: 1,
            backoff_ms: 500,
            max_backoff_ms: 10000,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TokenCounting {
    #[default]
    Auto,
    Local,
    Provider,
    Estimate,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    Vision,
    Audio,
    Video,
    Tools,
    ParallelToolCalls,
    StructuredOutput,
}

#[derive(Debug, Default, Deserialize)]
#[serde(transparent)]
pub struct Capabilities(pub BTreeMap<Feature, bool>);

impl Capabilities {
    /// A known restriction wins. Missing information permits a first request.
    pub fn effective(&self, feature: Feature, server: &Self, adapter: &Self) -> Option<bool> {
        let mut supported = None;
        for source in [self, server, adapter] {
            match source.0.get(&feature) {
                Some(false) => return Some(false),
                Some(true) => supported = Some(true),
                None => {}
            }
        }
        if feature == Feature::ParallelToolCalls
            && self.effective(Feature::Tools, server, adapter) == Some(false)
        {
            return Some(false);
        }
        supported
    }

    pub fn check(&self, required: &[Feature], server: &Self, adapter: &Self) -> Result<()> {
        for &feature in required {
            ensure!(
                self.effective(feature, server, adapter) != Some(false),
                "unsupported model capability: {feature:?}"
            );
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    #[serde(default)]
    limits: Limits,
    #[serde(default)]
    retry: Retry,
    model: String,
    base_url: Option<String>,
    http_client: Option<String>,
    #[serde(default)]
    stream: bool,
    enable_thinking: Option<bool>,
    max_context_tokens: Option<NonZeroUsize>,
    #[serde(default)]
    token_counting: TokenCounting,
    #[serde(default)]
    capabilities: Capabilities,
}

#[derive(Debug)]
pub struct Model {
    pub(crate) admitted: Semaphore,
    pub(crate) active: Semaphore,
    pub(crate) retry: Retry,
    pub name: String,
    pub endpoint: Url,
    pub http_client: Option<String>,
    pub(crate) authorization: Option<HeaderValue>,
    pub stream: bool,
    pub enable_thinking: Option<bool>,
    pub max_context_tokens: Option<NonZeroUsize>,
    pub token_counting: TokenCounting,
    pub capabilities: Capabilities,
}

impl Declaration {
    pub fn resolve(
        self,
        clients: &BTreeMap<String, ClientOptions>,
        api_key: Option<String>,
    ) -> Result<Model> {
        self.resolve_endpoint(clients, api_key, "chat/completions")
    }

    pub fn resolve_embeddings(
        self,
        clients: &BTreeMap<String, ClientOptions>,
        api_key: Option<String>,
    ) -> Result<Model> {
        ensure!(
            self.enable_thinking.is_none(),
            "enable_thinking requires openai-chat"
        );
        self.resolve_endpoint(clients, api_key, "embeddings")
    }

    fn resolve_endpoint(
        self,
        clients: &BTreeMap<String, ClientOptions>,
        api_key: Option<String>,
        path: &str,
    ) -> Result<Model> {
        ensure!(!self.model.trim().is_empty(), "model name must be nonempty");
        let client = self
            .http_client
            .as_ref()
            .map(|id| {
                clients
                    .get(id)
                    .with_context(|| format!("unknown http-client '{id}'"))
            })
            .transpose()?;
        let base = match (self.base_url, client.and_then(|c| c.base_url.as_ref())) {
            (Some(raw), None) => absolute_http_url(&raw)?,
            (None, Some(base)) => base.clone(),
            _ => anyhow::bail!("set base_url exactly once on the model or http-client"),
        };
        ensure!(
            base.path().ends_with('/')
                && base.query().is_none()
                && base.fragment().is_none()
                && base.username().is_empty()
                && base.password().is_none(),
            "base_url must end in / without credentials, query or fragment"
        );
        let authorization = if let Some(key) = api_key {
            ensure!(
                !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic()),
                "invalid api_key"
            );
            ensure!(
                !client.is_some_and(|c| c.headers.contains_key(AUTHORIZATION)),
                "api_key conflicts with http-client Authorization"
            );
            let mut value = HeaderValue::from_str(&format!("Bearer {key}"))?;
            value.set_sensitive(true);
            Some(value)
        } else {
            None
        };
        ensure!(
            !(self.capabilities.0.get(&Feature::Tools) == Some(&false)
                && self.capabilities.0.get(&Feature::ParallelToolCalls) == Some(&true)),
            "parallel_tool_calls requires tools"
        );
        let active = self.limits.max_concurrent_requests;
        let capacity = active.saturating_add(self.limits.max_queue_size);
        ensure!(
            active > 0 && capacity <= Semaphore::MAX_PERMITS,
            "invalid model request capacity"
        );
        ensure!(
            self.retry.max_attempts > 0 && self.retry.backoff_ms <= self.retry.max_backoff_ms,
            "invalid model retry settings"
        );
        Ok(Model {
            admitted: Semaphore::new(capacity),
            active: Semaphore::new(active),
            retry: self.retry,
            name: self.model,
            endpoint: base.join(path)?,
            http_client: self.http_client,
            authorization,
            stream: self.stream,
            enable_thinking: self.enable_thinking,
            max_context_tokens: self.max_context_tokens,
            token_counting: self.token_counting,
            capabilities: self.capabilities,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Feature::*;

    #[test]
    fn preflight_preserves_unknown_and_honors_each_veto() {
        let config =
            Capabilities([(Vision, true), (StructuredOutput, true), (Audio, false)].into());
        let server = Capabilities([(Vision, false), (Tools, true)].into());
        let adapter = Capabilities([(StructuredOutput, false)].into());
        let unknown = Capabilities::default();
        assert_eq!(config.effective(Tools, &unknown, &unknown), None);
        assert_eq!(config.effective(Tools, &server, &adapter), Some(true));
        config.check(&[], &server, &adapter).unwrap();
        config
            .check(&[Vision, StructuredOutput, Tools], &unknown, &unknown)
            .unwrap();
        for feature in [Vision, StructuredOutput, Audio] {
            assert!(config.check(&[Tools, feature], &server, &adapter).is_err());
        }
        let no_tools = Capabilities([(Tools, false)].into());
        assert!(
            config
                .check(&[ParallelToolCalls], &server, &no_tools)
                .is_err()
        );
    }
}
