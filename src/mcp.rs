use crate::clean::clean_html;
use crate::crawl::{crawl, CrawlOptions};
use crate::extract::{extract, ExtractSpec};
use crate::fetch::Fetcher;
use crate::models::Selector;
use crate::output::is_empty;
use crate::watch::{check, Store};
use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;
use url::Url;

const SUPPORTED_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_CRAWL_PAGES: usize = 200;

#[derive(Clone)]
pub struct McpServer {
    fetcher: Fetcher,
    store: Store,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SelectorInput {
    Short(String),
    Full(Selector),
}

#[derive(Deserialize)]
struct SpecInput {
    url: String,
    selectors: Vec<SelectorInput>,
    #[serde(default)]
    item: Option<String>,
    #[serde(default)]
    render: bool,
}

#[derive(Deserialize)]
struct CrawlInput {
    #[serde(flatten)]
    spec: SpecInput,
    #[serde(default)]
    follow: Option<String>,
    #[serde(default)]
    include: Option<String>,
    #[serde(default)]
    max_pages: Option<usize>,
    #[serde(default)]
    max_depth: Option<usize>,
    #[serde(default)]
    skip_empty: bool,
}

#[derive(Deserialize)]
struct HtmlInput {
    url: String,
    #[serde(default)]
    max_chars: Option<usize>,
    #[serde(default)]
    render: bool,
}

impl SpecInput {
    fn spec(&self) -> Result<ExtractSpec> {
        if self.selectors.is_empty() {
            bail!("selectors must not be empty");
        }
        let selectors = self
            .selectors
            .iter()
            .map(|s| match s {
                SelectorInput::Short(raw) => raw.parse::<Selector>().map_err(|e| anyhow!(e)),
                SelectorInput::Full(selector) => Ok(selector.clone()),
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(ExtractSpec {
            selectors,
            item: self.item.clone(),
        })
    }
}

fn selectors_schema() -> Value {
    json!({
        "type": "array",
        "minItems": 1,
        "description": "Fields to extract. Each item is either \"field=css\", \"field=css@attribute\" or an object {field, css, attribute}.",
        "items": {
            "anyOf": [
                {"type": "string"},
                {
                    "type": "object",
                    "properties": {
                        "field": {"type": "string"},
                        "css": {"type": "string"},
                        "attribute": {"type": "string", "description": "Read this attribute instead of the text, e.g. href or src"}
                    },
                    "required": ["field", "css"]
                }
            ]
        }
    })
}

fn render_schema() -> Value {
    json!({"type": "boolean", "default": false, "description": "Load the page in headless Chrome first. Use when content is built by JavaScript and plain fetch returns empty results."})
}

fn spec_properties() -> serde_json::Map<String, Value> {
    let mut properties = serde_json::Map::new();
    properties.insert(
        "url".into(),
        json!({"type": "string", "description": "Page URL (http or https)"}),
    );
    properties.insert("selectors".into(), selectors_schema());
    properties.insert(
        "item".into(),
        json!({"type": "string", "description": "Optional container selector. When set, selectors run inside each match and the result is one record per container (product cards, table rows, list items)."}),
    );
    properties.insert("render".into(), render_schema());
    properties
}

pub fn tool_definitions() -> Value {
    let spec = spec_properties();
    let mut crawl_props = spec.clone();
    crawl_props.insert("follow".into(), json!({"type": "string", "description": "CSS selector for links to follow. Default a[href]. Use something like a.next to walk pagination only."}));
    crawl_props.insert(
        "include".into(),
        json!({"type": "string", "description": "Regex that followed URLs must match"}),
    );
    crawl_props.insert(
        "max_pages".into(),
        json!({"type": "integer", "minimum": 1, "maximum": MAX_CRAWL_PAGES, "default": 20}),
    );
    crawl_props.insert(
        "max_depth".into(),
        json!({"type": "integer", "minimum": 0, "default": 2}),
    );
    crawl_props.insert("skip_empty".into(), json!({"type": "boolean", "description": "Leave out pages where nothing was extracted", "default": true}));

    json!([
        {
            "name": "html",
            "description": "Fetch a page and return a compact HTML (scripts, styles and noisy attributes removed). Call this first to look at the structure and choose CSS selectors.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": {"type": "string"},
                    "max_chars": {"type": "integer", "default": 40000},
                    "render": render_schema()
                },
                "required": ["url"]
            }
        },
        {
            "name": "scrape",
            "description": "Extract fields from one page with CSS selectors and return JSON. Relative links in href/src are made absolute.",
            "inputSchema": {"type": "object", "properties": spec, "required": ["url", "selectors"]}
        },
        {
            "name": "crawl",
            "description": "Start at a URL, follow links on the same site and extract the same fields on every visited page. Respects robots.txt and rate limits.",
            "inputSchema": {"type": "object", "properties": crawl_props, "required": ["url", "selectors"]}
        },
        {
            "name": "watch",
            "description": "Extract fields and compare with the previous call for the same url and selectors. Returns whether anything changed, which fields changed and items added or removed. The first call only stores a baseline.",
            "inputSchema": {"type": "object", "properties": spec_properties(), "required": ["url", "selectors"]}
        }
    ])
}

impl McpServer {
    pub fn new(fetcher: Fetcher, store: Store) -> Self {
        Self { fetcher, store }
    }

