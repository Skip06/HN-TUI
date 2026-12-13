use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

type Counts = BTreeMap<i32, i32>;

pub struct History {
    path: Option<PathBuf>,
    counts: Counts,
}

impl History {
    pub fn load() -> Self {
        Self::from_path(state_dir().map(|dir| dir.join("hn_tui/history.json")))
    }

    fn from_path(path: Option<PathBuf>) -> Self {
        let counts = path
            .as_deref()
            .and_then(|p| read_counts(p).ok())
            .unwrap_or_default();
        Self { path, counts }
    }

    pub fn previous(&self, id: i32) -> Option<i32> {
        self.counts.get(&id).copied()
    }

    pub fn record(&mut self, id: i32, count: i32) -> io::Result<()> {
        let path = self
            .path
            .as_deref()
            .ok_or_else(|| io::Error::other("no user state directory"))?;
        fs::create_dir_all(path.parent().unwrap())?;

        // Lock a stable sibling because rename replaces the history file itself.
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.lock()?;
        // Merge other sessions' updates and refuse to replace unreadable JSON.
        let mut counts = read_counts(path)?;
        counts.insert(id, count);

        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut file = File::create_new(&temp)?;
        let save = || -> io::Result<()> {
            file.write_all(&serde_json::to_vec(&counts)?)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, path)
        };
        if let Err(err) = save() {
            let _ = fs::remove_file(temp);
            return Err(err);
        }
        self.counts = counts;
        Ok(())
    }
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

    #[test]
    fn stale_session_merges_updates_and_preserves_corrupt_history() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("hn-history-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let path = dir.join("history.json");
        let load = || History::from_path(Some(path.clone()));
        let mut first = load();
        let mut second = load();
        first.record(1, 10)?;
        second.record(2, 20)?;
        let saved = load();
        assert_eq!(saved.previous(1), Some(10));
        assert_eq!(saved.previous(2), Some(20));

        fs::write(&path, b"{")?;
        assert!(first.record(1, 30).is_err());
        assert_eq!(fs::read(&path)?, b"{");
        assert_eq!(first.previous(1), Some(10));
        fs::remove_dir_all(dir)
    }
}
