use crate::extract::{extract, ExtractSpec};
use crate::fetch::Fetcher;
use anyhow::{anyhow, Context, Result};
use regex::Regex;
use scraper::{Html, Selector as CssSelector};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use tokio::task::JoinSet;
use url::Url;

#[derive(Debug, Clone)]
pub struct CrawlOptions {
    pub follow: String,
    pub include: Option<Regex>,
    pub max_pages: usize,
    pub max_depth: usize,
    pub same_host: bool,
    pub concurrency: usize,
    pub render: bool,
}

impl Default for CrawlOptions {
    fn default() -> Self {
        Self {
            follow: "a[href]".into(),
            include: None,
            max_pages: 50,
            max_depth: 3,
            same_host: true,
            concurrency: 4,
            render: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PageResult {
    pub url: String,
    pub depth: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn normalize(mut url: Url) -> Url {
    url.set_fragment(None);
    url
}

fn page_links(html: &str, follow: &CssSelector, base: &Url) -> Vec<Url> {
    let document = Html::parse_document(html);
    document
        .select(follow)
        .filter_map(|el| el.value().attr("href"))
        .filter_map(|href| base.join(href.trim()).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .map(normalize)
        .collect()
}

fn parse_css(css: &str) -> Result<CssSelector> {
    CssSelector::parse(css).map_err(|e| anyhow!("invalid follow selector '{}': {:?}", css, e))
}

async fn visit(
    fetcher: Fetcher,
    spec: Arc<ExtractSpec>,
    follow: Arc<String>,
    url: Url,
    render: bool,
) -> Result<(Value, Vec<Url>)> {
    let html = fetcher.get_with(url.as_str(), render).await?;
    let data = extract(&html, &spec, Some(&url))?;
    let links = page_links(&html, &parse_css(&follow)?, &url);
    Ok((data, links))
}

pub async fn crawl<F>(
    fetcher: &Fetcher,
    start: &str,
    spec: &ExtractSpec,
    options: &CrawlOptions,
    mut on_page: F,
) -> Result<usize>
where
    F: FnMut(PageResult),
{
    let start = normalize(Url::parse(start).with_context(|| format!("invalid url '{}'", start))?);
    parse_css(&options.follow)?;

    let spec = Arc::new(spec.clone());
    let follow = Arc::new(options.follow.clone());
    let mut queue: VecDeque<(Url, usize)> = VecDeque::from([(start.clone(), 0)]);
    let mut seen: HashSet<String> = HashSet::from([start.to_string()]);
    let mut tasks = JoinSet::new();
    let mut started = 0usize;
    let mut visited = 0usize;

    loop {
        while tasks.len() < options.concurrency.max(1) && started < options.max_pages {
            let Some((url, depth)) = queue.pop_front() else {
                break;
            };
            started += 1;
            let task = visit(
                fetcher.clone(),
                spec.clone(),
                follow.clone(),
                url.clone(),
                options.render,
            );
            tasks.spawn(async move { (url, depth, task.await) });
        }

        let Some(joined) = tasks.join_next().await else {
            break;
        };
        let (url, depth, outcome) = joined?;
        visited += 1;

        match outcome {
            Ok((data, links)) => {
                if depth < options.max_depth {
                    for link in links {
                        if options.same_host && link.host_str() != start.host_str() {
                            continue;
                        }
                        if let Some(include) = &options.include {
                            if !include.is_match(link.as_str()) {
                                continue;
                            }
                        }
                        if seen.insert(link.to_string()) {
                            queue.push_back((link, depth + 1));
                        }
                    }
                }
                on_page(PageResult {
                    url: url.to_string(),
                    depth,
                    data: Some(data),
                    error: None,
                });
            }
            Err(e) => on_page(PageResult {
                url: url.to_string(),
                depth,
                data: None,
                error: Some(e.to_string()),
            }),
        }
    }

    Ok(visited)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_absolute_links_without_fragments() {
        let base = Url::parse("https://s.test/list/").unwrap();
        let html = r##"<a href="page2#top">2</a><a href="mailto:x@y">m</a><a href="/abs">a</a>"##;
        let links = page_links(html, &parse_css("a[href]").unwrap(), &base);
        let links: Vec<String> = links.into_iter().map(String::from).collect();
        assert_eq!(
            links,
            vec!["https://s.test/list/page2", "https://s.test/abs"]
        );
    }
}
