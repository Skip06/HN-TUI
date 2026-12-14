use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

type Counts = BTreeMap<i32, i32>;

#[derive(Default)]
pub struct History {
    counts: Counts,
    writes: Option<mpsc::Sender<(i32, i32)>>,
    worker: Option<thread::JoinHandle<()>>,
    shutdown: Arc<OnceLock<Instant>>,
}

impl History {
    pub fn load(on_error: impl Fn() + Send + 'static) -> Self {
        let Some(dir) = state_dir() else {
            on_error();
            return Self::default();
        };
        Self::from_path(dir.join("hn_tui/history.json"), on_error)
    }

    fn from_path(path: PathBuf, on_error: impl Fn() + Send + 'static) -> Self {
        let counts = read_counts(&path).unwrap_or_else(|_| {
            on_error();
            Counts::new()
        });
        let (writes, pending) = mpsc::channel();
        let shutdown = Arc::new(OnceLock::new());
        let deadline = Arc::clone(&shutdown);
        let worker = thread::spawn(move || {
            for (id, count) in pending {
                if save_count(&path, id, count, &deadline).is_err() {
                    on_error();
                }
            }
        });
        Self {
            counts,
            writes: Some(writes),
            worker: Some(worker),
            shutdown,
        }
    }

    pub fn previous(&self, id: i32) -> Option<i32> {
        self.counts.get(&id).copied()
    }

    pub fn record(&mut self, id: i32, count: i32) {
        self.counts.insert(id, count);
        if let Some(writes) = &self.writes {
            let _ = writes.send((id, count));
        }
    }
}

impl Drop for History {
    fn drop(&mut self) {
        // Drain in order, sharing one lock-wait budget across all pending writes.
        let _ = self
            .shutdown
            .set(Instant::now() + Duration::from_millis(250));
        self.writes.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn save_count(path: &Path, id: i32, count: i32, shutdown: &OnceLock<Instant>) -> io::Result<()> {
    let directory = path.parent().unwrap();
    fs::create_dir_all(directory)?;

    // Lock a stable sibling because rename replaces the history file itself.
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))?;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::Error(err)) => return Err(err),
            Err(TryLockError::WouldBlock) => {
                if shutdown
                    .get()
                    .is_some_and(|deadline| Instant::now() >= *deadline)
                {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    // Merge other sessions' updates and refuse to replace unreadable JSON.
    let mut counts = read_counts(path)?;
    counts.insert(id, count);

    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(&serde_json::to_vec(&counts)?)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

fn read_counts(path: &Path) -> io::Result<Counts> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Counts::new()),
        Err(err) => Err(err),
    }
}

fn state_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    }
    #[cfg(target_os = "macos")]
    {
        Some(std::env::home_dir()?.join("Library/Application Support"))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| Some(std::env::home_dir()?.join(".local/state")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(tempfile::TempDir);

    impl TempDir {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }

        fn path(&self) -> PathBuf {
            self.0.path().join("history.json")
        }

        fn load(&self) -> History {
            History::from_path(self.path(), || panic!("unexpected history error"))
        }
    }

    #[test]
    fn stale_pid_temp_file_does_not_block_history_writes() {
        let dir = TempDir::new();
        let stale = dir
            .path()
            .with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&stale, b"old temporary data").unwrap();

        save_count(&dir.path(), 1, 42, &OnceLock::new()).unwrap();

        assert_eq!(read_counts(&dir.path()).unwrap(), Counts::from([(1, 42)]));
        assert_eq!(fs::read(stale).unwrap(), b"old temporary data");
    }

    #[test]
    fn record_updates_immediately_while_locked_and_drains_in_order() {
        let dir = TempDir::new();
        let lock = File::create(dir.path().with_extension("lock")).unwrap();
        lock.lock().unwrap();
        let mut history = dir.load();
        let (tx, rx) = mpsc::channel();
        let caller = thread::spawn(move || {
            history.record(1, 30);
            history.record(2, 20);
            history.record(1, 10);
            tx.send(history).unwrap();
        });
        let history = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(history.previous(1), Some(10));
        assert!(!dir.path().exists());
        drop(lock);
        caller.join().unwrap();
        drop(history);
        assert_eq!(
            read_counts(&dir.path()).unwrap(),
            Counts::from([(1, 10), (2, 20)])
        );
    }

    #[test]
    fn shutdown_reports_stuck_lock_and_returns() {
        let dir = TempDir::new();
        let lock = File::create(dir.path().with_extension("lock")).unwrap();
        lock.lock().unwrap();
        let (errors, received) = mpsc::channel();
        let mut history = History::from_path(dir.path(), move || errors.send(()).unwrap());
        let (done, finished) = mpsc::channel();
        let caller = thread::spawn(move || {
            history.record(1, 10);
            drop(history);
            done.send(()).unwrap();
        });
        finished.recv_timeout(Duration::from_secs(2)).unwrap();
        caller.join().unwrap();
        assert_eq!(received.try_iter().count(), 1);
        assert!(!dir.path().exists());
    }

    #[test]
    fn stale_session_merges_other_sessions_updates() {
        let dir = TempDir::new();
        let mut first = dir.load();
        let mut second = dir.load();
        first.record(1, 10);
        drop(first);
        second.record(2, 20);
        drop(second);
        assert_eq!(
            read_counts(&dir.path()).unwrap(),
            Counts::from([(1, 10), (2, 20)])
        );
    }

    #[test]
    fn unreadable_history_reports_load_and_write_failures() {
        let dir = TempDir::new();
        fs::create_dir(dir.path()).unwrap();
        let (errors, received) = mpsc::channel();
        let mut history = History::from_path(dir.path(), move || errors.send(()).unwrap());
        assert_eq!(received.try_recv(), Ok(()));
        history.record(1, 10);
        drop(history);
        assert_eq!(received.try_iter().count(), 1);
    }

    #[test]
    fn corrupt_history_reports_error_without_overwriting_or_reverting_memory() {
        let dir = TempDir::new();
        let (errors, received) = mpsc::channel();
        let mut history = History::from_path(dir.path(), move || errors.send(()).unwrap());
        fs::write(dir.path(), b"{").unwrap();
        history.record(1, 30);
        received.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(history.previous(1), Some(30));
        assert_eq!(fs::read(dir.path()).unwrap(), b"{");
        fs::remove_file(dir.path()).unwrap();
        history.record(1, 40);
        drop(history);
        assert_eq!(read_counts(&dir.path()).unwrap().get(&1), Some(&40));
    }
}
