// SPDX-License-Identifier: Apache-2.0
use std::io::Read as _;
use std::path::{Path, PathBuf};

use kiti_artifact::{Algorithm, Hasher};
use kiti_core::fs::{MODE_DIR_PRIVATE, MODE_SECRET, ensure_dir, write_atomic};

use crate::Day0Error;
use crate::error::io;

/// File in a service's directory with the digests it last started with.
const STARTED_FILE: &str = "started-with";

/// The files a service's containers read only when they start.
///
/// Their digests are recorded once the containers (re)started with them.
/// Until then the record differs, also after a run that was interrupted
/// between writing a file and the restart.
#[derive(Debug)]
pub struct StartedWith {
    record: PathBuf,
    files: Vec<PathBuf>,
}

impl StartedWith {
    /// For the service in directory `dir`. Call it before changing any of
    /// `files`: without a record (a first run, or a service started by an
    /// older kiti) they are recorded as they are now, so that a restart is
    /// needed for later changes only. Private keys need not be listed: a new
    /// key comes with a new certificate.
    pub fn open(dir: &Path, files: Vec<PathBuf>) -> Result<Self, Day0Error> {
        let s = Self {
            record: dir.join(STARTED_FILE),
            files,
        };
        if !s.record.exists() {
            ensure_dir(dir, MODE_DIR_PRIVATE).map_err(io(dir))?;
            s.save(&s.digests()?)?;
        }
        Ok(s)
    }

    /// The digests to [`save`](Self::save) once running containers restarted
    /// to read the files; `None` when they already did.
    pub fn restart_needed(&self) -> Result<Option<String>, Day0Error> {
        let recorded = std::fs::read_to_string(&self.record).map_err(io(&self.record))?;
        Ok(Some(self.digests()?).filter(|now| *now != recorded))
    }

    /// The containers started with the files of these digests.
    pub fn save(&self, digests: &str) -> Result<(), Day0Error> {
        write_atomic(&self.record, digests.as_bytes(), MODE_SECRET).map_err(io(&self.record))
    }

    fn digests(&self) -> Result<String, Day0Error> {
        self.files.iter().map(|f| Ok(digest(f)? + "\n")).collect()
    }
}

/// Whether the service in directory `dir` must still restart to read `file`.
/// False without a record: nothing is known of it.
pub fn restart_pending(dir: &Path, file: &Path) -> Result<bool, Day0Error> {
    let Ok(record) = std::fs::read_to_string(dir.join(STARTED_FILE)) else {
        return Ok(false);
    };
    let now = digest(file)?;
    Ok(record.lines().all(|l| l != now))
}

/// `sha256:<hex>` of a file, or `missing`.
fn digest(path: &Path) -> Result<String, Day0Error> {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok("missing".into()),
        Err(e) => return Err(io(path)(e)),
    };
    let mut hasher = Hasher::new(Algorithm::Sha256);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).map_err(io(path))?;
        if n == 0 {
            return Ok(hasher.finish().to_string());
        }
        hasher.update(&buf[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Service(tempfile::TempDir);

    impl Service {
        fn new() -> Self {
            let s = Self(tempfile::tempdir().unwrap());
            s.write("tls.crt", "old");
            s.write("config", "c");
            s
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.0.path().join(name), text).unwrap();
        }

        fn open(&self) -> StartedWith {
            let files = ["tls.crt", "config"].map(|f| self.0.path().join(f));
            StartedWith::open(self.0.path(), files.into()).unwrap()
        }

        fn needed(&self) -> Option<String> {
            self.open().restart_needed().unwrap()
        }

        fn pending(&self) -> bool {
            restart_pending(self.0.path(), &self.0.path().join("tls.crt")).unwrap()
        }
    }

    #[test]
    fn no_record_and_unchanged_files_need_no_restart() {
        let s = Service::new();
        assert!(!s.pending());
        assert_eq!(s.needed(), None);
        assert_eq!(s.needed(), None);
        assert!(!s.pending());
    }

    #[test]
    fn a_change_is_remembered_until_the_restart() {
        // Without a record, then with one: interrupted after the change.
        let s = Service::new();
        for text in ["new", "newer"] {
            s.open();
            s.write("tls.crt", text);
            for _ in 0..2 {
                assert!(s.needed().is_some());
                assert!(s.pending());
            }
            s.open().save(&s.needed().unwrap()).unwrap();
            assert_eq!(s.needed(), None);
            assert!(!s.pending());
        }
    }

    #[test]
    fn a_file_that_was_missing_counts_as_changed() {
        let s = Service::new();
        std::fs::remove_file(s.0.path().join("tls.crt")).unwrap();
        s.open();
        s.write("tls.crt", "new");
        assert!(s.needed().is_some());
    }
}
