//! Port of `/api/history` (app.py handle_get_history): scans both organization
//! report folders, newest first, capped at 20 items.

use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct HistoryItem {
    pub org_key: String,
    pub org_name: String,
    pub filename: String,
    pub filepath: String,
    pub size_bytes: u64,
    pub mtime: f64,
}

#[derive(Debug, Serialize)]
pub struct HistoryResponse {
    pub history: Vec<HistoryItem>,
}

pub fn build(orgs: &[(String, String, std::path::PathBuf)]) -> HistoryResponse {
    let mut items: Vec<HistoryItem> = Vec::new();
    // Python iterates gorod then dom and sorts stably by mtime desc.
    for (key, name, dir) in orgs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if !file_name.to_lowercase().ends_with(".xlsx") || file_name.starts_with("~$") {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let mtime = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs_f64())
                .unwrap_or_default();
            items.push(HistoryItem {
                org_key: key.clone(),
                org_name: name.clone(),
                filepath: entry.path().to_string_lossy().into_owned(),
                filename: file_name,
                size_bytes: metadata.len(),
                mtime,
            });
        }
    }
    items.sort_by(|a, b| {
        b.mtime
            .partial_cmp(&a.mtime)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    items.truncate(20);
    HistoryResponse { history: items }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_dirs_produce_empty_history() {
        let dir = std::env::temp_dir().join("chrysaor-core-history-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("gorod")).unwrap();
        std::fs::create_dir_all(dir.join("dom")).unwrap();
        let orgs = vec![
            ("gorod".to_string(), "ООО «Демо-Город»".to_string(), dir.join("gorod")),
            ("dom".to_string(), "ООО «Демо-Дом»".to_string(), dir.join("dom")),
        ];
        let response = build(&orgs);
        assert!(response.history.is_empty());
    }

    #[test]
    fn newest_first_and_filtered() {
        let dir = std::env::temp_dir().join("chrysaor-core-history-test-2");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("old.xlsx"), "x").unwrap();
        std::fs::write(dir.join("~$lock.xlsx"), "x").unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        std::fs::write(dir.join("new.xlsx"), "x").unwrap();
        // Make old.xlsx strictly older.
        let old_time = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let old = std::fs::File::options()
            .write(true)
            .open(dir.join("old.xlsx"))
            .unwrap();
        old.set_times(std::fs::FileTimes::new().set_modified(old_time)).unwrap();
        drop(old);

        let orgs = vec![("gorod".to_string(), "ООО «Демо-Город»".to_string(), dir)];
        let response = build(&orgs);
        let names: Vec<&str> = response.history.iter().map(|item| item.filename.as_str()).collect();
        assert_eq!(names, vec!["new.xlsx", "old.xlsx"]);
        assert_eq!(response.history[0].org_key, "gorod");
    }
}
