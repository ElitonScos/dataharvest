use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Selector {
    pub field: String,
    pub css: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, FromRow)]
pub struct Job {
    pub id: Uuid,
    pub url: String,
    pub selectors: serde_json::Value,
    pub item: Option<String>,
    pub render: bool,
    pub status: String,
    pub error_msg: Option<String>,
    pub interval_seconds: Option<i32>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub run_count: i32,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, Deserialize, FromRow)]
pub struct ScrapedResult {
    pub id: Uuid,
    pub job_id: Uuid,
    pub data: serde_json::Value,
    pub changed: bool,
    pub changes: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateJobRequest {
    pub url: String,
    pub selectors: Vec<Selector>,
    #[serde(default)]
    pub item: Option<String>,
    #[serde(default)]
    pub interval_seconds: Option<i32>,
    #[serde(default)]
    pub render: bool,
}

#[derive(Debug, Serialize)]
pub struct JobResponse {
    pub id: Uuid,
    pub url: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<i32>,
    pub render: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<DateTime<Utc>>,
    pub run_count: i32,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub error_msg: Option<String>,
}

impl From<Job> for JobResponse {
    fn from(j: Job) -> Self {
        Self {
            id: j.id,
            url: j.url,
            status: j.status,
            item: j.item,
            interval_seconds: j.interval_seconds,
            render: j.render,
            next_run_at: j.next_run_at,
            run_count: j.run_count,
            created_at: j.created_at,
            finished_at: j.finished_at,
            error_msg: j.error_msg,
        }
    }
}

impl std::str::FromStr for Selector {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let (field, rest) = raw
            .split_once('=')
            .ok_or_else(|| format!("expected FIELD=CSS or FIELD=CSS@ATTR, got '{}'", raw))?;
        let field = field.trim();
        if field.is_empty() {
            return Err(format!("missing field name in '{}'", raw));
        }
        let (css, attribute) = match rest.rsplit_once('@') {
            Some((css, attr)) if !attr.is_empty() && !attr.contains(char::is_whitespace) => {
                (css, Some(attr.trim().to_string()))
            }
            _ => (rest, None),
        };
        let css = css.trim();
        if css.is_empty() {
            return Err(format!("missing css selector in '{}'", raw));
        }
        Ok(Selector {
            field: field.to_string(),
            css: css.to_string(),
            attribute,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Selector;

    #[test]
    fn parses_selector_arguments() {
        let s: Selector = "title=h1.name".parse().unwrap();
        assert_eq!(
            (s.field.as_str(), s.css.as_str(), s.attribute),
            ("title", "h1.name", None)
        );

        let s: Selector = "link=a.next@href".parse().unwrap();
        assert_eq!(s.css, "a.next");
        assert_eq!(s.attribute.as_deref(), Some("href"));

        let s: Selector = "price=div[data-x='a b'] span".parse().unwrap();
        assert_eq!(s.css, "div[data-x='a b'] span");

        assert!("nofield".parse::<Selector>().is_err());
        assert!("=h1".parse::<Selector>().is_err());
    }
}
