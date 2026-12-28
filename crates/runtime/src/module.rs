use serde::Deserialize;
use std::{collections::BTreeSet, num::NonZeroUsize, path::PathBuf, time::Duration};

#[derive(Debug, Deserialize)]
pub struct Module {
    pub name: String,
    pub entrypoint: PathBuf,
    #[serde(default)]
    pub js: JsOptions,
}

#[derive(Clone, Copy, Debug, Deserialize, serde::Serialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Capability {
    Console,
    Instance,
    Metric,
    Bytes,
    Codec,
    Message,
    Tensor,
    Image,
    Canvas,
    Channel,
    Volume,
    Database,
    HttpClient,
    Websocket,
    Audio,
    Media,
    Signal,
    Model,
    Memory,
    Agent,
    Tool,
}

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JsOptions {
    pub(crate) capabilities: Option<BTreeSet<Capability>>,
    #[serde(default)]
    pub(crate) limits: JsLimits,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, serde::Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct JsLimits {
    pub max_call_depth: Option<NonZeroUsize>,
    pub max_pending_operations: Option<NonZeroUsize>,
    pub max_timers: Option<NonZeroUsize>,
    pub max_imports: Option<usize>,
    #[serde(default, deserialize_with = "source_size")]
    pub max_source_size: Option<NonZeroUsize>,
    #[serde(default, deserialize_with = "execution_timeout")]
    pub execution_timeout: Option<Duration>,
}

fn source_size<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<NonZeroUsize>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Size {
        Bytes(NonZeroUsize),
        Text(String),
    }
    let input = match Size::deserialize(d)? {
        Size::Bytes(n) => return Ok(Some(n)),
        Size::Text(s) => s,
    };
    let bytes = [("MB", 1_000_000), ("KB", 1_000), ("B", 1)]
        .into_iter()
        .find_map(|(suffix, factor)| {
            input
                .strip_suffix(suffix)?
                .parse::<usize>()
                .ok()?
                .checked_mul(factor)
        })
        .and_then(NonZeroUsize::new)
        .ok_or_else(|| {
            serde::de::Error::custom(
                "max_source_size requires positive bytes or a size such as 1MB",
            )
        })?;
    Ok(Some(bytes))
}

fn execution_timeout<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Duration>, D::Error> {
    use serde::de::Error;
    let input = String::deserialize(d)?;
    let duration = positive_duration(&input).ok_or_else(|| {
        D::Error::custom("execution_timeout requires a positive duration such as 500ms or 30s")
    })?;
    Ok(Some(duration))
}

pub(crate) fn positive_duration(input: &str) -> Option<Duration> {
    input
        .strip_suffix("ms")
        .and_then(|n| n.parse().ok())
        .map(Duration::from_millis)
        .or_else(|| {
            input
                .strip_suffix('s')
                .and_then(|n| n.parse().ok())
                .map(Duration::from_secs)
        })
        .filter(|t| !t.is_zero() && tokio::time::Instant::now().checked_add(*t).is_some())
}

fn inherit<T: Ord + Copy>(
    name: &str,
    parent: Option<T>,
    requested: &mut Option<T>,
) -> anyhow::Result<()> {
    if let Some(max) = parent {
        anyhow::ensure!(
            *requested.get_or_insert(max) <= max,
            "{name} exceeds module limit"
        );
    }
    Ok(())
}

impl JsOptions {
    pub(crate) fn enabled(&self, capability: Capability) -> bool {
        use Capability::*;
        let Some(set) = &self.capabilities else {
            return true;
        };
        set.contains(&capability)
            || match capability {
                Message => self.enabled(Channel),
                Image => [Message, Canvas, Media]
                    .into_iter()
                    .any(|c| self.enabled(c)),
                Tensor => self.enabled(Image) || self.enabled(Model),
                Bytes => [Codec, Message, Database, HttpClient, Websocket, Audio]
                    .into_iter()
                    .any(|c| self.enabled(c)),
                _ => false,
            }
    }

    pub(crate) fn empty(&self) -> bool {
        self.capabilities.as_ref().is_some_and(BTreeSet::is_empty)
    }

    pub(crate) fn max_call_depth(&self) -> usize {
        self.limits.max_call_depth.map_or_else(
            || boa_engine::vm::RuntimeLimits::default().recursion_limit(),
            |limit| limit.get(),
        )
    }

    pub(crate) fn handler(
        &self,
        capabilities: Option<BTreeSet<Capability>>,
        limits: JsLimits,
    ) -> anyhow::Result<Self> {
        let capabilities = capabilities.unwrap_or_else(|| {
            [Capability::Console, Capability::Bytes]
                .into_iter()
                .filter(|&cap| self.enabled(cap))
                .collect()
        });
        self.narrow(Self {
            capabilities: Some(capabilities),
            limits,
        })
    }

    pub(crate) fn narrow(&self, mut requested: Self) -> anyhow::Result<Self> {
        if let Some(set) = &requested.capabilities {
            for &cap in set {
                anyhow::ensure!(
                    self.enabled(cap),
                    "JS capability {cap:?} exceeds module permissions"
                );
            }
        } else {
            requested.capabilities.clone_from(&self.capabilities);
        }
        let max = self.max_call_depth();
        if let Some(limit) = requested.limits.max_call_depth {
            anyhow::ensure!(limit.get() <= max, "max_call_depth exceeds maximum {max}");
        } else {
            requested.limits.max_call_depth = self.limits.max_call_depth;
        }
        let limits = &mut requested.limits;
        inherit(
            "max_pending_operations",
            self.limits.max_pending_operations,
            &mut limits.max_pending_operations,
        )?;
        inherit(
            "max_imports",
            self.limits.max_imports,
            &mut limits.max_imports,
        )?;
        inherit(
            "max_source_size",
            self.limits.max_source_size,
            &mut limits.max_source_size,
        )?;
        inherit("max_timers", self.limits.max_timers, &mut limits.max_timers)?;
        inherit(
            "execution_timeout",
            self.limits.execution_timeout,
            &mut limits.execution_timeout,
        )?;
        Ok(requested)
    }
}
