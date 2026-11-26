//! Crash-safe intent journal (port of the legacy `_save_progress` state).
//!
//! Every input is recorded *before* it is sent. A journal that says "this
//! step was attempted" therefore survives a crash and forbids an automatic
//! replay: the engine asks the user to check 1C instead.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::policy::ExpectedDocument;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceStage {
    Typing,
    Typed,
    Selecting,
    Selected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceIntent {
    pub query: String,
    pub stage: ReferenceStage,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    #[serde(default)]
    pub expected_digest: String,
    #[serde(default)]
    pub form_id: Option<Vec<i32>>,
    #[serde(default)]
    pub fill_intents: BTreeMap<String, String>,
    #[serde(default)]
    pub add_intents: BTreeSet<usize>,
    #[serde(default)]
    pub reference_intents: BTreeMap<String, ReferenceIntent>,
    #[serde(default)]
    pub resolved_references: BTreeSet<String>,
    #[serde(default)]
    pub confirmed_qty: BTreeSet<String>,
    #[serde(default)]
    pub navigation_intents: BTreeSet<String>,
    #[serde(default)]
    pub creation_intent: bool,
    #[serde(default)]
    pub costs_open_pending: bool,
    #[serde(default)]
    pub costs_close_pending: bool,
}

impl Progress {
    pub fn new(expected_digest: String) -> Self {
        Self {
            expected_digest,
            ..Default::default()
        }
    }

    pub fn attempted(&self, step: &str) -> bool {
        self.fill_intents.contains_key(step)
    }

    pub fn reference_stage(&self, step: &str) -> Option<ReferenceStage> {
        self.reference_intents.get(step).map(|intent| intent.stage)
    }
}

/// Deterministic JSON: object keys sorted recursively, array order kept.
/// The digest must not depend on `serde_json` map insertion order.
pub fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let fields: Vec<String> = keys
                .into_iter()
                .map(|key| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap_or_default(),
                        canonical_json(&map[key])
                    )
                })
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        Value::Array(items) => {
            let values: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", values.join(","))
        }
        other => other.to_string(),
    }
}

pub fn digest(value: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(canonical_json(value).as_bytes());
    let bytes = hasher.finalize();
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

pub fn expected_digest(expected: &ExpectedDocument) -> String {
    digest(&expected.to_json())
}

/// Append-only durability point for the engine. A sink error stops the
/// engine before any input; the journal is part of the safety contract.
pub type ProgressSink = Box<dyn FnMut(&Progress) -> Result<(), String>>;

/// One journal file per task. Writes go through a temporary file and an
/// atomic rename, so a crash never leaves a half-written journal.
#[derive(Clone, Debug)]
pub struct FileJournal {
    path: PathBuf,
}

impl FileJournal {
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Option<Progress>, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => serde_json::from_str(&text)
                .map(Some)
                .map_err(|error| format!("Журнал повреждён: {error}")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("Журнал не прочитан: {error}")),
        }
    }

    pub fn save(&self, progress: &Progress) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("Каталог журнала не создан: {error}"))?;
        }
        let text = serde_json::to_string_pretty(progress)
            .map_err(|error| format!("Журнал не сериализован: {error}"))?;
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, text)
            .map_err(|error| format!("Журнал не записан: {error}"))?;
        std::fs::rename(&temporary, &self.path)
            .map_err(|error| format!("Журнал не переименован: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_json_ignores_key_order() {
        let left = json!({"b": 1, "a": {"d": [1, 2], "c": "x"}});
        let right = json!({"a": {"c": "x", "d": [1, 2]}, "b": 1});
        assert_eq!(canonical_json(&left), canonical_json(&right));
        assert_eq!(digest(&left), digest(&right));
        assert_ne!(digest(&left), digest(&json!({"a": {"c": "x", "d": [2, 1]}, "b": 1})));
    }

    #[test]
    fn progress_roundtrips_with_defaults() {
        let mut progress = Progress::new("abc".into());
        progress.fill_intents.insert("header.comment".into(), "Дом 1".into());
        progress.add_intents.insert(0);
        progress.reference_intents.insert(
            "row.0.name".into(),
            ReferenceIntent {
                query: "Леска".into(),
                stage: ReferenceStage::Typed,
            },
        );
        let text = serde_json::to_string(&progress).unwrap();
        let again: Progress = serde_json::from_str(&text).unwrap();
        assert_eq!(progress, again);
        assert_eq!(again.reference_stage("row.0.name"), Some(ReferenceStage::Typed));
        assert!(again.attempted("header.comment"));
        assert!(!again.attempted("header.date"));

        let legacy: Progress = serde_json::from_str(r#"{"expected_digest":"x"}"#).unwrap();
        assert_eq!(legacy, Progress::new("x".into()));
    }

    #[test]
    fn file_journal_replaces_atomically() {
        let folder = std::env::temp_dir().join(format!(
            "chrysaor-journal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let journal = FileJournal::new(folder.join("job.json"));
        assert_eq!(journal.load().unwrap(), None);
        let first = Progress::new("one".into());
        journal.save(&first).unwrap();
        assert_eq!(journal.load().unwrap(), Some(first));
        let mut second = Progress::new("two".into());
        second.creation_intent = true;
        journal.save(&second).unwrap();
        assert_eq!(journal.load().unwrap(), Some(second));
        assert!(!folder.join("job.json.tmp").exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
