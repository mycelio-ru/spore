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
pub enum Capability {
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
    pub limits: JsLimits,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, serde::Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JsLimits {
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
    let input = String::deserialize(d)?;
    size_bytes(&input)
        .and_then(|n| usize::try_from(n).ok())
        .and_then(NonZeroUsize::new)
        .map(Some)
        .ok_or_else(|| serde::de::Error::custom("max_source_size requires a positive size"))
}

fn execution_timeout<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Duration>, D::Error> {
    use serde::de::Error;
    let input = String::deserialize(d)?;
    let duration = positive_duration(&input).ok_or_else(|| {
        D::Error::custom("execution_timeout requires a positive duration such as 500ms or 30s")
    })?;
    Ok(Some(duration))
}

pub fn size_bytes(input: &str) -> Option<u64> {
    let split = input.find(|c: char| !c.is_ascii_digit())?;
    let (number, unit) = input.split_at(split);
    if !matches!(
        unit,
        "B" | "KB" | "MB" | "GB" | "TB" | "Ki" | "KiB" | "Mi" | "MiB" | "Gi" | "GiB" | "Ti" | "TiB"
    ) {
        return None;
    }
    // parse-size rounds fractional bytes. Only pass whole quantities to it.
    number.parse::<u64>().ok()?;
    parse_size::parse_size(input).ok()
}

pub fn duration_ms(input: &str) -> Option<u64> {
    let split = input.find(|c: char| !c.is_ascii_digit() && c != '.')?;
    let (number, unit) = input.split_at(split);
    if !matches!(unit, "ms" | "s" | "m" | "h" | "d") {
        return None;
    }
    if unit == "ms" {
        return number.parse().ok();
    }
    let duration = humantime::parse_duration(input).ok()?;
    if duration.subsec_nanos() % 1_000_000 != 0 {
        return None;
    }
    duration.as_millis().try_into().ok()
}

pub fn positive_duration(input: &str) -> Option<Duration> {
    duration_ms(input)
        .map(Duration::from_millis)
        .filter(|t| !t.is_zero() && tokio::time::Instant::now().checked_add(*t).is_some())
}

fn inherit<T: Ord + Copy>(
    name: &str,
    parent: Option<T>,
    requested: &mut Option<T>,
) -> crate::Result<()> {
    if let Some(max) = parent {
        if *requested.get_or_insert(max) > max {
            return Err(crate::Error::ModuleLimit(format!(
                "{name} exceeds module limit"
            )));
        }
    }
    Ok(())
}

impl JsOptions {
    pub fn enabled(&self, capability: Capability) -> bool {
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

    pub fn handler(
        &self,
        capabilities: Option<BTreeSet<Capability>>,
        limits: JsLimits,
    ) -> crate::Result<Self> {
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

    pub fn narrow(&self, mut requested: Self) -> crate::Result<Self> {
        if let Some(set) = &requested.capabilities {
            for &cap in set {
                if !self.enabled(cap) {
                    return Err(crate::Error::Capability(format!(
                        "JS capability {cap:?} exceeds module permissions"
                    )));
                }
            }
        } else {
            requested.capabilities.clone_from(&self.capabilities);
        }
        let max = self.max_call_depth();
        if let Some(limit) = requested.limits.max_call_depth {
            if limit.get() > max {
                return Err(crate::Error::CallDepth(format!(
                    "max_call_depth exceeds maximum {max}"
                )));
            }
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
