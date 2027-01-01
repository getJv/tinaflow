use std::{
    cmp::Reverse,
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub timestamp_unix: u64,
    pub text: String,
    pub language: String,
    pub delivery: DeliveryStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    InsertedAtCursor,
    SavedForCopy,
}

#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    #[error("history file I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("history JSON conversion failed: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug)]
pub struct HistoryStore {
    path: PathBuf,
    history_limit: usize,
}

impl HistoryStore {
    pub fn new(path: impl Into<PathBuf>, history_limit: usize) -> Self {
        Self {
            path: path.into(),
            history_limit,
        }
    }

    pub fn load(&self) -> Result<Vec<HistoryEntry>, HistoryError> {
        let mut entries = read_entries(&self.path)?;
        self.sort_and_trim(&mut entries);
        Ok(entries)
    }

    pub fn append(&self, entry: HistoryEntry) -> Result<(), HistoryError> {
        let mut entries = read_entries(&self.path)?;
        entries.insert(0, entry);
        self.sort_and_trim(&mut entries);
        fs::write(&self.path, serde_json::to_vec_pretty(&entries)?)?;
        Ok(())
    }

    fn sort_and_trim(&self, entries: &mut Vec<HistoryEntry>) {
        entries.sort_by_key(|entry| Reverse(entry.timestamp_unix));
        entries.truncate(self.history_limit);
    }
}

fn read_entries(path: &Path) -> Result<Vec<HistoryEntry>, HistoryError> {
    match fs::read(path) {
        Ok(contents) => Ok(serde_json::from_slice(&contents)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, timestamp_unix: u64, delivery: DeliveryStatus) -> HistoryEntry {
        HistoryEntry {
            id: id.into(),
            timestamp_unix,
            text: "Hello".into(),
            language: "en".into(),
            delivery,
        }
    }

    #[test]
    fn persists_newest_first_and_keeps_only_the_limit() {
        use DeliveryStatus::*;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let store = HistoryStore::new(&path, 2);
        let first = entry("first", 10, InsertedAtCursor);
        let second = entry("second", 20, SavedForCopy);
        let third = entry("third", 20, InsertedAtCursor);
        for entry in [&second, &first, &third] {
            store.append(entry.clone()).unwrap();
        }
        assert_eq!(store.load().unwrap(), [third.clone(), second.clone()]);
        assert_eq!(read_entries(&path).unwrap(), [third.clone(), second]);
        assert_eq!(HistoryStore::new(&path, 1).load().unwrap(), [third]);
    }

    #[test]
    fn missing_history_and_zero_limit_return_no_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let store = HistoryStore::new(&path, 0);
        assert!(store.load().unwrap().is_empty());
        store
            .append(entry("first", 10, DeliveryStatus::SavedForCopy))
            .unwrap();
        assert!(read_entries(&path).unwrap().is_empty());
    }

    #[test]
    fn rejects_invalid_json_without_overwriting_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        fs::write(&path, "invalid JSON").unwrap();
        let store = HistoryStore::new(&path, 5);
        assert!(matches!(store.load(), Err(HistoryError::Json(_))));
        let result = store.append(entry("first", 10, DeliveryStatus::SavedForCopy));
        assert!(matches!(result, Err(HistoryError::Json(_))));
        assert_eq!(fs::read_to_string(&path).unwrap(), "invalid JSON");
    }
}
