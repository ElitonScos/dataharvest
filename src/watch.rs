use crate::extract::{extract, ExtractSpec};
use crate::fetch::Fetcher;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;
use url::Url;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WatchReport {
    pub url: String,
    pub changed: bool,
    pub first_run: bool,
    pub checked_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_check: Option<DateTime<Utc>>,
    pub changes: Vec<Change>,
    pub data: Value,
}

#[derive(Debug, Serialize, Deserialize)]
struct Snapshot {
    url: String,
    spec: ExtractSpec,
    data: Value,
    checked_at: DateTime<Utc>,
}

fn field_change(field: &str, before: &Value, after: &Value) -> Change {
    if let (Value::Array(old), Value::Array(new)) = (before, after) {
        let added: Vec<Value> = new.iter().filter(|v| !old.contains(v)).cloned().collect();
        let removed: Vec<Value> = old.iter().filter(|v| !new.contains(v)).cloned().collect();
        if !added.is_empty() || !removed.is_empty() {
            return Change {
                field: field.into(),
                before: None,
                after: None,
                added,
                removed,
            };
        }
    }
    Change {
        field: field.into(),
        before: Some(before.clone()),
        after: Some(after.clone()),
        added: Vec::new(),
        removed: Vec::new(),
    }
}

pub fn diff(before: &Value, after: &Value) -> Vec<Change> {
    if before == after {
        return Vec::new();
    }
    match (before, after) {
        (Value::Object(old), Value::Object(new)) => {
            let mut keys: Vec<&String> = new.keys().collect();
            keys.extend(old.keys().filter(|k| !new.contains_key(*k)));
            keys.into_iter()
                .filter_map(|key| {
                    let a = old.get(key).unwrap_or(&Value::Null);
                    let b = new.get(key).unwrap_or(&Value::Null);
                    (a != b).then(|| field_change(key, a, b))
                })
                .collect()
        }
        (Value::Array(_), Value::Array(_)) => vec![field_change("items", before, after)],
        _ => vec![field_change("value", before, after)],
    }
}

pub fn parse_interval(raw: &str) -> Result<Duration> {
    let raw = raw.trim();
    let split = raw.find(|c: char| !c.is_ascii_digit()).unwrap_or(raw.len());
    let (number, unit) = raw.split_at(split);
    let number: u64 = number
        .parse()
        .with_context(|| format!("invalid interval '{}'", raw))?;
    let seconds = match unit {
        "" | "s" => number,
        "m" => number * 60,
        "h" => number * 3600,
        "d" => number * 86_400,
        other => bail!("unknown interval unit '{}', use s, m, h or d", other),
    };
    if seconds == 0 {
        bail!("interval must be greater than zero");
    }
    Ok(Duration::from_secs(seconds))
}

pub fn default_state_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DATAHARVEST_HOME") {
        return PathBuf::from(dir).join("watch");
    }
    dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("dataharvest")
        .join("watch")
}

#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path_for(&self, url: &str, spec: &ExtractSpec) -> Result<PathBuf> {
        let mut hasher = Sha256::new();
        hasher.update(url.as_bytes());
        hasher.update(serde_json::to_vec(spec)?);
        let key = hex::encode(hasher.finalize());
        Ok(self.dir.join(format!("{}.json", &key[..32])))
    }

    fn load(&self, path: &Path) -> Result<Option<Snapshot>> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self, path: &Path, snapshot: &Snapshot) -> Result<()> {
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(snapshot)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn record(&self, url: &str, spec: &ExtractSpec, data: Value) -> Result<WatchReport> {
        let path = self.path_for(url, spec)?;
        let previous = self.load(&path)?;
        let checked_at = Utc::now();
        let changes = previous
            .as_ref()
            .map(|p| diff(&p.data, &data))
            .unwrap_or_default();

        self.save(
            &path,
            &Snapshot {
                url: url.into(),
                spec: spec.clone(),
                data: data.clone(),
                checked_at,
            },
        )?;

        Ok(WatchReport {
            url: url.into(),
            changed: !changes.is_empty(),
            first_run: previous.is_none(),
            checked_at,
            previous_check: previous.map(|p| p.checked_at),
            changes,
            data,
        })
    }
}

pub async fn check(
    fetcher: &Fetcher,
    store: &Store,
    url: &str,
    spec: &ExtractSpec,
    render: bool,
) -> Result<WatchReport> {
    let base = Url::parse(url).with_context(|| format!("invalid url '{}'", url))?;
    let html = fetcher.get_with(url, render).await?;
    let data = extract(&html, spec, Some(&base))?;
    store.record(url, spec, data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Selector;
    use serde_json::json;

    #[test]
    fn reports_scalar_and_list_changes() {
        let before = json!({"price": "10", "items": ["a", "b"], "gone": "x"});
        let after = json!({"price": "12", "items": ["b", "c"], "title": "t"});
        let changes = diff(&before, &after);
        assert_eq!(changes.len(), 4);
        assert_eq!(changes[0].field, "price");
        assert_eq!(changes[0].after, Some(json!("12")));
        assert_eq!(changes[1].added, vec![json!("c")]);
        assert_eq!(changes[1].removed, vec![json!("a")]);
        assert_eq!(changes[2].field, "title");
        assert_eq!(changes[3].field, "gone");
    }

    #[test]
    fn item_lists_report_added_and_removed_records() {
        let before = json!([{"n": "A"}, {"n": "B"}]);
        let after = json!([{"n": "B"}, {"n": "C"}]);
        let changes = diff(&before, &after);
        assert_eq!(changes[0].field, "items");
        assert_eq!(changes[0].added, vec![json!({"n": "C"})]);
        assert_eq!(changes[0].removed, vec![json!({"n": "A"})]);
    }

    #[test]
    fn parses_intervals() {
        assert_eq!(parse_interval("45").unwrap(), Duration::from_secs(45));
        assert_eq!(parse_interval("10m").unwrap(), Duration::from_secs(600));
        assert_eq!(parse_interval("2h").unwrap(), Duration::from_secs(7200));
        assert!(parse_interval("0s").is_err());
        assert!(parse_interval("5w").is_err());
    }

    #[test]
    fn store_detects_changes_between_runs() {
        let dir = std::env::temp_dir().join(format!("dh-watch-{}", uuid::Uuid::new_v4()));
        let store = Store::new(&dir);
        let spec = ExtractSpec {
            selectors: vec![Selector {
                field: "price".into(),
                css: ".price".into(),
                attribute: None,
            }],
            item: None,
        };

        let first = store
            .record("https://s.test/", &spec, json!({"price": "10"}))
            .unwrap();
        assert!(first.first_run && !first.changed);

        let same = store
            .record("https://s.test/", &spec, json!({"price": "10"}))
            .unwrap();
        assert!(!same.first_run && !same.changed);

        let changed = store
            .record("https://s.test/", &spec, json!({"price": "9"}))
            .unwrap();
        assert!(changed.changed);
        assert_eq!(changed.changes[0].before, Some(json!("10")));

        std::fs::remove_dir_all(dir).ok();
    }
}
