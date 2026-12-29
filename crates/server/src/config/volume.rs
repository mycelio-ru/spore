use crate::errors::{Error, Result};
use runtime::metrics::{Binding, Entity, MetricCatalog};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
pub(super) struct Declaration {
    #[serde(default)]
    metrics: Vec<Binding>,
    id: String,
    #[serde(default)]
    path: PathBuf,
    #[serde(default)]
    backend: Option<String>,
    #[serde(default)]
    read_only: bool,
}

pub struct FsVolume {
    pub path: PathBuf,
    pub read_only: bool,
}

pub(super) fn resolve(
    declarations: Vec<Declaration>,
    config_dir: &Path,
    metrics: &mut MetricCatalog,
) -> Result<BTreeMap<String, FsVolume>> {
    let mut volumes = BTreeMap::new();
    for volume in declarations {
        metrics.bind(Entity::Volume, &volume.id, volume.metrics)?;
        if !(volume.backend.as_deref().unwrap_or("fs") == "fs") {
            return Err(Error::VolumeBackend(format!(
                "volume '{}': only the fs backend is supported",
                volume.id
            )));
        }
        if !(!volume.id.is_empty() && !volume.path.as_os_str().is_empty()) {
            return Err(Error::VolumePath);
        }
        if volumes.contains_key(&volume.id) {
            return Err(Error::VolumeDuplicate(format!(
                "duplicate volume '{}'",
                volume.id
            )));
        }
        volumes.insert(
            volume.id,
            FsVolume {
                path: config_dir.join(volume.path),
                read_only: volume.read_only,
            },
        );
    }
    Ok(volumes)
}
