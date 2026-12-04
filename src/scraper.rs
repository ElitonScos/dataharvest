use crate::extract::{extract, ExtractSpec};
use crate::models::Selector;
use anyhow::Result;
use reqwest::Client;
use serde_json::Value;

pub async fn fetch_and_extract(
    client: &Client,
    url: &str,
    selectors: &[Selector],
) -> Result<Value> {
    let html = client
        .get(url)
        .header("User-Agent", "Mozilla/5.0 (compatible; DataHarvest/1.0)")
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;

    let spec = ExtractSpec {
        selectors: selectors.to_vec(),
        item: None,
    };
    extract(&html, &spec)
}
