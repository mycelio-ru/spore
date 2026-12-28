pub mod metrics;
use anyhow::{Result, ensure};
use rustix::fs::{
    AtFlags, Dir, FileType, Mode, OFlags, mkdirat, open, openat, renameat, statat, unlinkat,
};
use rustix::io::Errno;
use std::{
    ffi::OsStr,
    fs,
    io::{self, Read, Seek, SeekFrom},
    os::unix::ffi::OsStrExt,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const CHILD_DIR: OFlags = DIRECTORY.union(OFlags::NOFOLLOW);

fn open_error(error: Errno) -> io::Error {
    match error {
        Errno::LOOP => io::Error::new(io::ErrorKind::PermissionDenied, error),
        Errno::NAMETOOLONG | Errno::NXIO => io::Error::new(io::ErrorKind::InvalidInput, error),
        _ => error.into(),
    }
}

// Outside the UTF-8 namespace exposed by File, including while a write is in flight.
const STAGING_PREFIX: &[u8] = b".spore-\xff";

pub struct Volume {
    metrics: metrics::Metrics,
    root: fs::File,
    read_only: bool,
}

impl Volume {
    pub fn open(path: &Path, read_only: bool) -> Result<Self> {
        Self::open_with_metrics(path, read_only, Default::default())
    }

    pub fn open_with_metrics(
        path: &Path,
        read_only: bool,
        metrics: metrics::Metrics,
    ) -> Result<Self> {
        if !read_only {
            fs::create_dir_all(path)?;
        }
        Ok(Self {
            metrics,
            read_only,
            root: open(path, DIRECTORY, Mode::empty())?.into(),
        })
    }

    pub fn validate(path: &str) -> Result<()> {
        ensure!(
            !path.contains('\0') && path.split('/').all(|p| !matches!(p, "" | "." | "..")),
            "expected a relative file path with regular components"
        );
        Ok(())
    }

    // Resolve every component relative to an open directory, refusing symlink traversal.
    fn directory(&self, path: &str, create: bool) -> io::Result<fs::File> {
        let mut dir = self.root.try_clone()?;
        for component in path.split('/').filter(|p| !p.is_empty()) {
            let child = openat(&dir, component, CHILD_DIR, Mode::empty());
            dir = match child {
                Err(Errno::NOENT) if create => {
                    match mkdirat(&dir, component, Mode::RWXU) {
                        Ok(()) | Err(Errno::EXIST) => (),
                        Err(e) => return Err(e.into()),
                    }
                    openat(&dir, component, CHILD_DIR, Mode::empty())
                }
                result => result,
            }
            .map_err(open_error)?
            .into();
        }
        Ok(dir)
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        self.read_range(path, 0, None)
    }

    pub fn read_range(&self, path: &str, offset: u64, size: Option<u64>) -> Result<Vec<u8>> {
        self.metrics.measure("read", || {
            let mut file = self.open_read(path)?;
            if size == Some(0) || (offset > 0 && offset >= file.metadata()?.len()) {
                return Ok(Vec::new());
            }
            if offset > 0 {
                file.seek(SeekFrom::Start(offset))?;
            }
            let mut bytes = Vec::new();
            file.take(size.unwrap_or(u64::MAX))
                .read_to_end(&mut bytes)?;
            if let Some(io) = &self.metrics.io {
                io.read_bytes.inc_by(bytes.len() as u64);
            }
            Ok(bytes)
        })
    }

    /// Stream a whole file to a consumer without buffering it in memory.
    pub fn read_into(&self, path: &str, out: &mut impl std::io::Write) -> Result<u64> {
        self.metrics.measure("read", || {
            let bytes = std::io::copy(&mut self.open_read(path)?, out)?;
            if let Some(io) = &self.metrics.io {
                io.read_bytes.inc_by(bytes);
            }
            Ok(bytes)
        })
    }

    /// Open a regular file relative to this volume for sequential streaming.
    pub fn open_read(&self, path: &str) -> Result<fs::File> {
        Self::validate(path)?;
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let dir = self.directory(parent, false)?;
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let file = fs::File::from(openat(&dir, name, flags, Mode::empty()).map_err(open_error)?);
        let kind = file.metadata()?.file_type();
        if !kind.is_file() {
            let code = if kind.is_dir() {
                io::ErrorKind::IsADirectory
            } else {
                io::ErrorKind::InvalidInput
            };
            return Err(io::Error::new(code, "expected a regular file").into());
        }
        Ok(file)
    }

    pub fn ensure_writable(&self) -> Result<()> {
        if self.read_only {
            return self
                .metrics
                .measure("write", || anyhow::bail!("volume is read-only"));
        }
        Ok(())
    }

    pub fn write(&self, path: &str, bytes: &[u8]) -> Result<()> {
        self.write_from(path, bytes)
    }

    /// Publish the complete stream atomically under the same rules as a byte write.
    pub fn write_from(&self, path: &str, input: impl Read) -> Result<()> {
        self.ensure_writable()?;
        self.metrics.measure("write", || {
            let bytes = self.publish(path, input)?;
            if let Some(io) = &self.metrics.io {
                io.written_bytes.inc_by(bytes);
            }
            Ok(())
        })
    }

    fn publish(&self, path: &str, mut input: impl Read) -> Result<u64> {
        Self::validate(path)?;
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let dir = self.directory(parent, true)?;
        match statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => ensure!(
                FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile,
                "expected a regular file"
            ),
            Err(Errno::NOENT) => (),
            Err(e) => return Err(e.into()),
        }

        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let suffix = format!("{}-{seq}", std::process::id());
            let tmp = [STAGING_PREFIX, suffix.as_bytes()].concat();
            let tmp = OsStr::from_bytes(&tmp);
            let flags = OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC;
            let fd = match openat(&dir, tmp, flags, Mode::RUSR | Mode::WUSR) {
                Err(Errno::EXIST) => continue,
                result => result?,
            };
            let mut file = fs::File::from(fd);
            let result = std::io::copy(&mut input, &mut file).and_then(|bytes| {
                renameat(&dir, tmp, &dir, name)?;
                Ok(bytes)
            });
            if result.is_err() {
                unlinkat(&dir, tmp, AtFlags::empty())?;
            }
            return Ok(result?);
        }
    }

    pub fn remove_file(&self, path: &str) -> Result<()> {
        self.ensure_writable()?;
        Self::validate(path)?;
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let dir = self.directory(parent, false)?;
        let stat = statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(open_error)?;
        ensure!(
            FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile,
            "expected a regular file"
        );
        unlinkat(&dir, name, AtFlags::empty()).map_err(open_error)?;
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<String>> {
        self.metrics.measure("find", || self.list_files())
    }

    fn list_files(&self) -> Result<Vec<String>> {
        let mut files = Vec::new();
        let mut dirs = vec![String::new()];
        while let Some(prefix) = dirs.pop() {
            let dir = self.directory(&prefix, false)?;
            for entry in Dir::read_from(&dir)? {
                let entry = entry?;
                if entry.file_name().to_bytes().starts_with(STAGING_PREFIX) {
                    continue;
                }
                let name = entry.file_name().to_str()?;
                if matches!(name, "." | "..") {
                    continue;
                }
                let path = if prefix.is_empty() {
                    name.to_owned()
                } else {
                    format!("{prefix}/{name}")
                };
                let kind = match entry.file_type() {
                    FileType::Unknown => FileType::from_raw_mode(
                        statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW)?.st_mode,
                    ),
                    kind => kind,
                };
                match kind {
                    FileType::Directory => dirs.push(path),
                    FileType::RegularFile => files.push(path),
                    _ => {}
                }
            }
        }
        Ok(files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::symlink, time::SystemTime};

    #[test]
    fn list_tracks_disk_changes_and_reads_stay_under_the_open_root() -> Result<()> {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_nanos();
        let base =
            std::env::temp_dir().join(format!("spore-volume-{}-{nonce}", std::process::id()));
        fs::create_dir(&base)?;
        let root = base.join("root");
        assert!(Volume::open(&root, true).is_err());
        assert!(!root.exists());
        let volume = Volume::open(&root, false)?;
        assert!(volume.list()?.is_empty());

        fs::write(base.join("outside"), b"outside")?;
        fs::create_dir(root.join("sub"))?;
        fs::write(root.join("sub/file"), [0, 255, 7])?;
        symlink(&base, root.join("linked-dir"))?;
        assert_eq!(volume.list()?, ["sub/file"]);
        assert_eq!(volume.read("sub/file")?, [0, 255, 7]);
        volume.write("sub/file", &[0, 1, 2, 3, 4, 5, 6, 7])?;
        assert_eq!(volume.read_range("sub/file", 3, Some(2))?, [3, 4]);
        assert_eq!(volume.read_range("sub/file", 6, Some(4))?, [6, 7]);
        assert_eq!(volume.read_range("sub/file", 6, None)?, [6, 7]);
        for (offset, size) in [(3, Some(0)), (8, None), (u64::MAX, Some(2))] {
            assert!(volume.read_range("sub/file", offset, size)?.is_empty());
        }
        assert!(volume.read_range("missing", 0, Some(0)).is_err());
        fs::remove_file(root.join("sub/file"))?;
        symlink(base.join("outside"), root.join("sub/file"))?;
        assert!(volume.list()?.is_empty());
        for path in [
            "sub/file",
            "linked-dir/outside",
            "../outside",
            "/outside",
            "sub",
        ] {
            assert!(volume.read_range(path, 0, Some(0)).is_err(), "{path}");
            assert!(volume.read(path).is_err(), "{path}");
            assert!(volume.write(path, b"blocked").is_err(), "{path}");
            assert!(volume.remove_file(path).is_err(), "{path}");
        }
        assert_eq!(fs::read(base.join("outside"))?, b"outside");
        let readonly = Volume::open(&root, true)?;
        assert!(readonly.write("missing/file", b"blocked").is_err());
        assert!(!root.join("missing").exists());

        volume.write("new/file", b"original")?;
        let mut original = fs::File::open(root.join("new/file"))?;
        std::thread::scope(|scope| {
            let a = scope.spawn(|| volume.write("new/file", &[1; 8192]));
            let b = scope.spawn(|| volume.write("new/file", &[2; 8192]));
            a.join().unwrap()?;
            b.join().unwrap()
        })?;
        let bytes = volume.read("new/file")?;
        assert!(bytes == [1; 8192] || bytes == [2; 8192]);
        let mut old = String::new();
        original.read_to_string(&mut old)?;
        assert_eq!(old, "original");
        assert_eq!(volume.list()?, ["new/file"]);
        assert!(readonly.remove_file("new/file").is_err());
        volume.remove_file("new/file")?;
        assert!(volume.list()?.is_empty());
        fs::remove_dir_all(base)?;
        Ok(())
    }
}
