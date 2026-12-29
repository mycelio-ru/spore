use crate::{Error, Result};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// All bindings for the same device name in a runtime share this reservation.
#[derive(Clone)]
pub struct Device {
    name: Arc<str>,
    busy: Arc<AtomicBool>,
}

impl Device {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            busy: Arc::default(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn acquire(&self) -> Result<Lease> {
        if self.busy.swap(true, Ordering::AcqRel) {
            return Err(Error::Busy(self.to_string()));
        }
        Ok(Lease(self.busy.clone()))
    }
}

impl std::fmt::Display for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

pub(super) struct Lease(Arc<AtomicBool>);

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
