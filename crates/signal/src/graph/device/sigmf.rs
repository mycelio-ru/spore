use crate::Result;
use crate::{graph::BLOCK_FRAMES, processor::Stream};
use serde::Deserialize;
use signal_processor_abi::*;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
use tokio::sync::{oneshot, watch};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    path: PathBuf,
    block_frames: Option<usize>,
    zero_code: Option<f64>,
    full_scale: Option<f64>,
}

#[derive(Deserialize)]
struct Metadata {
    global: Global,
    captures: Vec<Capture>,
    annotations: Vec<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct Global {
    #[serde(rename = "core:version")]
    version: String,
    #[serde(rename = "core:datatype")]
    format: String,
    #[serde(rename = "core:sample_rate")]
    rate: f64,
    #[serde(rename = "core:num_channels")]
    channels: Option<u64>,
    #[serde(rename = "core:dataset")]
    dataset: Option<String>,
    #[serde(rename = "core:metadata_only", default)]
    metadata_only: bool,
    #[serde(rename = "core:offset", default)]
    offset: u64,
    #[serde(rename = "core:trailing_bytes", default)]
    trailing: u64,
    #[serde(rename = "core:extensions", default)]
    extensions: Vec<Extension>,
}
#[derive(Deserialize)]
struct Extension {
    optional: bool,
}

#[derive(Deserialize)]
struct Capture {
    #[serde(rename = "core:sample_start")]
    start: u64,
    #[serde(rename = "core:frequency")]
    center: Option<f64>,
    #[serde(rename = "core:header_bytes", default)]
    header: u64,
    #[serde(rename = "core:global_index", default)]
    index: u64,
}

#[derive(Clone)]
pub(in crate::graph) struct Settings {
    data: PathBuf,
    pub block_frames: usize,
    pub mode: SporeMode,
    pub center_hz: Option<f64>,
}

pub(in crate::graph) struct Reader {
    pub settings: Settings,
    file: File,
    length: u64,
}

impl Settings {
    pub fn new(dir: &Path, options: &toml::Table) -> Result<Self> {
        let options: Options = options
            .clone()
            .try_into()
            .map_err(|source| crate::Error::SigmfOptions(Box::new(source)))?;
        let path = dir.join(options.path);
        if !(path.extension().is_some_and(|s| s == "sigmf-meta")) {
            return Err(crate::Error::MetaPath);
        }
        let meta = std::fs::read(&path).map_err(|source| {
            crate::Error::SigmfFile(format!("read {}", path.display()), Box::new(source.into()))
        })?;
        let Metadata {
            global,
            captures,
            annotations: _annotations,
        } = serde_json::from_slice(&meta).map_err(|source| {
            crate::Error::SigmfFile(format!("parse {}", path.display()), Box::new(source.into()))
        })?;
        if !(global.version.split('.').next() == Some("1")
            && global.extensions.iter().all(|e| e.optional))
        {
            return Err(crate::Error::Recording);
        };
        if !(global.channels.unwrap_or(1) == 1 && global.rate > 0. && global.rate.is_finite()) {
            return Err(crate::Error::Channels);
        }
        if !(global.dataset.is_none()
            && !global.metadata_only
            && global.offset == 0
            && global.trailing == 0)
        {
            return Err(crate::Error::Contiguous);
        };
        let [capture] = captures.as_slice() else {
            return Err(crate::Error::CaptureCount);
        };
        if !(capture.start == 0 && capture.header == 0 && capture.index == 0) {
            return Err(crate::Error::CaptureStart);
        }
        let format = match global.format.as_str() {
            "ci8" => SPORE_FMT_CS8,
            "cu8" => SPORE_FMT_CU8,
            other => {
                return Err(crate::Error::Datatype(format!(
                    "unsupported SigMF datatype '{other}'"
                )));
            }
        };
        let (scale, zero_code, full_scale) = match (options.zero_code, options.full_scale) {
            (None, None) => (SPORE_SCALE_ANY, 0., 0.),
            (Some(z), Some(f)) if z.is_finite() && f.is_finite() && f > 0. => {
                (SPORE_SCALE_EXACT, z, f)
            }
            _ => return Err(crate::Error::Calibration),
        };
        let block_frames = options.block_frames.unwrap_or(BLOCK_FRAMES);
        if !(1..=BLOCK_FRAMES).contains(&block_frames) {
            return Err(crate::Error::BlockFrames(format!(
                "SigMF block_frames must be in 1..={BLOCK_FRAMES}"
            )));
        }
        Ok(Self {
            data: path.with_extension("sigmf-data"),
            block_frames,
            mode: SporeMode {
                format,
                channels: 1,
                sample_rate_hz: global.rate,
                layout: SPORE_LAYOUT_INTERLEAVED,
                scale,
                zero_code,
                full_scale,
            },
            center_hz: capture.center,
        })
    }

    pub(super) fn open(self, modes: &[SporeMode]) -> Result<Reader> {
        if !modes.iter().any(|mode| mode.accepts(&self.mode)) {
            return Err(crate::Error::CaptureMode);
        }
        let path = &self.data;
        let context = || path.display().to_string();
        if !std::fs::metadata(path)
            .map_err(|source| crate::Error::SigmfFile(context(), Box::new(source.into())))?
            .is_file()
        {
            return Err(crate::Error::RegularFile(format!(
                "expected a regular file: {}",
                path.display()
            )));
        }
        let file = File::open(path)
            .map_err(|source| crate::Error::SigmfFile(context(), Box::new(source.into())))?;
        let meta = file
            .metadata()
            .map_err(|source| crate::Error::SigmfFile(context(), Box::new(source.into())))?;
        if !(meta.is_file() && meta.len() % 2 == 0) {
            return Err(crate::Error::SamplePairs(format!(
                "expected complete I/Q pairs in {}",
                path.display()
            )));
        }
        Ok(Reader {
            settings: self,
            file,
            length: meta.len() / 2,
        })
    }
}

impl Reader {
    pub(super) fn run(
        mut self,
        stream: &Stream,
        stop: watch::Receiver<bool>,
        ready: oneshot::Sender<()>,
    ) -> Result<()> {
        if ready.send(()).is_err() {
            return Ok(());
        }
        let length = self.length;
        let frames = super::capture(stream, stop, Some(length), |bytes, info| {
            info.frames = (length - info.position).min(self.settings.block_frames as u64);
            self.file
                .read_exact(&mut bytes[..info.frames as usize * 2])?;
            Ok(())
        })
        .map_err(|source| {
            crate::Error::SigmfFile(
                format!("replay {}", self.settings.data.display()),
                Box::new(source),
            )
        })?;
        if frames == length {
            stream.close();
        }
        Ok(())
    }
}
