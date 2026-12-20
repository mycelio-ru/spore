use super::device::{Capture, Device, Transmit};
use crate::processor::{Descriptor, PortBinding, SignalProcessor};
use anyhow::{Context, Result};
use signal_processor_abi::SporeStatus;
use std::collections::BTreeMap;
use tokio::sync::watch;

pub(super) enum Resource {
    Processor(SignalProcessor),
    Device(Device),
}

impl Resource {
    pub fn descriptor(&self) -> Option<&Descriptor> {
        match self {
            Self::Processor(p) => Some(p.descriptor()),
            Self::Device(_) => None,
        }
    }

    pub async fn begin(
        &mut self,
        name: &str,
        ports: BTreeMap<String, PortBinding>,
        capture: Option<Capture>,
        tx: Option<Transmit>,
    ) -> Result<()> {
        match self {
            Self::Processor(p) => p.begin(ports).await,
            Self::Device(h) => {
                let Some(PortBinding::Output(stream) | PortBinding::Input(stream)) =
                    ports.into_values().next()
                else {
                    anyhow::bail!("{name}: missing device binding");
                };
                h.start(stream, capture, tx)
                    .await
                    .with_context(|| name.to_owned())
            }
        }
    }

    pub fn completion(&self) -> watch::Receiver<Option<Result<(), String>>> {
        match self {
            Self::Processor(p) => p.completion(),
            Self::Device(h) => h.completion(),
        }
    }

    pub fn interrupt(&self, status: SporeStatus) {
        match self {
            Self::Processor(p) => p.interrupt(status),
            Self::Device(h) => h.interrupt(),
        }
    }

    pub async fn halt(&mut self) -> Result<()> {
        match self {
            Self::Processor(p) => p.halt().await,
            Self::Device(h) => h.stop().await,
        }
    }
}