    async fn call_tool(&self, name: &str, arguments: Value) -> Result<Value> {
        match name {
            "html" => {
                let input: HtmlInput = serde_json::from_value(arguments)?;
                let html = self.fetcher.get_with(&input.url, input.render).await?;
                let cleaned = clean_html(&html, input.max_chars.unwrap_or(40_000));
                Ok(json!({
                    "url": input.url,
                    "title": cleaned.title,
                    "truncated": cleaned.truncated,
                    "html": cleaned.html,
                }))
            }
            "scrape" => {
                let input: SpecInput = serde_json::from_value(arguments)?;
                let spec = input.spec()?;
                let base = Url::parse(&input.url).context("invalid url")?;
                let html = self.fetcher.get_with(&input.url, input.render).await?;
                extract(&html, &spec, Some(&base))
            }
            "crawl" => {
                let input: CrawlInput = serde_json::from_value(arguments)?;
                let spec = input.spec.spec()?;
                let options = CrawlOptions {
                    follow: input.follow.unwrap_or_else(|| "a[href]".into()),
                    include: input.include.as_deref().map(Regex::new).transpose()?,
                    max_pages: input.max_pages.unwrap_or(20).clamp(1, MAX_CRAWL_PAGES),
                    max_depth: input.max_depth.unwrap_or(2),
                    render: input.spec.render,
                    ..CrawlOptions::default()
                };
                let mut pages = Vec::new();
                let skip_empty = input.skip_empty;
                let visited = crawl(&self.fetcher, &input.spec.url, &spec, &options, |page| {
                    let empty = page.data.as_ref().map(is_empty).unwrap_or(true);
                    if !(skip_empty && empty && page.error.is_none()) {
                        pages.push(page);
                    }
                })
                .await?;
                Ok(json!({"visited": visited, "pages": pages}))
            }
            "watch" => {
                let input: SpecInput = serde_json::from_value(arguments)?;
                let spec = input.spec()?;
                let report =
                    check(&self.fetcher, &self.store, &input.url, &spec, input.render).await?;
                Ok(serde_json::to_value(report)?)
            }
            other => bail!("unknown tool '{}'", other),
        }
    }

    pub async fn handle(&self, message: Value) -> Option<Value> {
        let id = message.get("id").cloned()?;
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let params = message.get("params").cloned().unwrap_or(Value::Null);

        let result = match method {
            "initialize" => {
                let requested = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(SUPPORTED_VERSIONS[0]);
                let version = SUPPORTED_VERSIONS
                    .iter()
                    .find(|v| **v == requested)
                    .copied()
                    .unwrap_or(SUPPORTED_VERSIONS[0]);
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "dataharvest", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "Use html to inspect a page, then scrape with CSS selectors. Use crawl for many pages and watch to detect changes over time."
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tool_definitions()})),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
                let (text, is_error) = match self.call_tool(name, arguments).await {
                    Ok(value) => (
                        serde_json::to_string_pretty(&value).unwrap_or_default(),
                        false,
                    ),
                    Err(e) => (format!("{:#}", e), true),
                };
                Ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
            }
            _ => Err(json!({"code": -32601, "message": format!("method not found: {}", method)})),
        };

        Some(match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
        })
    }

    pub async fn serve_stdio(self) -> Result<()> {
        let stdout = Arc::new(Mutex::new(tokio::io::stdout()));
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        let mut in_flight = tokio::task::JoinSet::new();

        while let Some(line) = lines.next_line().await? {
            if line.trim().is_empty() {
                continue;
            }
            let server = self.clone();
            let stdout = stdout.clone();
            in_flight.spawn(async move {
                let response = match serde_json::from_str::<Value>(&line) {
                    Ok(message) => server.handle(message).await,
                    Err(e) => Some(json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": {"code": -32700, "message": format!("parse error: {}", e)}
                    })),
                };
                if let Some(response) = response {
                    let mut out = stdout.lock().await;
                    let mut bytes = serde_json::to_vec(&response).unwrap_or_default();
                    bytes.push(b'\n');
                    if out.write_all(&bytes).await.is_ok() {
                        let _ = out.flush().await;
                    }
                }
            });
            while in_flight.try_join_next().is_some() {}
        }
        while in_flight.join_next().await.is_some() {}
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::FetchOptions;

    fn server() -> McpServer {
        let dir = std::env::temp_dir().join(format!("dh-mcp-{}", uuid::Uuid::new_v4()));
        McpServer::new(
            Fetcher::new(FetchOptions::default()).unwrap(),
            Store::new(dir),
        )
    }

    #[tokio::test]
    async fn initialize_negotiates_version() {
        let response = server()
            .handle(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}}))
            .await
            .unwrap();
        assert_eq!(response["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(response["result"]["serverInfo"]["name"], "dataharvest");
    }

    #[tokio::test]
    async fn notifications_get_no_reply() {
        let response = server()
            .handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        assert!(response.is_none());
    }

    #[tokio::test]
    async fn lists_tools() {
        let response = server()
            .handle(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
            .await
            .unwrap();
        let names: Vec<&str> = response["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["html", "scrape", "crawl", "watch"]);
    }

    #[tokio::test]
    async fn tool_errors_are_reported_in_result() {
        let response = server()
            .handle(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "scrape", "arguments": {"url": "https://example.com", "selectors": []}}}))
            .await
            .unwrap();
        assert_eq!(response["result"]["isError"], true);
    }

    #[tokio::test]
    async fn unknown_method_is_an_error() {
        let response = server()
            .handle(json!({"jsonrpc": "2.0", "id": 4, "method": "resources/list"}))
            .await
            .unwrap();
        assert_eq!(response["error"]["code"], -32601);
    }
}
