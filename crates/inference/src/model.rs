use crate::Result;
use crate::onnx::OnnxSession;
use std::{collections::BTreeMap, fmt, path::Path};
use tensor::Tensor;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelProvider {
    Cpu,
    Cuda { device_id: i32 },
}

impl fmt::Display for ModelProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cpu => f.write_str("CPU"),
            Self::Cuda { device_id } => write!(f, "CUDA (device_id={device_id})"),
        }
    }
}

/// A reusable ONNX model backed by a local session.
pub struct Model {
    session: OnnxSession,
}

impl Model {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        Self::load_with_provider(path, ModelProvider::Cpu)
    }

    pub fn load_with_provider(path: impl AsRef<Path>, provider: ModelProvider) -> Result<Self> {
        let path = path.as_ref();
        let session =
            OnnxSession::open(path, provider).map_err(|source| crate::Error::LoadModel {
                path: path.to_owned(),
                provider,
                source: Box::new(source),
            })?;
        Ok(Self { session })
    }

    /// Run one input and return independently owned tensors by ONNX output name.
    pub fn run(&mut self, input: &Tensor) -> Result<BTreeMap<String, Tensor>> {
        self.session.run(input)
    }
}
