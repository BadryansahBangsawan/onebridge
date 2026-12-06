//! `~/.onebridge`: 0700 folder, 0600 files, one daemon per folder (PRD §8).

use std::{
    fs::{DirBuilder, File, OpenOptions},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

pub const DIR_MODE: u32 = 0o700;
pub const FILE_MODE: u32 = 0o600;

#[derive(Clone, Debug)]
pub struct Home {
    path: PathBuf,
}

impl Home {
    /// Creates the folder (and `backups/`, `media/`) as 0700 and tightens an existing one.
    pub fn ensure(path: &Path) -> Result<Self> {
        let home = Self {
            path: path.to_path_buf(),
        };
        create_private_dir(&home.path)?;
        create_private_dir(&home.backups())?;
        create_private_dir(&home.media())?;
        create_private_dir(&home.logs())?;
        Ok(home)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn db(&self) -> PathBuf {
        self.path.join("onebridge.db")
    }

    pub fn backups(&self) -> PathBuf {
        self.path.join("backups")
    }

    pub fn media(&self) -> PathBuf {
        self.path.join("media")
    }

    pub fn logs(&self) -> PathBuf {
        self.path.join("logs")
    }

    pub fn master_key_file(&self) -> PathBuf {
        self.path.join("master.key")
    }

    pub fn lock_file(&self) -> PathBuf {
        self.path.join(".lock")
    }

    /// Takes the single-daemon lock. The lock lives until the process exits.
    pub fn lock(&self) -> Result<DaemonLock> {
        let path = self.lock_file();
        let file =
            open_private(&path).with_context(|| format!("opening lock file {}", path.display()))?;
        DaemonLock::take(file, &path)
    }
}

fn create_private_dir(path: &Path) -> Result<()> {
    if path.is_dir() {
        #[cfg(unix)]
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(DIR_MODE))
            .with_context(|| format!("setting mode on {}", path.display()))?;
        return Ok(());
    }
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(DIR_MODE);
    builder
        .create(path)
        .with_context(|| format!("creating {}", path.display()))?;
    #[cfg(unix)]
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(DIR_MODE))?;
    Ok(())
}

pub fn open_private(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    options.mode(FILE_MODE);
    let file = options.open(path)?;
    #[cfg(unix)]
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(FILE_MODE))?;
    Ok(file)
}

#[derive(Debug)]
pub struct DaemonLock {
    stop: std::sync::mpsc::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DaemonLock {
    /// The lock guard cannot outlive the `RwLock` it borrows in the same struct, so a small
    /// owning thread holds both until shutdown. The OS releases it if the process dies.
    fn take(file: File, path: &Path) -> Result<Self> {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("onebridge-lock".to_string())
            .spawn(move || {
                let mut lock = fd_lock::RwLock::new(file);
                match lock.try_write() {
                    Ok(guard) => {
                        let _ = ready_tx.send(Ok(()));
                        // Hold the guard for the process lifetime.
                        let _ = stop_rx.recv();
                        drop(guard);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .context("spawning the lock thread")?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop: stop_tx,
                thread: Some(thread),
            }),
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
                bail!(
                    "another onebridge is already running for this folder (lock {}); \
                     stop it first",
                    path.display()
                )
            }
            Ok(Err(e)) => Err(e).with_context(|| format!("locking {}", path.display())),
            Err(_) => bail!("lock thread for {} exited early", path.display()),
        }
    }
}

impl Drop for DaemonLock {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn home_is_created_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("home");
        let home = Home::ensure(&path).unwrap();
        #[cfg(unix)]
        {
            assert_eq!(mode(home.path()), DIR_MODE);
            assert_eq!(mode(&home.backups()), DIR_MODE);
            assert_eq!(mode(&home.media()), DIR_MODE);
            assert_eq!(mode(&home.logs()), DIR_MODE);
        }
        assert!(home.db().ends_with("onebridge.db"));
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_loose_folder_is_tightened() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("home");
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Home::ensure(&path).unwrap();
        assert_eq!(mode(&path), DIR_MODE);
    }

    #[test]
    fn only_one_daemon_holds_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::ensure(dir.path()).unwrap();
        let first = home.lock().unwrap();
        #[cfg(unix)]
        assert_eq!(mode(&home.lock_file()), FILE_MODE);
        let err = home.lock().unwrap_err().to_string();
        assert!(err.contains("already running"), "{err}");
        drop(first);

        // Dropping the daemon lock releases the folder for the next process.
        let again = Home::ensure(dir.path()).unwrap().lock().unwrap();
        drop(again);
    }
}
