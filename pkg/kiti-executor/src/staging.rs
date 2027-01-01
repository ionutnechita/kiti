// SPDX-License-Identifier: Apache-2.0
//! Where a run keeps its temporary files.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use kiti_core::fs::MODE_DIR_PRIVATE;
use tempfile::TempDir;

/// One private directory for the temporary files of a run, made on first
/// use and deleted with the last clone. [`Staging::close`] deletes it while
/// commands still run.
#[derive(Clone, Debug)]
pub struct Staging(Arc<Mutex<State>>);

#[derive(Debug)]
enum State {
    /// Not needed so far; where it goes.
    Unused(PathBuf),
    Open(TempDir),
    Closed,
}

impl Staging {
    /// Staging in a directory of its own below `parent`.
    pub fn new(parent: PathBuf) -> Self {
        Self(Arc::new(Mutex::new(State::Unused(parent))))
    }

    /// A new directory (mode 0700), deleted when dropped.
    pub fn dir(&self) -> std::io::Result<TempDir> {
        let private = |prefix, parent: &std::path::Path| {
            tempfile::Builder::new()
                .prefix(prefix)
                .permissions(PermissionsExt::from_mode(MODE_DIR_PRIVATE))
                .tempdir_in(parent)
        };
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let State::Unused(parent) = &*state {
            std::fs::create_dir_all(parent)?;
            *state = State::Open(private("kiti-run-", parent)?);
        }
        match &*state {
            State::Open(run) => private("", run.path()),
            _ => Err(std::io::Error::other("the run was interrupted")),
        }
    }

    /// Delete everything, for good: later [`Staging::dir`] calls fail, and
    /// so do commands still using a directory they got. For a process about
    /// to exit.
    pub fn close(&self) -> std::io::Result<()> {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let State::Open(run) = std::mem::replace(&mut *state, State::Closed) else {
            return Ok(());
        };
        let path = run.keep();
        // Unpacking an archive creates missing parents. Moved away, with a
        // file in its place, the directory cannot grow or come back while
        // it is deleted. A command may recreate it in between: try again.
        let mut doomed = Vec::new();
        let mut placed = false;
        while !placed && doomed.len() < 100 {
            let old = path.with_extension(format!("old{}", doomed.len()));
            std::fs::rename(&path, &old)?;
            doomed.push(old);
            match std::fs::File::create_new(&path) {
                Ok(_) => placed = true,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                // A full disk, for example.
                Err(_) => break,
            }
        }
        for old in &doomed {
            remove_written(old)?;
        }
        if placed {
            std::fs::remove_file(&path)?;
        }
        Ok(())
    }
}

/// Delete a directory that was moved away while something wrote to it. A
/// call that had already found its way in can still add an entry, which
/// makes the deletion fail: try again, no new call gets there.
fn remove_written(dir: &std::path::Path) -> std::io::Result<()> {
    let mut left = 100;
    loop {
        match std::fs::remove_dir_all(dir) {
            Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty && left > 0 => left -= 1,
            r => return r,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn made_on_first_use_and_deleted_with_the_last_clone() {
        let d = tempfile::tempdir().unwrap();
        let parent = d.path().join("cache");
        let s = Staging::new(parent.clone());
        assert!(!parent.exists());
        let sub = s.dir().unwrap();
        let mode = sub.path().metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        let clone = s.clone();
        drop((s, sub));
        assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 1);
        drop(clone);
        assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 0);
    }

    #[test]
    fn a_closed_directory_does_not_come_back() {
        for _ in 0..50 {
            let d = tempfile::tempdir().unwrap();
            let s = Staging::new(d.path().to_owned());
            let sub = s.dir().unwrap();
            // Like unpacking an archive: until the first error, or until
            // kiti exits, which it does right after closing.
            let root = sub.path().to_owned();
            let exited = Arc::new(AtomicBool::new(false));
            let exit = Arc::clone(&exited);
            let writer = std::thread::spawn(move || {
                for i in 0..100_000 {
                    let dir = root.join(format!("d{i}"));
                    if exit.load(Ordering::Relaxed)
                        || std::fs::create_dir_all(&dir)
                            .and_then(|()| std::fs::write(dir.join("f"), "x"))
                            .is_err()
                    {
                        break;
                    }
                }
            });
            while std::fs::read_dir(sub.path()).unwrap().count() < 5 {
                std::thread::yield_now();
            }
            s.close().unwrap();
            exited.store(true, Ordering::Relaxed);
            assert!(s.dir().is_err());
            writer.join().unwrap();
            // What was there is gone, wherever the writer was.
            for e in std::fs::read_dir(d.path()).unwrap() {
                let name = e.unwrap().file_name().into_string().unwrap();
                assert!(!name.contains(".old"), "{name}");
            }
            assert!(!sub.path().join("d0").exists());
        }
    }
}
